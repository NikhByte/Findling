//! Findling's index: watch chosen folders, store their text in SQLite, search it.

mod away;
pub mod extract;
mod folders;
pub mod info;
pub mod library;
pub mod mail;
pub mod category;
pub mod dupes;
pub mod clip;
pub mod meaning;
pub mod ocr;
pub mod office;
pub mod query;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use walkdir::DirEntry;

pub use extract::{Kind, TextLine};
use clip::Clip;
use meaning::Meaning;
use query::Query;
use ocr::Ocr;

const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__", "venv", "site-packages", "bower_components"];
const SNIPPET_CHARS: usize = 160;
/// With this many exact matches, related and near words are not needed.
const ENOUGH: usize = 8;
const MAX_NEAR: usize = 8;

fn add_words(db: &Connection, text: &str) -> Result<()> {
    let mut insert = db.prepare_cached("INSERT OR IGNORE INTO vocab (word) VALUES (?1)")?;
    for word in query::vocabulary(text).collect::<HashSet<_>>() {
        insert.execute([word])?;
    }
    Ok(())
}

/// Whole words only (a plural `s` aside), or "bill" would match "billion".
fn has_word(text: &str, word: &str) -> bool {
    let ends = |rest: &str| !rest.starts_with(char::is_alphanumeric);
    text.match_indices(word).any(|(at, found)| {
        let after = &text[at + found.len()..];
        !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && (ends(after) || after.strip_prefix('s').is_some_and(ends))
    })
}

/// Best match reads up to this many files before putting them in order. It does not depend on how many are
/// asked for, so loading more never reshuffles what is already shown.
const POOL: usize = 1000;
/// Files named after the words, and files with them as whole words, are read too, however far down they are.
const POOL_EXTRA: usize = 500;
/// No more files join the ones read once their texts add up to this, so a few huge ones cannot slow a search.
const POOL_BYTES: usize = 48 << 20;
/// How much a word counts: on its own, as the start of a longer word, and inside one.
const BODY_GRADES: [f64; 4] = [0.0, 0.2, 0.6, 1.0];
const NAME_GRADES: [f64; 4] = [0.0, 0.35, 0.7, 1.0];
const BODY_WEIGHT: f64 = 0.55;
/// Extra for saying a word often in a short text (bm25), and for having it in the file name.
const TEXT_WEIGHT: f64 = 0.2;
const NAME_WEIGHT: f64 = 0.75;
/// A file changed today counts this much more; the extra halves every `HALF_LIFE_DAYS`.
const RECENT_BOOST: f64 = 0.2;
const HALF_LIFE_DAYS: f64 = 120.0;
/// From this percentage a result counts as strong.
const STRONG: u8 = 70;

/// Chinese, Japanese, Thai and the like put no spaces between words, so any letter may start or end one.
fn spaceless(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}' | '\u{3040}'..='\u{30FF}'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// How well `word` sits in `text`: 3 as a whole word (a plural `s` aside), 2 as the start of one, 1 inside one.
fn grade(text: &str, word: &str) -> usize {
    let (Some(first), Some(last)) = (word.chars().next(), word.chars().next_back()) else { return 0 };
    let edge = |ours: char, next: Option<char>| {
        next.is_none_or(|c| !ours.is_alphanumeric() || !c.is_alphanumeric() || spaceless(ours) || spaceless(c))
    };
    let mut best = 0;
    for (at, found) in text.match_indices(word) {
        let after = &text[at + found.len()..];
        let ends = edge(last, after.chars().next()) || after.strip_prefix('s').is_some_and(|rest| edge('s', rest.chars().next()));
        best = best.max(match (edge(first, text[..at].chars().next_back()), ends) {
            (true, true) => return 3,
            (true, false) => 2,
            _ => 1,
        });
    }
    best
}

/// The ways a phrase is usually written where it is broken: the index holds line ends as they are, so each is
/// asked for. Single words are left as they are.
fn line_breaks(options: &[String]) -> Vec<String> {
    let Some(phrase) = options.first().filter(|o| o.contains(' ')) else { return options.to_vec() };
    let mut forms = vec![phrase.clone()];
    for (at, _) in phrase.match_indices(' ') {
        forms.extend(["\n", "\r\n", "  "].map(|gap| format!("{}{gap}{}", &phrase[..at], &phrase[at + 1..])));
    }
    forms
}

/// A file's share of the best one. A file that has the words as words stays strong however good the best is,
/// and one with them only inside other words does not look strong next to it.
fn percent(quality: f64, best: f64) -> f64 {
    let share = quality / best * 100.0;
    if best < BODY_WEIGHT {
        share
    } else if quality >= BODY_WEIGHT {
        share.max(f64::from(STRONG) + 2.0)
    } else {
        share.min(f64::from(STRONG) - 1.0)
    }
}

/// A file that passed the filters (its result without the picture, how good a match it is, and the share of that
/// it keeps for missing words and stand-ins), and the length of its text.
type Read = (Option<(Hit, f64, f64)>, usize);

/// Lowers any percentage that is above the one before it.
fn never_rising(hits: &mut [Hit]) {
    let mut last = 100;
    for hit in hits {
        if let Some(score) = &mut hit.score {
            *score = (*score).min(last);
            last = *score;
        }
    }
}

/// What `Index::shrink` did, in bytes of the index file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShrinkReport {
    pub before: u64,
    pub after: u64,
    /// Word meanings that were forgotten.
    pub meaning_removed: usize,
    /// Words that no longer occur in any file, dropped from the list used for suggestions and near matches.
    pub words_removed: usize,
}

/// The search index. Three-letter pieces, so any part of a word is found.
const TEXTS: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS texts USING fts5(body, tokenize = 'trigram')";

/// Search index pages joined per step while tidying, and free pages handed back per step. Small enough that a
/// step takes a fraction of a second and a search or a save never waits long.
const TIDY_MERGE_PAGES: i64 = 500;
const TIDY_FREE_PAGES: i64 = 2000;
/// Tidying starts once this many texts were removed or replaced, and they are at least a fifth of the files.
const TIDY_AFTER: i64 = 500;
/// The setting that counts them. It exists from the start in a new index; an older one gets it from `shrink`.
const TIDY_COUNT: &str = "tidy_removed";

/// Notes that a text left the search index, which leaves waste behind until the next tidying.
fn count_removed(db: &Connection, texts: usize) -> Result<()> {
    db.prepare_cached("UPDATE settings SET value = CAST(value AS INTEGER) + ?2 WHERE key = ?1")?.execute(params![TIDY_COUNT, texts as i64])?;
    Ok(())
}

/// The highest file number ever used. A number is never given to another file, as a window or a question
/// still on screen may hold the one of a file that is gone. Call it inside a write, before rows are removed.
fn keep_highest_id(db: &Connection) -> Result<i64> {
    let sql = "INSERT INTO settings (key, value) SELECT 'last_file_id', ifnull(max(id), 0) FROM files WHERE true
               ON CONFLICT(key) DO UPDATE SET value = max(CAST(value AS INTEGER), CAST(excluded.value AS INTEGER))
               RETURNING CAST(value AS INTEGER)";
    Ok(db.prepare_cached(sql)?.query_row([], |r| r.get(0))?)
}

