//! Findling's index: watch chosen folders, store their text in SQLite, search it.

pub mod extract;
pub mod ocr;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

pub use extract::{Kind, TextLine};
use ocr::Ocr;

const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__", "venv"];
const SNIPPET_CHARS: usize = 160;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct IndexReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub failed: usize,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub id: i64,
    pub path: String,
    pub kind: String,
    /// Seconds since 1970.
    pub modified: i64,
    pub snippet: String,
    #[serde(skip)]
    pub thumb: Option<Vec<u8>>,
}

/// A rectangle as fractions of the page size.
#[derive(Debug, Serialize, PartialEq)]
pub struct Mark {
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
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir().context("no data directory on this system")?.join("findling"))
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
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch(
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
                 thumb BLOB
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS texts USING fts5(body, tokenize = 'trigram');",
        )?;
        Ok(Self { db })
    }

    /// Remembers a folder or a single file to keep indexed.
    pub fn add_root(&self, path: &Path) -> Result<()> {
        let path = path.canonicalize().with_context(|| format!("not found: {}", path.display()))?;
        if path.parent().is_none() || dirs::home_dir().is_some_and(|home| path == home) {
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
        for (id, path) in self.all_files()? {
            let file = Path::new(&path);
            if file.starts_with(root) && !remaining.iter().any(|r| file.starts_with(r)) {
                self.delete(id)?;
            }
        }
        Ok(())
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
        self.db.execute("UPDATE files SET mtime = -1 WHERE failed = 1", [])?;
        Ok(())
    }

    pub fn failed_count(&self) -> Result<usize> {
        let sql = "SELECT count(*) FROM files WHERE failed = 1";
        Ok(self.db.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Brings the index up to date with every root. Never touches the files themselves.
    /// `progress` gets (done, total, current path) and returns false to stop.
    pub fn refresh(
        &mut self,
        ocr: Option<&Ocr>,
        progress: &mut dyn FnMut(usize, usize, &str) -> bool,
    ) -> Result<IndexReport> {
        let mut report = IndexReport::default();
        let roots = self.roots()?;
        let mut pending = Vec::new();
        let mut known: HashMap<String, (i64, i64, i64)> = self
            .db
            .prepare("SELECT path, id, mtime, size FROM files")?
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?
            .collect::<rusqlite::Result<_>>()?;

        for root in &roots {
            let walk = WalkDir::new(root)
                .into_iter()
                .filter_entry(|e| e.depth() == 0 || !is_skipped(e));
            for entry in walk.filter_map(Result::ok) {
                if !entry.file_type().is_file() {
                    continue;
                }
                // Paths are stored as text; a name that is not UTF-8 cannot round-trip.
                let (Some(kind), Some(path)) = (Kind::of(entry.path()), entry.path().to_str()) else {
                    continue;
                };
                let Ok(meta) = entry.metadata() else { continue };
                if meta.len() > kind.max_bytes() {
                    continue;
                }
                // Without the models, leave images for later instead of marking them failed.
                if kind == Kind::Image && ocr.is_none() {
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as i64);
                let size = meta.len() as i64;
                let old = known.remove(path);
                if matches!(old, Some((_, m, s)) if m == mtime && s == size) {
                    report.unchanged += 1;
                    continue;
                }
                pending.push(Pending { path: path.to_owned(), kind, mtime, size, old: old.map(|o| o.0) });
            }
        }

        // Drop what is gone. A missing root (say, an unplugged drive) keeps its entries.
        let absent: Vec<&String> = roots.iter().filter(|r| !Path::new(r).exists()).collect();
        for (path, (id, _, _)) in &known {
            let file = Path::new(path);
            let kept_for_later = absent.iter().any(|r| file.starts_with(r));
            let orphan = !roots.iter().any(|r| file.starts_with(r));
            if !kept_for_later && (orphan || matches!(file.try_exists(), Ok(false))) {
                self.delete(*id)?;
                report.removed += 1;
            }
        }

        // Cheap files first so search is useful at once, then newest first.
        pending.sort_by_key(|p| (p.kind == Kind::Image, p.kind == Kind::Pdf, -p.mtime));
        pending.dedup_by(|a, b| a.path == b.path);
        let total = pending.len();
        for (done, item) in pending.into_iter().enumerate() {
            if !progress(done, total, &item.path) {
                break;
            }
            // A broken file must not stop the rest.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                extract::extract(Path::new(&item.path), item.kind, ocr)
            }));
            let (data, failed) = match outcome {
                Ok(Ok(data)) => (data, false),
                _ => (extract::Extracted::default(), true),
            };
            self.store(&item, &data, failed)?;
            match (failed, item.old) {
                (true, _) => report.failed += 1,
                (false, Some(_)) => report.updated += 1,
                (false, None) => report.added += 1,
            }
        }
        Ok(report)
    }

    fn store(&mut self, item: &Pending, data: &extract::Extracted, failed: bool) -> Result<()> {
        let pages = serde_json::to_string(&data.pages)?;
        let tx = self.db.transaction()?;
        if let Some(id) = item.old {
            tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
            tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
        }
        // An updated file keeps its id, so an open window still points at it.
        tx.execute(
            "INSERT INTO files (id, path, kind, mtime, size, failed, pages, thumb)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![item.old, item.path, item.kind.name(), item.mtime, item.size, failed, pages, data.thumb],
        )?;
        // The file name is searchable too.
        let name = Path::new(&item.path).file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO texts (rowid, body) VALUES (?1, ?2)",
            params![id, format!("{name}\n{}", data.body)],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn delete(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
        tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    fn all_files(&self) -> Result<Vec<(i64, String)>> {
        Ok(self
            .db
            .prepare("SELECT id, path FROM files")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Every word must appear somewhere in the file or its name. Partial words match.
    /// An empty query lists the newest files.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let words = words(query);
        // The trigram index needs three characters; shorter words are scanned.
        let (long, short): (Vec<&String>, Vec<&String>) =
            words.iter().partition(|w| w.chars().count() >= 3);

        let mut clauses = vec!["1".to_owned()];
        let mut args = Vec::new();
        if !long.is_empty() {
            clauses.push("texts MATCH ?".to_owned());
            // Quoting keeps punctuation and words like NOT literal.
            args.push(
                long.iter()
                    .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" AND "),
            );
        }
        for word in short {
            clauses.push("instr(lower(texts.body), ?) > 0".to_owned());
            args.push(word.clone());
        }
        let order = if long.is_empty() { "files.mtime DESC" } else { "bm25(texts), files.mtime DESC" };
        let sql = format!(
            "SELECT files.id, files.path, files.kind, files.mtime, files.thumb, texts.body
             FROM texts JOIN files ON files.id = texts.rowid
             WHERE {} ORDER BY {order} LIMIT {limit}",
            clauses.join(" AND ")
        );
        let mut statement = self.db.prepare(&sql)?;
        let hits = statement
            .query_map(params_from_iter(args), |r| {
                let body: String = r.get(5)?;
                Ok(Hit {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    kind: r.get(2)?,
                    modified: r.get::<_, i64>(3)? / 1_000_000_000,
                    thumb: r.get(4)?,
                    snippet: snippet(&body, &words),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(hits)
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

pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Rough relative width of a character in a proportional font.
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
    for line in lines {
        // One lowercase letter per original one, so positions line up.
        let lower: String = line.text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
        // Running width before each character of the original text.
        let mut widths = vec![0.0];
        for c in line.text.chars() {
            widths.push(widths.last().unwrap() + glyph_width(c));
        }
        let total = widths.last().unwrap().max(1.0);
        for word in words {
            for (at, found) in lower.match_indices(word.as_str()) {
                let first = lower[..at].chars().count();
                let start = widths[first] / total;
                let share = (widths[first + found.chars().count()] - widths[first]) / total;
                marks.push(Mark {
                    x: line.x0 + (line.x1 - line.x0) * start,
                    y: line.y0,
                    w: (line.x1 - line.x0) * share,
                    h: line.y1 - line.y0,
                });
            }
        }
    }
    marks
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
        .or_else(|| lines.find(|l| !l.trim().is_empty()).map(|l| l.chars().take(SNIPPET_CHARS).collect()))
        .unwrap_or_else(|| name.to_owned())
        .trim()
        .to_owned()
}

fn is_skipped(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    name.starts_with('.') || (entry.file_type().is_dir() && SKIPPED_DIRS.contains(&name.as_ref()))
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