/// Counts changes to the list of files, so an open window knows when to ask again.
fn count_change(db: &Connection) -> Result<()> {
    let sql = "INSERT INTO settings (key, value) VALUES ('files_revision', '1')
               ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1";
    db.prepare_cached(sql)?.execute([])?;
    Ok(())
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct IndexReport {
    /// A limited look met a linked folder, so only a full one brings the index up to date.
    pub look_again: bool,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub failed: usize,
    /// Skipped because reading them took longer than the limit.
    pub slow: usize,
    /// Left out as code or data files, and as software project folders.
    pub skipped_code: usize,
    pub skipped_projects: usize,
    /// Camera photos whose text is not read, because only screenshots are read unless "photos" is set to "all".
    /// They are still found by name and by what they show.
    pub skipped_photos: usize,
    /// The first file that could not be saved, if any; the scan carries on past it.
    pub problem: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub id: i64,
    pub path: String,
    pub kind: String,
    /// Seconds since 1970.
    pub modified: i64,
    pub snippet: String,
    /// What to highlight: the typed words and any stand-ins that matched.
    pub terms: Vec<String>,
    /// Set when the file matched through a related or near word.
    pub via: Option<String>,
    /// True when one of those words was found by its meaning, not from the built-in lists.
    pub sense: bool,
    /// Near-identical screenshots folded into this one.
    pub similar: usize,
    /// Percent of the best result in this search; none when there are no words to rank by.
    pub score: Option<u8>,
    /// How often each word was found in the file.
    pub counts: Vec<(String, usize)>,
    /// How many of the typed words this file has, out of how many were typed.
    pub matched: usize,
    pub total: usize,
    #[serde(skip)]
    pub look: Option<Look>,
    #[serde(skip)]
    pub thumb: Option<Vec<u8>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum Sort {
    /// Best match first; newest first when there are no words.
    #[default]
    Best,
    Newest,
    Oldest,
    Name,
}

/// What makes two screenshots near-identical: a coarse look and the same words.
#[derive(Debug, Clone)]
pub struct Look {
    hash: u64,
    words: HashSet<String>,
}

impl Look {
    fn new(thumb: &[u8], body: &str) -> Option<Self> {
        let small = image::load_from_memory(thumb)
            .ok()?
            .resize_exact(9, 8, image::imageops::FilterType::Triangle)
            .to_luma8();
        let mut hash = 0u64;
        for y in 0..8 {
            for x in 0..8 {
                hash = hash << 1 | u64::from(small.get_pixel(x, y)[0] > small.get_pixel(x + 1, y)[0]);
            }
        }
        // The file name is the first line, and differs between copies.
        let words = body.lines().skip(1).flat_map(str::split_whitespace).map(str::to_lowercase).collect();
        Some(Self { hash, words })
    }

    /// A flat or nearly empty picture has a hash that matches any other one like it.
    fn plain(&self) -> bool {
        !(8..=56).contains(&self.hash.count_ones())
    }

    fn matches(&self, other: &Self) -> bool {
        // Without words either, there is nothing to tell a black picture from a white one by.
        let wordless = self.words.is_empty() && other.words.is_empty();
        if wordless && (self.plain() || other.plain()) {
            return false;
        }
        // Camera photos have no words, so different ones must not fold together on a rough likeness.
        let closest = if wordless { 3 } else { 8 };
        let shared = self.words.intersection(&other.words).count();
        let all = self.words.union(&other.words).count();
        (self.hash ^ other.hash).count_ones() <= closest && (all == 0 || shared * 10 >= all * 8)
    }
}

/// How slowly a lower place loses weight in `fuse`; 60 is the usual choice.
const FUSE_K: f64 = 60.0;

/// Places further down a list than this add nothing to a file another list has too, so that loading more of one
/// list does not move files that are already shown.
const FUSE_DEPTH: usize = 100;

/// Merges ranked lists into one by Reciprocal Rank Fusion: a file earns 1 / (60 + place) from each list that
/// has it, so the lists' own scores never have to be comparable. A file in several lists is shown once, as
/// the earliest list describes it, and ties go to that list. It keeps its highest percentage. Strong results
/// then come before the others, and no percentage is above the one before it: a weak guess about a picture
/// never pulls a strong text match down, nor is it lifted to one.
pub fn fuse(lists: Vec<Vec<Hit>>) -> Vec<Hit> {
    // For each file: what it earned near the top of a list, else the most any list gave it.
    let mut merged: Vec<(f64, f64, Hit)> = Vec::new();
    let mut at = std::collections::HashMap::new();
    for list in lists {
        for (place, hit) in list.into_iter().enumerate() {
            let earned = 1.0 / (FUSE_K + place as f64 + 1.0);
            let top = if place < FUSE_DEPTH { earned } else { 0.0 };
            match at.get(&hit.id) {
                Some(&i) => {
                    let entry: &mut (f64, f64, Hit) = &mut merged[i];
                    entry.0 += top;
                    entry.1 = entry.1.max(earned);
                    entry.2.score = entry.2.score.max(hit.score);
                }
                None => {
                    at.insert(hit.id, merged.len());
                    merged.push((top, earned, hit));
                }
            }
        }
    }
    let weak = |hit: &Hit| hit.score.is_some_and(|s| s < STRONG);
    let earned = |e: &(f64, f64, Hit)| if e.0 > 0.0 { e.0 } else { e.1 };
    // A stable sort keeps the order of the lists among equals.
    merged.sort_by(|a, b| weak(&a.2).cmp(&weak(&b.2)).then(earned(b).total_cmp(&earned(a))));
    let mut hits: Vec<Hit> = merged.into_iter().map(|(_, _, hit)| hit).collect();
    never_rising(&mut hits);
    hits
}

/// What the sidebar narrows a search to.
#[derive(Debug, Default)]
pub struct Scope<'a> {
    pub kind: Option<&'a str>,
    /// Only files inside this folder.
    pub folder: Option<&'a str>,
    pub sort: Sort,
    /// Fold near-identical screenshots into one result.
    pub group: bool,
    pub mode: Mode,
    /// Also list files that have only some of the words, after those with all.
    pub partial: bool,
    /// Leave out the small pictures, for when only ids and paths are wanted. Goes without `group`, which needs them.
    pub bare: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum Mode {
    /// Every word must be found.
    #[default]
    All,
    /// One word is enough.
    Any,
    /// The words as one phrase.
    Phrase,
}

#[derive(Debug, Serialize)]
pub struct WordCount {
    pub word: String,
    /// Files that contain it, under the same filters.
    pub files: usize,
}

/// A rectangle as fractions of the page size.
#[derive(Debug, Serialize, PartialEq)]
pub struct Mark {
    /// Which typed word this is, for colouring.
    pub term: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug)]
pub struct FileInfo {
    pub path: PathBuf,
    pub kind: Kind,
    pub body: String,
    pub pages: Vec<Vec<TextLine>>,
}

pub struct Index {
    db: Connection,
    meaning: Option<Arc<Meaning>>,
    clip: Option<Arc<Clip>>,
    /// How long one file may take to read before it is given up on.
    read_limit: Duration,
}

/// A file that takes longer than this to read is skipped, so one bad file can never freeze the queue.
/// `FINDLING_READ_LIMIT_SECS` changes it for trials.
pub const READ_LIMIT: Duration = Duration::from_secs(60);

/// Marks in the `failed` column: 1 could not be read (tried again at each start), 2 took too long (left alone
/// until the file changes, with what was read of it in time).
const FAILED_READ: i64 = 1;
const FAILED_SLOW: i64 = 2;
/// Marks in the `partial` column; 0 is a file read as usual. A picture or scanned PDF stored without its text, and a file
/// that is too large and stored by its name only.
const PICTURE_ONLY: i64 = 1;
const NAME_ONLY: i64 = 2;

/// Kept in `PRAGMA user_version` once the whole setup has run. Raise it when the setup changes.
const SCHEMA_VERSION: i64 = 3;

/// Runs `work` on its own thread and waits at most `limit` for it. `None` means it was too slow: the work is told
/// to stop at its next safe point, and its thread is kept in `late` so the next file can wait for it to end.
fn run_within<T: Send + 'static>(
    limit: Duration,
    late: &mut Vec<JoinHandle<()>>,
    work: impl FnOnce(Arc<AtomicBool>) -> T + Send + 'static,
) -> Option<std::thread::Result<T>> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = cancel.clone();
    let handle = std::thread::Builder::new().spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(flag)));
        let _ = tx.send(outcome);
    });
    let Ok(handle) = handle else {
        return Some(Err(Box::new("could not start a reading thread")));
    };
    match rx.recv_timeout(limit) {
        Ok(outcome) => {
            let _ = handle.join();
            Some(outcome)
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            late.push(handle);
            None
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(Box::new("the reading thread stopped"))),
    }
}

/// Reads one file within `limit` and says how it went, as the `failed` column has it, and whether a scanned page
/// was left for text recognition. Of a file that is too slow, what was read so far is kept.
fn read_within(
    limit: Duration,
    late: &mut Vec<JoinHandle<()>>,
    work: impl FnOnce() -> Result<extract::Extracted> + Send + 'static,
) -> (extract::Extracted, i64, bool) {
    let place = Arc::new(Mutex::new(extract::Handover::default()));
    let theirs = place.clone();
    let outcome = run_within(limit, late, move |cancel| {
        ocr::set_cancel(Some(cancel));
        extract::hand_over_to(theirs);
        work()
    });
    let mut place = place.lock().unwrap_or_else(PoisonError::into_inner);
    match outcome {
        Some(Ok(Ok(data))) => (data, 0, place.unread_scan),
        None => (place.take().unwrap_or_default(), FAILED_SLOW, false),
        _ => (extract::Extracted::default(), FAILED_READ, false),
    }
}

/// Gives threads left over from skipped files a little time to finish, so two files are not read at once.
fn wait_for_late(late: &mut Vec<JoinHandle<()>>, up_to: Duration) {
    let end = Instant::now() + up_to;
    late.retain(|h| !h.is_finished());
    while !late.is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
        late.retain(|h| !h.is_finished());
    }
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir().context("no data directory on this system")?.join("findling"))
}

/// Settings, read without taking part in the writers' queue: a reader never waits for, or blocks, a scan that is saving files.
pub fn read_settings<const N: usize>(path: &Path, keys: [&str; N]) -> Result<[Option<String>; N]> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let mut found = [const { None }; N];
    for (value, key) in found.iter_mut().zip(keys) {
        *value = db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional()?;
    }
    Ok(found)
}

/// `FINDLING_DB` points at a throwaway index for trials.
pub fn default_db_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FINDLING_DB") {
        return Ok(path.into());
    }
    Ok(data_dir()?.join("index.db"))
}

struct Pending {
    path: String,
    kind: Kind,
    mtime: i64,
    size: i64,
    old: Option<i64>,
    /// How much of the file is read; see the `partial` column.
    partial: i64,
}

/// The paths a limited look is about.
pub(crate) struct Wanted {
    targets: HashSet<PathBuf>,
    /// The folders above them, which the walk has to pass through.
    above: HashSet<PathBuf>,
}

impl Wanted {
    /// Paths outside every added folder are left out.
    fn new(paths: &[PathBuf], roots: &[String]) -> Self {
        let targets: HashSet<PathBuf> =
            paths.iter().filter(|p| roots.iter().any(|r| p.starts_with(r))).cloned().collect();
        let above = targets.iter().flat_map(|p| p.ancestors().skip(1)).map(Path::to_path_buf).collect();
        Self { targets, above }
    }

    pub(crate) fn leads_to(&self, path: &Path) -> bool {
        self.above.contains(path) || path.ancestors().any(|a| self.targets.contains(a))
    }
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        let read_limit = std::env::var("FINDLING_READ_LIMIT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(READ_LIMIT, Duration::from_secs);
        // Nearly every open finds the index ready. The window opens it for each thing it asks, so nothing more
        // is done then.
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= SCHEMA_VERSION {
            return Ok(Self { db, meaning: None, clip: None, read_limit });
        }
        let fresh = db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))? == 0;
        if fresh {
            // Lets free pages go back to the disk a few at a time. Only possible before the first table exists;
            // `shrink` turns it on for an older index.
            db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL")?;
        }
        db.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS roots (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS files (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL UNIQUE,
                 kind TEXT NOT NULL,
                 mtime INTEGER NOT NULL,
                 size INTEGER NOT NULL,
                 failed INTEGER NOT NULL,
                 pages TEXT NOT NULL,
                 thumb BLOB,
                 hash TEXT,
                 partial INTEGER NOT NULL DEFAULT 0
             );
             {TEXTS};
             CREATE TABLE IF NOT EXISTS saved (query TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS excluded (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS included (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS vocab (word TEXT PRIMARY KEY) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS word_vecs (word TEXT PRIMARY KEY, vec BLOB NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS image_vecs (id INTEGER PRIMARY KEY, vec BLOB NOT NULL);",
        ))?;
        if fresh {
            db.execute("INSERT OR IGNORE INTO settings (key, value) VALUES (?1, '0')", [TIDY_COUNT])?;
        }
        let mut index = Self { db, meaning: None, clip: None, read_limit };
        // Two programs may set up at once, so only one at a time looks for missing columns and adds them.
        let columns = Transaction::new_unchecked(&index.db, TransactionBehavior::Immediate)?;
        // An index made before content hashes existed gets the column.
        let has_hash = index
            .db
            .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'hash'")?
            .exists([])?;
        if !has_hash {
            index.db.execute("ALTER TABLE files ADD COLUMN hash TEXT", [])?;
        }
        let has_partial = index
            .db
            .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name = 'partial'")?
            .exists([])?;
        if !has_partial {
            index.db.execute("ALTER TABLE files ADD COLUMN partial INTEGER NOT NULL DEFAULT 0", [])?;
        }
        columns.commit()?;
        index.watch_picture_vectors()?;
        index.upgrade()?;
        Ok(index)
    }

    /// Counts every change to the picture vectors, whoever makes it, so a loaded copy of them knows when it is old.
    fn watch_picture_vectors(&mut self) -> Result<()> {
        let there = |db: &Connection| db.prepare("SELECT 1 FROM sqlite_master WHERE name = 'image_vecs_removed'")?.exists([]);
        if there(&self.db)? {
            return Ok(());
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !there(&tx)? {
            tx.execute_batch(
                "INSERT OR IGNORE INTO settings (key, value) VALUES ('picture_revision', '0');
                 CREATE TRIGGER image_vecs_added AFTER INSERT ON image_vecs BEGIN
                     UPDATE settings SET value = CAST(value AS INTEGER) + 1 WHERE key = 'picture_revision';
                 END;
                 CREATE TRIGGER image_vecs_removed AFTER DELETE ON image_vecs BEGIN
                     UPDATE settings SET value = CAST(value AS INTEGER) + 1 WHERE key = 'picture_revision';
                 END;",
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The last step of the setup: marks the index as ready. One made by 0.1 has no word list yet, so it is built
    /// from the stored text first, once.
    fn upgrade(&mut self) -> Result<()> {
        let version = |db: &Connection| db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if version(&self.db)? >= SCHEMA_VERSION {
            return Ok(());
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? < 2 {
            let mut bodies = tx.prepare("SELECT body FROM texts")?;
            let mut rows = bodies.query([])?;
            while let Some(row) = rows.next()? {
                add_words(&tx, &row.get::<_, String>(0)?)?;
            }
            drop(rows);
            drop(bodies);
        }
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        tx.commit()?;
        Ok(())
    }

    /// How long one file may take before it is skipped.
    pub fn read_limit(&self) -> Duration {
        self.read_limit
    }

    /// Changes how long one file may take before it is skipped.
    pub fn set_read_limit(&mut self, limit: Duration) {
        self.read_limit = limit;
    }

    /// Lets searches also match words by meaning. Without it, only spelling is used.
    pub fn set_meaning(&mut self, meaning: Option<Arc<Meaning>>) {
        self.meaning = meaning;
    }

    /// Lets searches find pictures by what they show. Without it, only text is searched.
    pub fn set_clip(&mut self, clip: Option<Arc<Clip>>) {
        self.clip = clip;
    }

    /// Gives a batch of pictures their vectors. Returns how many are still waiting.
    pub fn embed_pictures(&self, batch: usize) -> Result<usize> {
        match &self.clip {
            Some(clip) => clip.embed_pending(&self.db, batch),
            None => Ok(0),
        }
    }

    /// Pictures that look like the words, best first. The score is from the model itself (50 is the lowest that is shown),
    /// not relative to the best one, so a poor match is never shown as 100. Only the type and folder of `scope` count.
    pub fn pictures(&self, words: &str, scope: &Scope) -> Result<Vec<Hit>> {
        let Some(clip) = &self.clip else { return Ok(Vec::new()) };
        let within: Option<HashSet<i64>> = if scope.kind.is_some() || scope.folder.is_some() {
            let (clauses, args) = filters(&Query::default(), scope);
            let mut statement = self.db.prepare(&format!("SELECT files.id FROM files WHERE {}", clauses.join(" AND ")))?;
            let ids = statement.query_map(params_from_iter(args), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            Some(ids)
        } else {
            None
        };
        let found = clip.look_like(&self.db, words, within.as_ref())?;
        let mut out = Vec::new();
        for (id, score) in found {
            let row = self.db.query_row(
                "SELECT path, kind, mtime, CASE WHEN ?2 THEN NULL ELSE thumb END FROM files WHERE id = ?1",
                params![id, scope.bare],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<Vec<u8>>>(3)?)),
            );
            let Ok((path, kind, modified, thumb)) = row else { continue };
            out.push(Hit {
                id,
                path,
                kind,
                // Stored in nanoseconds, like every other hit.
                modified: modified / 1_000_000_000,
                snippet: String::new(),
                terms: Vec::new(),
                via: Some("looks like it".to_owned()),
                sense: true,
                similar: 0,
                score: Some((50.0 + (score - clip::MIN_SCORE) / (clip::GOOD_SCORE - clip::MIN_SCORE) * 50.0).round().clamp(50.0, 100.0) as u8),
                counts: Vec::new(),
                matched: 1,
                total: 1,
                look: None,
                thumb,
            });
        }
        Ok(out)
    }

    /// Gives a batch of words their meaning vectors. Returns how many words are still waiting.
    pub fn embed_pending(&self, batch: usize) -> Result<usize> {
        match &self.meaning {
            Some(meaning) => meaning.embed_pending(&self.db, batch),
            None => Ok(0),
        }
    }

    /// (words with a vector, words still waiting), for the settings page.
    pub fn meaning_progress(&self) -> Result<(usize, usize)> {
        let done: i64 = self.db.query_row("SELECT count(*) FROM word_vecs", [], |r| r.get(0))?;
        let waiting = match &self.meaning {
            Some(meaning) => meaning.pending(&self.db)?,
            None => 0,
        };
        Ok((done as usize, waiting))
    }

    /// Words of the index that start with what was typed, shortest first, for the search box.
    pub fn suggest(&self, prefix: &str, limit: usize) -> Result<Vec<String>> {
        let prefix = prefix.to_lowercase();
        if prefix.chars().count() < 2 {
            return Ok(Vec::new());
        }
        let escaped = prefix.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        Ok(self
            .db
            .prepare("SELECT word FROM vocab WHERE word LIKE ?1 ESCAPE '\\' AND word != ?2 ORDER BY length(word), word LIMIT ?3")?
            .query_map(params![format!("{escaped}%"), prefix, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// How many files were last changed in each month, newest month first. Months are local ones, as in `date:`.
    pub fn timeline(&self, months: usize) -> Result<Vec<(String, usize)>> {
        Ok(self
            .db
            .prepare(
                "SELECT strftime('%Y-%m', mtime / 1000000000, 'unixepoch', 'localtime') AS month, count(*) FROM files
                 WHERE mtime > 0 GROUP BY month ORDER BY month DESC LIMIT ?1",
            )?
            .query_map([months as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn saved(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT query FROM saved ORDER BY rowid")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_saved(&self, query: &str, keep: bool) -> Result<()> {
        let sql = if keep {
            "INSERT OR IGNORE INTO saved (query) VALUES (?1)"
        } else {
            "DELETE FROM saved WHERE query = ?1"
        };
        self.db.execute(sql, [query.trim()])?;
        Ok(())
    }

    /// Remembers a folder or a single file to keep indexed.
    pub fn add_root(&self, path: &Path) -> Result<()> {
        self.add_root_under(path, dirs::home_dir().as_deref())
    }

    /// `add_root` with the home folder given, so that tests can use a made-up one.
    fn add_root_under(&self, path: &Path, home: Option<&Path>) -> Result<()> {
        let path = path.canonicalize().with_context(|| format!("not found: {}", path.display()))?;
        if holds_home(&path, home) {
            bail!("pick a folder inside your home folder, not all of it");
        }
        if path.is_file() && Kind::of(&path).is_none() {
            bail!("this file type is not supported: {}", path.display());
        }
        let text = path.to_str().context("the path is not valid text")?;
        self.db.execute("INSERT OR IGNORE INTO roots (path) VALUES (?1)", [text])?;
        Ok(())
    }

    /// Forgets a folder and everything indexed only because of it. Files on disk stay.
    pub fn remove_root(&mut self, root: &str) -> Result<()> {
        self.db.execute("DELETE FROM roots WHERE path = ?1", [root])?;
        let remaining = self.roots()?;
        let mut gone = self.all_files()?;
        gone.retain(|(_, path)| {
            let file = Path::new(path);
            file.starts_with(root) && !remaining.iter().any(|r| file.starts_with(r))
        });
        self.delete(&gone.iter().map(|f| f.0).collect::<Vec<_>>())
    }

    pub fn roots(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT path FROM roots ORDER BY path")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn count(&self) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Lets files that could not be read be tried once more, since a failure can be passing.
    pub fn retry_failed(&self) -> Result<()> {
        self.db.execute("UPDATE files SET mtime = -1 WHERE failed = ?1", [FAILED_READ])?;
        Ok(())
    }

    /// Paths of files that could not be read, for the diagnostics list.
    pub fn failed_paths(&self, limit: usize) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT path FROM files WHERE failed = ?1 ORDER BY path LIMIT ?2")?
            .query_map(params![FAILED_READ, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn failed_count(&self) -> Result<usize> {
        let sql = "SELECT count(*) FROM files WHERE failed > 0";
        Ok(self.db.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Bytes the index file takes, and bytes inside it that are free and could be given back.
    pub fn sizes(&self) -> Result<(u64, u64)> {
        let pragma = |name: &str| -> Result<u64> { Ok(self.db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))? as u64) };
        let page = pragma("page_size")?;
        Ok((pragma("page_count")? * page, pragma("freelist_count")? * page))
    }

    /// Makes the index file smaller: optionally forgets word meanings nobody uses, joins the search index's many
    /// pieces into one, and gives the free space back to the disk. Nothing in the files themselves is touched, and
    /// every file stays searchable. Nothing else may write to the index meanwhile.
    ///
    /// `free_bytes` is the room left on the disk, if known: the work needs about as much as the index takes.
    pub fn shrink(&mut self, drop_meaning: bool, free_bytes: Option<u64>) -> Result<ShrinkReport> {
        let (before, _) = self.sizes()?;
        let check: String = self.db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if check != "ok" {
            bail!("The index did not pass its safety check ({check}), so nothing was changed.");
        }
        if let Some(free) = free_bytes.filter(|free| *free < before) {
            bail!(
                "Shrinking needs about {} MB of free disk space and only {} MB is free, so nothing was changed.",
                before / 1_048_576,
                free / 1_048_576
            );
        }
        let meaning_removed = if drop_meaning { self.db.execute("DELETE FROM word_vecs", [])? } else { 0 };
        // Joins every piece of the search index into one and drops what deleted files left behind.
        self.db.execute("INSERT INTO texts(texts) VALUES ('optimize')", [])?;
        let words_removed = self.forget_unused_words()?;
        self.db.execute("DELETE FROM image_vecs WHERE id NOT IN (SELECT id FROM files)", [])?;
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        // From here on, `tidy` can hand free pages back without another full rewrite.
        self.db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM")?;
        self.set_setting(TIDY_COUNT, "0")?;
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        let (after, _) = self.sizes()?;
        Ok(ShrinkReport { before, after, meaning_removed, words_removed })
    }

    /// Drops words from the word list that are in none of the stored texts any more.
    fn forget_unused_words(&mut self) -> Result<usize> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut unused: HashSet<String> =
            tx.prepare("SELECT word FROM vocab")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        {
            let mut bodies = tx.prepare("SELECT body FROM texts")?;
            let mut rows = bodies.query([])?;
            while let Some(row) = rows.next()? {
                for word in query::vocabulary(&row.get::<_, String>(0)?) {
                    unused.remove(&word);
                }
            }
            let mut delete = tx.prepare("DELETE FROM vocab WHERE word = ?1")?;
            for word in &unused {
                delete.execute([word])?;
            }
        }
        tx.commit()?;
        Ok(unused.len())
    }

    /// Whether enough texts were removed or replaced, or enough of the file is unused, to make tidying worth it.
    pub fn needs_tidy(&self) -> Result<bool> {
        Ok(self.has_leftovers()? || self.has_spare_pages()?)
    }

    /// At least a fifth of the file is unused, and it can be handed back in steps.
    fn has_spare_pages(&self) -> Result<bool> {
        let pragma = |name: &str| self.db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
        let free = pragma("freelist_count")?;
        Ok(pragma("auto_vacuum")? == 2 && free >= TIDY_FREE_PAGES && free * 5 >= pragma("page_count")?)
    }

    fn has_leftovers(&self) -> Result<bool> {
        let removed = self.setting(TIDY_COUNT)?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        Ok(removed >= TIDY_AFTER.max(self.count()? as i64 / 5))
    }

    /// Keeps the index from growing back, in short steps while everything stays usable: joins the pieces of the
    /// search index, which drops what removed files left behind, then hands the free pages back to the disk.
    /// `go_on` is asked after every step; stopping is harmless, and the next call carries on. Returns whether it finished.
    ///
    /// An index from before this existed is left alone until `shrink` has run on it once.
    pub fn tidy(&mut self, go_on: &mut dyn FnMut() -> bool) -> Result<bool> {
        if !self.needs_tidy()? {
            return Ok(true);
        }
        while self.has_leftovers()? {
            let changes = self.db.total_changes();
            // A negative number joins all pieces, not only those of similar size.
            self.db.execute("INSERT INTO texts(texts, rank) VALUES ('merge', ?1)", [-TIDY_MERGE_PAGES])?;
            // The command itself counts as one change, so fewer than two means there was nothing left to join.
            if self.db.total_changes() - changes < 2 {
                break;
            }
            // Asked after each step, never before: every call gets something done, however often it is stopped.
            if !go_on() {
                return Ok(false);
            }
        }
        loop {
            let free: i64 = self.db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
            let gives_back: i64 = self.db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
            if free == 0 || gives_back != 2 {
                break;
            }
            let mut step = self.db.prepare(&format!("PRAGMA incremental_vacuum({TIDY_FREE_PAGES})"))?;
            let mut rows = step.query([])?;
            while rows.next()?.is_some() {}
            if !go_on() {
                return Ok(false);
            }
        }
        // Only now, so that a tidying stopped at any point is taken up again.
        self.set_setting(TIDY_COUNT, "0")?;
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(true)
    }

    /// Files skipped because reading them took too long.
    pub fn slow_count(&self) -> Result<usize> {
        let sql = "SELECT count(*) FROM files WHERE failed = ?1";
        Ok(self.db.query_row(sql, [FAILED_SLOW], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Paths of files skipped because reading them took too long.
    pub fn slow_paths(&self, limit: usize) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT path FROM files WHERE failed = ?1 ORDER BY path LIMIT ?2")?
            .query_map(params![FAILED_SLOW, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Brings the index up to date with every root. Never touches the files themselves.
    /// `progress` gets (done, total, current path, files skipped as too slow so far) before each file, and returns
    /// false to stop.
    pub fn refresh(
        &mut self,
        ocr: Option<&Arc<Ocr>>,
        progress: &mut dyn FnMut(usize, usize, &str, usize) -> bool,
    ) -> Result<IndexReport> {
        self.refresh_only(None, ocr, progress)
    }

    /// Like `refresh`, but only for these files and folders, as told by the folder watcher. One that is gone is
    /// forgotten with all below it. The counts of skipped files in the report cover these paths only. Linked
    /// folders are left to a full look, which the report then asks for.
    pub fn refresh_paths(
        &mut self,
        paths: &[PathBuf],
        ocr: Option<&Arc<Ocr>>,
        progress: &mut dyn FnMut(usize, usize, &str, usize) -> bool,
    ) -> Result<IndexReport> {
        self.refresh_only(Some(paths), ocr, progress)
    }

    fn refresh_only(
        &mut self,
        only: Option<&[PathBuf]>,
        ocr: Option<&Arc<Ocr>>,
        progress: &mut dyn FnMut(usize, usize, &str, usize) -> bool,
    ) -> Result<IndexReport> {
        let mut report = IndexReport::default();
        let roots = self.roots()?;
        let mut pending = Vec::new();
        let excluded = self.excluded()?;
        // Folders can sit inside other added folders, so the same file may be reached twice.
        let mut visited: HashSet<String> = HashSet::new();
        let include_code = self.setting("include_code")?.as_deref() == Some("true");
        let all_pictures = self.setting("photos")?.as_deref() == Some("all");
        let mut rules = folders::Rules::new(&roots, excluded, self.included_projects()?, include_code);
        if let Some(paths) = only {
            // What lies behind a link is indexed under a name that only a full look can choose.
            let mut wanted = Wanted::new(paths, &roots);
            let before = wanted.targets.len();
            wanted.targets.retain(|p| !rules.through_link(p));
            report.look_again = wanted.targets.len() < before;
            rules.only = Some(wanted);
        }
        let mut known = self.known(rules.only.as_ref())?;
        let short = self.short(rules.only.as_ref().map(|_| &known))?;
        for root in &roots {
            if rules.only.as_ref().is_some_and(|w| !w.leads_to(Path::new(root))) {
                continue;
            }
            for file in rules.files(root) {
                let asked = added_itself(&roots, &file);
                if !include_code && !asked && extract::is_code(&file) {
                    report.skipped_code += 1;
                    continue;
                }
                // Paths are stored as text; a name that is not UTF-8 cannot round-trip.
                let (Some(kind), Some(path)) = (Kind::of(&file), file.to_str()) else {
                    continue;
                };
                if !visited.insert(path.to_owned()) {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&file) else { continue };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as i64);
                let size = meta.len() as i64;
                let old = known.remove(path);
                let unchanged = matches!(old, Some((_, m, s)) if m == mtime && s == size);
                let old = old.map(|o| o.0);
                let was = old.and_then(|id| short.get(&id).copied());
                let too_large = meta.len() > kind.limit_for(&file);
                // Camera photos have their text read only when asked for. One already read keeps being kept up to date.
                let wanted = kind != Kind::Image
                    || all_pictures
                    || asked
                    || extract::looks_like_screenshot(&file)
                    || (old.is_some() && was.is_none());
                if !too_large && !wanted {
                    report.skipped_photos += 1;
                }
                // A picture stored without its text is read once that is wanted and possible.
                let due = !too_large && wanted && ocr.is_some() && was == Some((PICTURE_ONLY, 0));
                if unchanged && !due {
                    report.unchanged += 1;
                    continue;
                }
                let partial = if too_large {
                    NAME_ONLY
                } else if kind == Kind::Image && !(wanted && ocr.is_some()) {
                    // Without the models, what was read before stays until they are back.
                    if wanted && old.is_some() && was.is_none() {
                        continue;
                    }
                    PICTURE_ONLY
                } else {
                    0
                };
                pending.push(Pending { path: path.to_owned(), kind, mtime, size, old, partial });
            }
        }

        report.skipped_projects = rules.skipped.len();
        report.look_again |= rules.met_link;
        // A limited look has not seen every folder.
        if only.is_none() {
            self.set_skipped_projects(&rules.skipped.iter().cloned().collect::<Vec<_>>())?;
        }

        let mut skipped_dirs: HashMap<PathBuf, bool> = HashMap::new();
        let mut in_skipped_dir = |file: &Path| -> bool {
            let Some(root) = roots.iter().find(|r| file.starts_with(r)) else { return false };
            file.ancestors().skip(1).take_while(|d| *d != Path::new(root) && d.starts_with(root)).any(|d| {
                *skipped_dirs.entry(d.to_path_buf()).or_insert_with(|| {
                    let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    name.starts_with('.') || dir_is_skipped(&name, d)
                })
            })
        };

        // Drop what is gone. A missing root or the target of a link (say, an unplugged drive) keeps its entries, and
        // `away` tells other drives and shares that dropped out from files that were deleted.
        let absent: Vec<&String> = roots.iter().filter(|r| !Path::new(r).exists()).collect();
        // Only a full look has walked every folder, so only it may note which drives and shares are away.
        let mut away = match only {
            None => Some(away::Away::new(self, &roots, &rules.followed)?),
            Some(_) => None,
        };
        let mut gone = Vec::new();
        for (path, (id, _, _)) in &known {
            let file = Path::new(path);
            let kept_for_later = absent.iter().any(|r| file.starts_with(r)) || rules.behind_dead_link(file);
            let orphan = !roots.iter().any(|r| file.starts_with(r));
            // What the rules now leave out is forgotten too; the files stay on disk.
            let ruled_out = !added_itself(&roots, file)
                && ((!include_code && (extract::is_code(file) || rules.in_project(file)))
                    || in_skipped_dir(file)
                    // A file that is missing behind a link is for `away` to judge.
                    // A limited look follows no links, so it cannot tell what they still reach.
                    || (only.is_none() && rules.through_link(file) && file.exists()));
            if kept_for_later {
                continue;
            }
            let forget = orphan
                || ruled_out
                // A folder now has this name.
                || file.is_dir()
                || (is_gone(file)
                    && match &mut away {
                        Some(away) => !away.keeps(self, file)?,
                        // A limited look forgets only what is plainly deleted, and asks for a full one otherwise.
                        None => {
                            let unsure = rules.through_link(file) || away::unsure(self, &roots, file)?;
                            report.look_again |= unsure;
                            !unsure
                        }
                    });
            if forget {
                gone.push(*id);
            }
        }
        self.delete(&gone)?;
        if let Some(away) = away {
            away.save(self)?;
        }
        report.removed = gone.len();

        // Cheap files first so search is useful at once: texts, then pictures whose words are not read. Reading
        // scans and pictures takes seconds each, screenshots before photos. Newest first.
        pending.sort_by_cached_key(|p| {
            let turn = match p.kind {
                _ if p.partial == NAME_ONLY => 0,
                Kind::Text => 0,
                Kind::Image if p.partial == PICTURE_ONLY => 1,
                Kind::Pdf => 2,
                Kind::Image if extract::looks_like_screenshot(Path::new(&p.path)) => 3,
                Kind::Image => 4,
            };
            (turn, -p.mtime)
        });
        // Those pictures are found only by what they show, so they are looked at right away and not after all reading.
        let clip = self.clip.clone().filter(|_| pending.iter().any(|p| p.kind == Kind::Image && p.partial == PICTURE_ONLY));
        if let Some(clip) = &clip {
            // Settles which model the stored vectors are from.
            clip.embed_pending(&self.db, 0)?;
        }
        pending.dedup_by(|a, b| a.path == b.path);
        let total = pending.len();
        let mut late: Vec<JoinHandle<()>> = Vec::new();
        for (done, mut item) in pending.into_iter().enumerate() {
            if !progress(done, total, &item.path, report.slow) {
                break;
            }
            // A broken file must not stop the rest.
            // The same picture under another name, or moved, is not read again.
            // A file that is too large is never opened; its empty hash keeps the backfill from reading it.
            let hash = match item.partial {
                NAME_ONLY => Some(String::new()),
                _ => hash_of(Path::new(&item.path), item.kind, item.size),
            };
            let (data, failed) = if item.partial == NAME_ONLY {
                (extract::Extracted::default(), 0)
            } else {
                match hash.as_deref().and_then(|h| self.reusable(h, &item.path)) {
                    Some(data) => {
                        item.partial = 0;
                        (data, 0)
                    }
                    None => {
                        // Reading happens on its own thread, so a file that never ends can be walked away from.
                        wait_for_late(&mut late, Duration::from_secs(30));
                        let (path, kind, partial, engine) = (item.path.clone(), item.kind, item.partial, ocr.cloned());
                        let (data, failed, unread_scan) = read_within(self.read_limit, &mut late, move || {
                            if partial == PICTURE_ONLY {
                                extract::picture(Path::new(&path))
                            } else {
                                extract::extract(Path::new(&path), kind, engine.as_deref())
                            }
                        });
                        if failed == FAILED_SLOW {
                            report.slow += 1;
                        }
                        // Read again once the text recognition models are there.
                        if unread_scan {
                            item.partial = PICTURE_ONLY;
                        }
                        (data, failed)
                    }
                }
            };
            if let Err(e) = self.store(&item, &data, failed, hash.as_deref()) {
                report.failed += 1;
                report.problem.get_or_insert_with(|| format!("Could not save {}: {e}", item.path));
                continue;
            }
            if let (Some(clip), Kind::Image, PICTURE_ONLY, 0) = (&clip, item.kind, item.partial, failed) {
                let without = "SELECT id FROM files WHERE path = ?1 AND id NOT IN (SELECT id FROM image_vecs)";
                let id: Option<i64> = self.db.prepare_cached(without)?.query_row([&item.path], |r| r.get(0)).optional()?;
                // Should this fail, the picture is among those looked at after the reading.
                let _ = id.map(|id| clip.embed_file(&self.db, id, &item.path));
            }
            match (failed, item.old) {
                (FAILED_SLOW, _) => {}
                (FAILED_READ, _) => report.failed += 1,
                (_, Some(_)) => report.updated += 1,
                (_, None) => report.added += 1,
            }
        }
        Ok(report)
    }

    /// What the index holds: everything, or only the wanted paths and all below them.
    fn known(&self, wanted: Option<&Wanted>) -> Result<HashMap<String, (i64, i64, i64)>> {
        let row = |r: &rusqlite::Row| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)));
        let Some(wanted) = wanted else {
            let mut all = self.db.prepare("SELECT path, id, mtime, size FROM files")?;
            let rows = all.query_map([], row)?.collect::<rusqlite::Result<_>>()?;
            return Ok(rows);
        };
        // Two simple look-ups, so that each uses the index on the path.
        let mut some = self.db.prepare(
            "SELECT path, id, mtime, size FROM files WHERE path = ?1
             UNION ALL SELECT path, id, mtime, size FROM files WHERE path >= ?2 AND path < ?3",
        )?;
        let mut known = HashMap::new();
        for path in wanted.targets.iter().filter_map(|p| p.to_str()) {
            let after = (MAIN_SEPARATOR as u8 + 1) as char;
            let bounds = params![path, format!("{path}{MAIN_SEPARATOR}"), format!("{path}{after}")];
            for found in some.query_map(bounds, row)? {
                let (path, entry) = found?;
                known.insert(path, entry);
            }
        }
        Ok(known)
    }

    /// Files not read in full, with their `partial` and `failed` marks: all of them, or those among `known`.
    fn short(&self, known: Option<&HashMap<String, (i64, i64, i64)>>) -> Result<HashMap<i64, (i64, i64)>> {
        let row = |r: &rusqlite::Row| Ok((r.get(0)?, (r.get(1)?, r.get(2)?)));
        let Some(known) = known else {
            let mut all = self.db.prepare("SELECT id, partial, failed FROM files WHERE partial != 0")?;
            let rows = all.query_map([], row)?.collect::<rusqlite::Result<_>>()?;
            return Ok(rows);
        };
        let mut one = self.db.prepare("SELECT id, partial, failed FROM files WHERE id = ?1 AND partial != 0")?;
        let mut short = HashMap::new();
        for (id, _, _) in known.values() {
            if let Some((id, marks)) = one.query_row([id], row).optional()? {
                short.insert(id, marks);
            }
        }
        Ok(short)
    }

    fn store(&mut self, item: &Pending, data: &extract::Extracted, failed: i64, hash: Option<&str>) -> Result<()> {
        let pages = serde_json::to_string(&data.pages)?;
        // The file name is searchable too.
        let name = Path::new(&item.path).file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let body = format!("{name}\n{}", data.body);
        // The write turn is taken before the first look, or a save from the window in between would make this fail.
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = item.old {
            let old_hash: Option<String> = tx.query_row("SELECT hash FROM files WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
            if item.partial == NAME_ONLY || hash.is_none() || old_hash.as_deref() != hash {
                // What the picture shows may have changed, so it is looked at again.
                tx.execute("DELETE FROM image_vecs WHERE id = ?1", [id])?;
            }
            let old_body: Option<String> = tx.query_row("SELECT body FROM texts WHERE rowid = ?1", [id], |r| r.get(0)).optional()?;
            if old_body.as_deref() == Some(body.as_str()) {
                // Read again with the same outcome: the search index needs no change, and so does not grow.
                // "Read everything again" (mtime -1) changes nothing to see either, so it is not counted.
                let same: bool = tx.query_row(
                    "SELECT mtime = -1 AND size = ?2 AND failed = ?3 AND hash IS ?4 AND partial = ?5 FROM files WHERE id = ?1",
                    params![id, item.size, failed, hash, item.partial],
                    |r| r.get(0),
                )?;
                if !same {
                    count_change(&tx)?;
                }
                tx.execute(
                    "UPDATE files SET path = ?2, kind = ?3, mtime = ?4, size = ?5, failed = ?6, pages = ?7, thumb = ?8, hash = ?9,
                     partial = ?10 WHERE id = ?1",
                    params![id, item.path, item.kind.name(), item.mtime, item.size, failed, pages, data.thumb, hash, item.partial],
                )?;
                tx.commit()?;
                return Ok(());
            }
            tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
            tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
            count_removed(&tx, 1)?;
        }
        // An updated file keeps its id, so an open window still points at it. A new one gets a number never used.
        let number = match item.old {
            Some(id) => id,
            None => {
                let next = keep_highest_id(&tx)? + 1;
                tx.execute("UPDATE settings SET value = ?1 WHERE key = 'last_file_id'", [next])?;
                next
            }
        };
        tx.execute(
            "INSERT INTO files (id, path, kind, mtime, size, failed, pages, thumb, hash, partial)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![number, item.path, item.kind.name(), item.mtime, item.size, failed, pages, data.thumb, hash, item.partial],
        )?;
        tx.execute("INSERT INTO texts (rowid, body) VALUES (?1, ?2)", params![number, body])?;
        add_words(&tx, &data.body)?;
        count_change(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Text already read from another file with the same content. A file waiting to be read again (`mtime` -1) does
    /// not count, or "read everything again" would only copy the old text from one twin to the other.
    fn reusable(&self, hash: &str, path: &str) -> Option<extract::Extracted> {
        self.db
            .query_row(
                "SELECT files.pages, files.thumb, texts.body FROM files JOIN texts ON texts.rowid = files.id
                 WHERE files.hash = ?1 AND files.failed = 0 AND files.partial = 0 AND files.mtime != -1 AND files.path != ?2 LIMIT 1",
                params![hash, path],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<Vec<u8>>>(1)?, r.get::<_, String>(2)?)),
            )
            .ok()
            .and_then(|(pages, thumb, body)| {
                // The stored text starts with the file name, which differs.
                let body = body.split_once('\n').map_or(String::new(), |(_, rest)| rest.to_owned());
                Some(extract::Extracted { body, pages: serde_json::from_str(&pages).ok()?, thumb })
            })
    }

    /// Gives files read before hashes existed their hash, a few at a time. Returns how many remain.
    pub fn backfill_hashes(&self, batch: usize) -> Result<usize> {
        let todo: Vec<(i64, String, String, i64)> = self
            .db
            .prepare("SELECT id, path, kind, size FROM files WHERE hash IS NULL AND kind != 'text' LIMIT ?1")?
            .query_map([batch as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path, kind, size) in &todo {
            let kind = if kind == "pdf" { Kind::Pdf } else { Kind::Image };
            // An empty hash marks a file that cannot be hashed, so it is not tried again.
            let hash = hash_of(Path::new(path), kind, *size).unwrap_or_default();
            self.db.execute("UPDATE files SET hash = ?1 WHERE id = ?2", params![hash, id])?;
        }
        Ok(self.db.query_row("SELECT count(*) FROM files WHERE hash IS NULL AND kind != 'text'", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Many at a time are saved together, which is far quicker, in portions so that others can save in between.
    fn delete(&mut self, ids: &[i64]) -> Result<()> {
        for ids in ids.chunks(500) {
            let tx = self.db.transaction()?;
            keep_highest_id(&tx)?;
            for id in ids {
                tx.prepare_cached("DELETE FROM texts WHERE rowid = ?1")?.execute([id])?;
                tx.prepare_cached("DELETE FROM files WHERE id = ?1")?.execute([id])?;
                // What the picture showed goes with it.
                tx.prepare_cached("DELETE FROM image_vecs WHERE id = ?1")?.execute([id])?;
            }
            count_removed(&tx, ids.len())?;
            count_change(&tx)?;
            tx.commit()?;
        }
        Ok(())
    }

    fn all_files(&self) -> Result<Vec<(i64, String)>> {
        Ok(self
            .db
            .prepare("SELECT id, path FROM files")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Every word must appear somewhere in the file or its name, and partial words match.
    /// When that finds little, related and near words are tried too. See `query` for filters.
    /// An empty query lists the newest files.
    pub fn search(&self, input: &str, limit: usize) -> Result<Vec<Hit>> {
        self.search_in(input, &Scope::default(), limit)
    }

    pub fn search_in(&self, input: &str, scope: &Scope, limit: usize) -> Result<Vec<Hit>> {
        let hits = self.find(input, scope, limit)?;
        if !scope.group {
            return Ok(hits);
        }
        let mut kept: Vec<Hit> = Vec::new();
        for hit in hits {
            let twin = hit
                .look
                .as_ref()
                .and_then(|look| kept.iter().position(|k| k.look.as_ref().is_some_and(|o| o.matches(look))));
            match twin {
                Some(at) => kept[at].similar += 1,
                None => kept.push(hit),
            }
        }
        Ok(kept)
    }

    fn find(&self, input: &str, scope: &Scope, limit: usize) -> Result<Vec<Hit>> {
        let mut query = query::parse(input);
        if scope.mode == Mode::Phrase && query.words.len() > 1 {
            query.words = vec![query.words.join(" ")];
        }
        let any = query.any || scope.mode == Mode::Any;
        let exact: Vec<Vec<String>> = query.words.iter().map(|w| vec![w.clone()]).collect();
        let none = HashSet::new();
        let mut hits = self.matching(&query, scope, &exact, any, false, &none, limit)?;
        // Added results are scored by themselves, and must not show more than the ones above them.
        let best_first = scope.sort == Sort::Best;

        if scope.partial && !any && query.words.len() > 1 {
            let seen: HashSet<i64> = hits.iter().map(|h| h.id).collect();
            // The exact matches are among these too, so that many more are asked for.
            let some: Vec<Hit> = self
                .matching(&query, scope, &exact, true, true, &none, limit.saturating_add(hits.len()))?
                .into_iter()
                .filter(|h| !seen.contains(&h.id))
                .collect();
            hits.extend(some.into_iter().take(limit.saturating_sub(hits.len())));
            if best_first {
                never_rising(&mut hits);
            }
            return Ok(hits);
        }
        // Stand-in words only make sense for single words.
        if hits.len() >= ENOUGH || query.words.is_empty() || query.words.iter().any(|w| w.contains(' ')) {
            return Ok(hits);
        }

        let mut choices = exact;
        let mut sense: HashSet<String> = HashSet::new();
        for (word, options) in query.words.iter().zip(&mut choices) {
            options.extend(query::related(word));
            options.extend(self.near(word)?);
            if let Some(meaning) = &self.meaning {
                // A failure here only means no meaning matches; the search itself still works.
                for found in meaning.similar(&self.db, word).unwrap_or_default() {
                    if !options.contains(&found) {
                        sense.insert(found.clone());
                        options.push(found);
                    }
                }
            }
        }
        if choices.iter().all(|c| c.len() == 1) {
            return Ok(hits);
        }
        let seen: HashSet<i64> = hits.iter().map(|h| h.id).collect();
        for hit in self.matching(&query, scope, &choices, any, false, &sense, limit)? {
            if hits.len() < limit && !seen.contains(&hit.id) && hit.via.is_some() {
                hits.push(hit);
            }
        }
        if best_first {
            never_rising(&mut hits);
        }
        Ok(hits)
    }

    /// For each typed word, how many files contain it under the same filters and exclusions. `near:` is left out:
    /// it is about how the words lie to each other, and each number is about one word.
    pub fn word_counts(&self, input: &str, scope: &Scope) -> Result<Vec<WordCount>> {
        let query = query::parse(input);
        let (mut clauses, mut args) = filters(&query, scope);
        // What the search index can answer is asked of it, so that few texts or none have to be read.
        let (indexed, others): (Vec<&String>, Vec<&String>) =
            query.exclude.iter().partition(|x| !x.contains(' ') && x.chars().count() >= 3);
        for wanted in indexed.into_iter().filter_map(|x| query::indexable(x)) {
            clauses.push("texts.rowid NOT IN (SELECT rowid FROM texts WHERE texts MATCH ?)".to_owned());
            args.push(wanted.into());
        }
        if query.has_link {
            // Only these can have one; `keeps` looks closer.
            clauses.push(r#"texts.rowid IN (SELECT rowid FROM texts WHERE texts MATCH '"http://" OR "https://" OR "www."')"#.to_owned());
        }
        // The rest can only be told from the text itself, and then each file has to be read.
        let read = !others.is_empty()
            || query.category.is_some_and(|c| c.needs_text())
            || query.has_link
            || query.has_email
            || query.has_secret
            || query.has_qr;
        let mut counts = Vec::new();
        for word in &query.words {
            let mut clauses = clauses.clone();
            let mut args = args.clone();
            match query::indexable(word) {
                Some(wanted) => {
                    clauses.push("texts MATCH ?".to_owned());
                    args.push(wanted.into());
                }
                None => {
                    for (clause, forms) in word.split(' ').map(has_short) {
                        clauses.push(clause);
                        args.extend(forms);
                    }
                }
            }
            let from = format!("FROM texts JOIN files ON files.id = texts.rowid WHERE {}", clauses.join(" AND "));
            let phrase = word.contains(' ');
            let files = if phrase || read {
                self.count_texts(&from, args, |body| {
                    let lower = body.to_lowercase();
                    // A single word was already found by the database.
                    (!phrase || query::has_phrase(&lower, word)) && keeps(&query, body, &lower)
                })?
            } else {
                self.db.query_row(&format!("SELECT count(*) {from}"), params_from_iter(args), |r| r.get::<_, i64>(0))? as usize
            };
            counts.push(WordCount { word: word.clone(), files });
        }
        Ok(counts)
    }

    /// How many of the files that `from` selects have a text that passes.
    fn count_texts(&self, from: &str, args: Vec<Value>, passes: impl Fn(&str) -> bool) -> Result<usize> {
        let mut statement = self.db.prepare(&format!("SELECT texts.body {from}"))?;
        let mut rows = statement.query(params_from_iter(args))?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += usize::from(passes(row.get_ref(0)?.as_str()?));
        }
        Ok(count)
    }

    /// Words in the index that are one slip away from a typed one.
    fn near(&self, word: &str) -> Result<Vec<String>> {
        let length = word.chars().count() as i64;
        if length < 4 {
            return Ok(Vec::new());
        }
        let mut statement = self
            .db
            .prepare("SELECT word FROM vocab WHERE length(word) BETWEEN ?1 AND ?2")?;
        let found = statement
            .query_map([length - 2, length + 2], |r| r.get::<_, String>(0))?
            .filter_map(|w| w.ok())
            .filter(|w| query::is_near(word, w))
            .take(MAX_NEAR)
            .collect();
        Ok(found)
    }

    /// Files containing, for every typed word, that word or one of its stand-ins.
    ///
    /// Sorted by best match, the likeliest files are read first and put in order by `percent`'s measure; the
    /// rest follow as the database orders them.
    #[allow(clippy::too_many_arguments)]
    fn matching(
        &self,
        query: &Query,
        scope: &Scope,
        choices: &[Vec<String>],
        any: bool,
        most_words_first: bool,
        sense: &HashSet<String>,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        let (mut clauses, mut args) = filters(query, scope);
        let mut full_text = Vec::new();
        let mut short = Vec::new();
        for options in choices {
            let phrase = options[0].contains(' ');
            if let Some(wanted) = query::indexable(&options[0]).filter(|_| phrase) {
                full_text.push(format!("({wanted})"));
                continue;
            }
            // The trigram index needs three characters; shorter words are scanned.
            if !phrase && options[0].chars().count() >= 3 {
                let alternatives: Vec<String> = options
                    .iter()
                    .filter(|o| o.chars().count() >= 3)
                    // Quoting keeps punctuation and words like NOT literal.
                    .map(|o| format!("\"{}\"", o.replace('"', "\"\"")))
                    .collect();
                full_text.push(format!("({})", alternatives.join(" OR ")));
            } else if !any {
                for (clause, forms) in options[0].split(' ').map(has_short) {
                    clauses.push(clause);
                    args.extend(forms);
                }
            } else {
                // One part of a phrase is enough to narrow with.
                short.extend(options[0].split(' ').max_by_key(|p| p.len()).map(str::to_owned));
            }
        }
        let ranked = !full_text.is_empty();
        // Any one word is enough, and only some of them are in the trigram index: a file may have just a short one.
        let mixed = ranked && !short.is_empty();
        let mut ranks = "";
        let mut join = "";
        if mixed {
            ranks = "WITH ranks AS MATERIALIZED (SELECT rowid AS id, bm25(texts) AS weight FROM texts WHERE texts MATCH ?)";
            join = "LEFT JOIN ranks ON ranks.id = files.id";
            args.insert(0, full_text.join(" OR ").into());
            let (either, forms): (Vec<String>, Vec<Vec<Value>>) = short.iter().map(|word| has_short(word)).unzip();
            clauses.push(format!("(ranks.id IS NOT NULL OR {})", either.join(" OR ")));
            args.extend(forms.into_iter().flatten());
        } else if ranked {
            clauses.push("texts MATCH ?".to_owned());
            args.push(full_text.join(if any { " OR " } else { " AND " }).into());
        }
        let order = match scope.sort {
            // Files with only a short word have no rank, and come last.
            Sort::Best if mixed => "ranks.weight IS NULL, ranks.weight, files.mtime DESC",
            Sort::Best if ranked => "bm25(texts), files.mtime DESC",
            Sort::Best | Sort::Newest => "files.mtime DESC",
            Sort::Oldest => "files.mtime ASC",
            // The first line of the stored text is the file name.
            Sort::Name => "lower(substr(texts.body, 1, instr(texts.body, char(10)))), files.path",
        };
        let score = if mixed { "ranks.weight" } else if ranked { "bm25(texts)" } else { "NULL" };
        // Only what is needed to choose: sorting whole texts and small pictures would be slow.
        let sql = format!(
            "{ranks} SELECT files.id, files.path, {score}
             FROM texts JOIN files ON files.id = texts.rowid {join}
             WHERE {} ORDER BY {order}",
            clauses.join(" AND ")
        );
        let found: Vec<(i64, String, Option<f64>)> = self
            .db
            .prepare(&sql)?
            .query_map(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // bm25 is negative, and the more negative the better.
        let best_weight = found.iter().filter_map(|f| f.2).fold(0.0_f64, f64::min);
        let total = choices.len();
        let inspect = total > 0 || !query.exclude.is_empty() || query.near.is_some();
        let by_quality = scope.sort == Sort::Best && total > 0;
        // Counted from the end of today, so the order does not shift between one search and the next.
        let today = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400 + 1) * 86_400;

        // Phrases are compared with line ends and runs of spaces as one space.
        let spaced = query.words.iter().chain(&query.exclude).any(|w| w.contains(' '));

        let mut statement = self.db.prepare(
            "SELECT files.path, files.kind, files.mtime, texts.body FROM files JOIN texts ON texts.rowid = files.id WHERE files.id = ?1",
        )?;
        // One file, if it passes the filters that need its text.
        let mut read = |id: i64, weight: Option<f64>| -> Result<Read> {
            let row = statement
                .query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))
                .optional()?;
            let Some((path, kind, mtime, body)) = row else { return Ok((None, 0)) };
            let length = body.len();
            let lower = if inspect { body.to_lowercase() } else { String::new() };
            // Most files that have the words of a phrase do not have the phrase. Those are left before any copying.
            if !any && choices.iter().any(|c| c[0].contains(' ') && !query::has_phrase(&lower, &c[0])) {
                return Ok((None, length));
            }
            let lower = if spaced { query::flat(&lower) } else { lower };
            let mut terms = Vec::new();
            let mut via = Vec::new();
            let mut counts = Vec::new();
            let mut matched = 0;
            for options in choices {
                let typed = &options[0];
                // A phrase was only narrowed down by its words, so it is always looked for.
                let found = if options.len() == 1 && !any && !typed.contains(' ') || lower.contains(typed.as_str()) {
                    Some(typed.clone())
                } else {
                    options[1..].iter().find(|o| has_word(&lower, o)).inspect(|o| via.push((*o).clone())).cloned()
                };
                if let Some(term) = found {
                    counts.push((term.clone(), lower.matches(term.as_str()).count()));
                    terms.push(term);
                    matched += 1;
                }
            }
            if total > 0 && (if any { matched == 0 } else { matched < total }) {
                return Ok((None, length));
            }
            if !keeps(query, &body, &lower) || query.near.is_some_and(|span| !terms.is_empty() && !query::within(&lower, &terms, span)) {
                return Ok((None, length));
            }
            let share = weight.filter(|_| best_weight < 0.0).map(|w| w / best_weight);
            let mut factor = matched.max(1) as f64 / total.max(1) as f64;
            if !via.is_empty() {
                factor *= 0.6;
            }
            let mut quality = 0.0;
            if by_quality {
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                let name = if spaced { query::flat(&name) } else { name };
                let (mut in_body, mut in_name) = (0.0, 0.0);
                for term in &terms {
                    in_body += BODY_GRADES[grade(&lower, term)];
                    in_name += NAME_GRADES[grade(&name, term)];
                }
                let words = terms.len().max(1) as f64;
                let (in_body, in_name) = (in_body / words, in_name / words);
                let days = (today - mtime / 1_000_000_000).max(0) as f64 / 86_400.0;
                quality = (in_body * (BODY_WEIGHT + TEXT_WEIGHT * share.unwrap_or(0.0)) + NAME_WEIGHT * in_name)
                    * (1.0 + RECENT_BOOST * 0.5_f64.powf(days / HALF_LIFE_DAYS));
            }
            let hit = Hit {
                id,
                path,
                kind,
                modified: mtime / 1_000_000_000,
                similar: 0,
                // In the other orders: the share of the best text match.
                score: share.filter(|_| !by_quality).map(|s| (s * factor * 100.0).round().clamp(1.0, 100.0) as u8),
                sense: via.iter().any(|v| sense.contains(v)),
                counts,
                matched,
                total,
                look: None,
                thumb: None,
                snippet: snippet(&body, &terms),
                via: (!via.is_empty()).then(|| via.join(", ")),
                terms,
            };
            Ok((Some((hit, quality, factor)), length))
        };

        let mut pool: Vec<(Hit, f64, f64)> = Vec::new();
        let mut taken = HashSet::new();
        if by_quality || most_words_first {
            let mut bytes = 0;
            for at in self.likeliest(&found, choices, any)? {
                if bytes >= POOL_BYTES {
                    break;
                }
                let (id, _, weight) = &found[at];
                taken.insert(*id);
                let (entry, length) = read(*id, *weight)?;
                bytes += length;
                pool.extend(entry);
            }
        }
        // Should none of those pass the filters, the rest are measured against a plain whole word.
        let best = Some(pool.iter().map(|p| p.1).fold(0.0_f64, f64::max)).filter(|&b| b > 0.0).unwrap_or(BODY_WEIGHT);
        let words = |hit: &Hit| std::cmp::Reverse(if most_words_first { hit.matched } else { 0 });
        if by_quality {
            pool.sort_by(|a, b| words(&a.0).cmp(&words(&b.0)).then((b.1 * b.2).total_cmp(&(a.1 * a.2))).then(a.0.id.cmp(&b.0.id)));
        } else {
            // Read most likely first; put back as the database ordered them.
            let place: HashMap<i64, usize> = found.iter().enumerate().map(|(at, f)| (f.0, at)).collect();
            pool.sort_by_key(|p| (words(&p.0), place[&p.0.id]));
        }

        let mut picture = self.db.prepare("SELECT thumb FROM files WHERE id = ?1")?;
        let mut finish = |mut hit: Hit| -> Result<Hit> {
            if !scope.bare {
                hit.thumb = picture.query_row([hit.id], |r| r.get(0)).optional()?.flatten();
            }
            if let (Some(thumb), true) = (&hit.thumb, scope.group && hit.kind == "image") {
                let body: String = self.db.query_row("SELECT body FROM texts WHERE rowid = ?1", [hit.id], |r| r.get(0))?;
                hit.look = Look::new(thumb, &body);
            }
            Ok(hit)
        };
        let scored = |mut hit: Hit, quality: f64, factor: f64| {
            if by_quality {
                hit.score = Some((percent(quality, best) * factor).round().clamp(1.0, 100.0) as u8);
            }
            hit
        };
        let mut hits = Vec::new();
        for (hit, quality, factor) in pool {
            if hits.len() == limit {
                break;
            }
            hits.push(finish(scored(hit, quality, factor))?);
        }
        for (id, _, weight) in &found {
            if hits.len() == limit {
                break;
            }
            if taken.contains(id) {
                continue;
            }
            if let (Some((hit, quality, factor)), _) = read(*id, *weight)? {
                hits.push(finish(scored(hit, quality, factor))?);
            }
        }
        if by_quality {
            never_rising(&mut hits);
        }
        Ok(hits)
    }

    /// Which of the files found are read before they are put in order, as places in `found`, likeliest first:
    /// those named after the words, those with them as whole words, and the database's own first ones.
    fn likeliest(&self, found: &[(i64, String, Option<f64>)], choices: &[Vec<String>], any: bool) -> Result<Vec<usize>> {
        let mut named: Vec<(usize, usize)> = Vec::new();
        for (at, (_, path, _)) in found.iter().enumerate() {
            let name = Path::new(path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            let name = query::flat(&name);
            let best: usize = choices.iter().map(|options| options.iter().map(|o| grade(&name, o)).max().unwrap_or(0)).sum();
            if best > 0 {
                named.push((best, at));
            }
        }
        named.sort_by_key(|&(best, at)| (std::cmp::Reverse(best), at));
        let mut order: Vec<usize> = named.into_iter().take(POOL_EXTRA).map(|(_, at)| at).collect();

        // When not everything is read, also those with the words as whole words.
        if found.len() > POOL {
            // The search index finds a word with a space, stop or line end around it without reading the texts.
            let any_of = |words: &[String]| {
                let forms: Vec<String> = words
                    .iter()
                    .flat_map(|o| {
                        [format!(" {o} "), format!(" {o}."), format!(" {o},"), format!("\n{o} "), format!(" {o}\n"), format!("\n{o}\n"), format!(" {o}\r")]
                    })
                    .filter(|form| form.chars().count() >= 3)
                    .map(|form| format!("\"{}\"", form.replace('"', "\"\"")))
                    .collect();
                format!("({})", forms.join(" OR "))
            };
            let whole: Vec<String> = choices.iter().map(|options| any_of(&line_breaks(options))).collect();
            let place: HashMap<i64, usize> = found.iter().enumerate().map(|(at, f)| (f.0, at)).collect();
            let mut statement = self.db.prepare("SELECT rowid FROM texts WHERE texts MATCH ?1 ORDER BY rank, rowid")?;
            let mut rows = statement.query([whole.join(if any { " OR " } else { " AND " })])?;
            let mut added = 0;
            while let Some(row) = rows.next()? {
                if added == POOL_EXTRA {
                    break;
                }
                if let Some(&at) = place.get(&row.get(0)?) {
                    order.push(at);
                    added += 1;
                }
            }
        }

        order.extend(0..found.len().min(POOL));
        let mut seen = HashSet::new();
        order.retain(|at| seen.insert(*at));
        Ok(order)
    }

    /// Where these files are, in the same order. Those no longer indexed are left out.
    pub fn paths(&self, ids: &[i64]) -> Result<Vec<PathBuf>> {
        let mut statement = self.db.prepare("SELECT path FROM files WHERE id = ?1")?;
        let mut found = Vec::new();
        for id in ids {
            found.extend(statement.query_row([id], |r| r.get::<_, String>(0)).optional()?.map(PathBuf::from));
        }
        Ok(found)
    }

    /// Differs once a file was added, changed or removed, also when there are as many as before.
    pub fn revision(&self) -> Result<i64> {
        Ok(self.setting("files_revision")?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// A number that differs once anything was saved to the index through another connection than this one.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    pub fn file(&self, id: i64) -> Result<FileInfo> {
        let (path, kind, pages, body): (String, String, String, String) = self
            .db
            .query_row(
                "SELECT path, kind, pages, body FROM files JOIN texts ON texts.rowid = files.id WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .context("that file is no longer indexed")?;
        let kind = match kind.as_str() {
            "pdf" => Kind::Pdf,
            "image" => Kind::Image,
            _ => Kind::Text,
        };
        // The first stored line is the file name.
        let body = body.split_once('\n').map(|(_, rest)| rest.to_owned()).unwrap_or_default();
        Ok(FileInfo { path: path.into(), kind, body, pages: serde_json::from_str(&pages)? })
    }
}

/// Rough relative width of a character in a proportional font.
/// Whether a file's text passes the exclusions and the filters that need it. `lower` is the text as it is searched.
fn keeps(query: &Query, body: &str, lower: &str) -> bool {
    !(query.category.is_some_and(|c| !c.fits(body))
        || query.exclude.iter().any(|x| query::has_phrase(lower, x))
        || (query.has_link && !query::contains_link(body))
        || (query.has_email && !query::contains_email(body))
        || (query.has_secret && !query::contains_secret(body))
        || (query.has_qr && !body.contains("\nQR code: ")))
}

/// The forms a lowercase letter can take in a text or a path. SQLite's `lower` and `LIKE` only know a to z.
fn cases(c: char) -> Vec<char> {
    let mut upper = c.to_uppercase();
    let mut forms = vec![c];
    if let (Some(u), None) = (upper.next(), upper.next()) {
        if u != c {
            forms.push(u);
        }
        // Greek has two small letters for it.
        if u == 'Σ' {
            forms.push(if c == 'σ' { 'ς' } else { 'σ' });
        }
    }
    forms
}

/// An SQL condition that holds when the text has this word of one or two letters, in any case.
fn has_short(word: &str) -> (String, Vec<Value>) {
    let mut forms = vec![String::new()];
    for c in word.chars() {
        // `lower` takes care of a to z.
        let ends = if c.is_ascii() { vec![c] } else { cases(c) };
        forms = forms.iter().flat_map(|f| ends.iter().map(move |e| format!("{f}{e}"))).collect();
    }
    let sql = vec!["instr(lower(texts.body), ?) > 0"; forms.len()].join(" OR ");
    (format!("({sql})"), forms.into_iter().map(Value::from).collect())
}

/// The conditions that do not depend on the words: type, folders and dates.
fn filters(query: &Query, scope: &Scope) -> (Vec<String>, Vec<Value>) {
    let mut clauses = vec!["1".to_owned()];
    let mut args: Vec<Value> = Vec::new();
    if let Some(kind) = query.kind {
        clauses.push("files.kind = ?".to_owned());
        args.push(kind.to_owned().into());
    }
    for folder in &query.folders {
        // A folder anywhere in the path whose name starts with what was typed.
        let pattern: String = folder
            .chars()
            .map(|c| match cases(c).as_slice() {
                // Signs that mean something to GLOB are taken literally.
                [_] if "*?[".contains(c) => format!("[{c}]"),
                [_] => c.to_string(),
                both => format!("[{}]", both.iter().collect::<String>()),
            })
            .collect();
        clauses.push("files.path GLOB ?".to_owned());
        args.push(format!("*/{pattern}*/*").into());
    }
    if let Some(category) = query.category {
        clauses.push(category.clause().to_owned());
    }
    for (bound, comparison) in [(query.from, ">="), (query.until, "<")] {
        if let Some(seconds) = bound {
            clauses.push(format!("files.mtime {comparison} ?"));
            args.push(seconds.saturating_mul(1_000_000_000).into());
        }
    }
    for (bound, column, comparison) in [
        (query.min_size, "files.size", ">="),
        (query.max_size, "files.size", "<="),
        (query.min_pages, "json_array_length(files.pages)", ">="),
        (query.max_pages, "json_array_length(files.pages)", "<="),
    ] {
        if let Some(limit) = bound {
            clauses.push(format!("{column} {comparison} ?"));
            args.push(i64::try_from(limit).unwrap_or(i64::MAX).into());
        }
    }
    if let Some(kind) = scope.kind {
        clauses.push("files.kind = ?".to_owned());
        args.push(kind.to_owned().into());
    }
    if let Some(folder) = scope.folder {
        // Every path inside sorts between "folder/" and "folder0", as '0' follows '/'.
        clauses.push("files.path >= ? AND files.path < ?".to_owned());
        args.push(format!("{folder}/").into());
        args.push(format!("{folder}0").into());
    }
    (clauses, args)
}

fn glyph_width(c: char) -> f32 {
    match c {
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.5,
        ' ' | 'f' | 'r' | 't' | '(' | ')' | '[' | ']' | '-' | '/' => 0.65,
        'm' | 'w' | 'M' | 'W' | '@' => 1.5,
        c if c.is_uppercase() => 1.2,
        _ => 1.0,
    }
}

/// Where the words sit on a page. Positions inside a line are estimated from character widths.
pub fn marks(lines: &[TextLine], words: &[String]) -> Vec<Mark> {
    let mut marks = Vec::new();
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    // A phrase can run over two lines, so phrases are looked for in all of them at once.
    let phrases: Vec<(usize, usize, usize, usize)> = words
        .iter()
        .enumerate()
        .filter(|(_, w)| w.contains(' '))
        .flat_map(|(term, w)| phrase_parts(&texts, w).into_iter().map(move |(line, from, count)| (line, term, from, count)))
        .collect();
    for (number, line) in lines.iter().enumerate() {
        // One lowercase letter per original one, so positions line up.
        let lower: String = line.text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
        // Running width before each character of the original text.
        let mut widths = vec![0.0];
        for c in line.text.chars() {
            widths.push(widths.last().unwrap() + glyph_width(c));
        }
        let total = widths.last().unwrap().max(1.0);
        let mark = |term: usize, first: usize, count: usize| {
            let start = widths[first] / total;
            let share = (widths[first + count] - widths[first]) / total;
            // The estimate can be off by part of a letter, so leave some room each side.
            let room = (line.x1 - line.x0) / lower.chars().count().max(1) as f32 * 0.5;
            let left = (line.x0 + (line.x1 - line.x0) * start - room).max(line.x0);
            let right = (line.x0 + (line.x1 - line.x0) * (start + share) + room).min(line.x1);
            Mark { term, x: left, y: line.y0, w: right - left, h: line.y1 - line.y0 }
        };
        for (term, word) in words.iter().enumerate().filter(|(_, w)| !w.contains(' ')) {
            for (at, found) in lower.match_indices(word.as_str()) {
                marks.push(mark(term, lower[..at].chars().count(), found.chars().count()));
            }
        }
        marks.extend(phrases.iter().filter(|p| p.0 == number).map(|&(_, term, from, count)| mark(term, from, count)));
    }
    marks
}

/// Where a phrase is in lines of text, whatever spaces and line ends are between its words. One stretch for each
/// line a match touches: the line, the first character in it and how many, in the order they are read.
fn phrase_parts(lines: &[&str], phrase: &str) -> Vec<(usize, usize, usize)> {
    let mut joined = String::new();
    // For each character of `joined`: its line and place there.
    let mut places = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        // The line end counts as a space after the last character.
        for (at, c) in line.chars().chain([' ']).enumerate() {
            let c = c.to_lowercase().next().unwrap_or(c);
            if !c.is_whitespace() {
                joined.push(c);
            } else if !joined.ends_with(' ') {
                joined.push(' ');
            } else {
                continue;
            }
            places.push((number, at));
        }
    }
    let mut parts = Vec::new();
    let (mut bytes, mut chars) = (0, 0);
    for (at, found) in joined.match_indices(phrase) {
        chars += joined[bytes..at].chars().count();
        bytes = at;
        let mut part: Option<(usize, usize, usize)> = None;
        for (&(line, place), _) in places[chars..].iter().zip(found.chars()).filter(|(_, c)| *c != ' ') {
            match &mut part {
                // Runs of spaces were dropped, so a stretch reaches to its last character, however far that is.
                Some(part) if part.0 == line => part.2 = place + 1 - part.1,
                _ => parts.extend(part.replace((line, place, 1))),
            }
        }
        parts.extend(part);
    }
    parts
}

/// The first line of a text that has one of the words, or where a phrase begins.
pub fn first_line(body: &str, words: &[String]) -> Option<usize> {
    let lines: Vec<&str> = body.lines().collect();
    let single = lines.iter().position(|line| {
        let lower = line.to_lowercase();
        words.iter().any(|w| !w.contains(' ') && lower.contains(w.as_str()))
    });
    let phrases = words.iter().filter(|w| w.contains(' ')).filter_map(|w| Some(phrase_parts(&lines, w).first()?.0));
    phrases.chain(single).min()
}

fn snippet(body: &str, words: &[String]) -> String {
    let mut lines = body.lines();
    let name = lines.next().unwrap_or_default();
    let found = lines.clone().find_map(|line| {
        let lower = line.to_lowercase();
        let first = words.iter().filter_map(|w| lower.find(w.as_str())).min()?;
        // Keep the match visible in very long lines.
        let start = lower[..first].chars().count().saturating_sub(30);
        Some(line.chars().skip(start).take(SNIPPET_CHARS).collect::<String>())
    });
    found
        .or_else(|| across_lines(lines.clone(), words))
        .or_else(|| lines.find(|l| !l.trim().is_empty()).map(|l| l.chars().take(SNIPPET_CHARS).collect()))
        .unwrap_or_else(|| name.to_owned())
        .trim()
        .to_owned()
}

/// A phrase that no single line holds is shown from the text with its lines joined.
fn across_lines<'a>(lines: impl Iterator<Item = &'a str>, words: &[String]) -> Option<String> {
    if !words.iter().any(|w| w.contains(' ')) {
        return None;
    }
    let text = query::flat(&lines.collect::<Vec<_>>().join("\n"));
    let lower = text.to_lowercase();
    let first = words.iter().filter_map(|w| lower.find(w.as_str())).min()?;
    let start = lower[..first].chars().count().saturating_sub(30);
    Some(text.chars().skip(start).take(SNIPPET_CHARS).collect())
}

/// Whether a file is plainly not there, also because something above it is now a file and no longer a folder. Any
/// other trouble, such as a folder that may not be opened, says nothing.
fn is_gone(file: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(file.metadata(), Err(e) if matches!(e.kind(), NotFound | NotADirectory))
}

fn hash_of(path: &Path, kind: Kind, size: i64) -> Option<String> {
    // Every picture that is read gets one, so what was learned about it survives reading it again.
    if kind == Kind::Text || size as u64 > Kind::Image.max_bytes() {
        return None;
    }
    Some(blake3::hash(&std::fs::read(path).ok()?).to_hex().to_string())
}

/// The home folder, every folder that holds it, and the whole disk are too much to index.
fn holds_home(path: &Path, home: Option<&Path>) -> bool {
    let home = home.map(|h| h.canonicalize().unwrap_or_else(|_| h.to_path_buf()));
    path.parent().is_none() || home.is_some_and(|h| h.starts_with(path))
}

/// Whether the user added this very file. The rules about types and places are for what is found inside folders.
fn added_itself(roots: &[String], file: &Path) -> bool {
    roots.iter().any(|r| Path::new(r) == file)
}

fn is_skipped(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    name.starts_with('.') || (entry.file_type().is_dir() && dir_is_skipped(&name, entry.path()))
}

/// Build folders, installed libraries and Python virtual environments (whatever they are called).
fn dir_is_skipped(name: &str, path: &Path) -> bool {
    SKIPPED_DIRS.contains(&name) || path.join("pyvenv.cfg").is_file()
}

/// The index holds the text of the user's files, so keep it readable by them only.
fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests;
