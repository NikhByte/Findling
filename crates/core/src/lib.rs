//! Findling's index: scan folders, store their text in SQLite, search it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

const EXTENSIONS: &[&str] = &["md", "markdown", "txt", "text", "log", "html", "htm", "json", "csv"];
const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__"];
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const MAX_LINES_PER_HIT: usize = 5;
const MAX_LINE_CHARS: usize = 200;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct IndexReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub failed: usize,
}

#[derive(Debug, Serialize)]
pub struct Line {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub path: String,
    pub lines: Vec<Line>,
}

pub struct Index {
    db: Connection,
}

/// `FINDLING_DB` points at a throwaway index for trials.
pub fn default_db_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FINDLING_DB") {
        return Ok(path.into());
    }
    let dir = dirs::data_dir().context("no data directory on this system")?;
    Ok(dir.join("findling").join("index.db"))
}

impl Index {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS files (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL UNIQUE,
                 mtime INTEGER NOT NULL,
                 size INTEGER NOT NULL
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS texts USING fts5(body, tokenize = 'trigram');",
        )?;
        Ok(Self { db })
    }

    /// Brings the index up to date with one folder. Never touches the files themselves.
    pub fn index_folder(&mut self, root: &Path) -> Result<IndexReport> {
        // A missing folder (say, an unplugged drive) must not empty the index.
        if !root.is_dir() {
            bail!("not a folder: {}", root.display());
        }
        let root = root.canonicalize()?;
        let mut report = IndexReport::default();
        let mut seen = HashSet::new();
        let tx = self.db.transaction()?;

        let walk = WalkDir::new(&root)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_skipped(e));
        for entry in walk {
            let Ok(entry) = entry else {
                report.failed += 1;
                continue;
            };
            if !entry.file_type().is_file() || !is_supported(entry.path()) {
                continue;
            }
            // Paths are stored as text; a name that is not UTF-8 cannot round-trip.
            let Some(path) = entry.path().to_str() else {
                report.failed += 1;
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                report.failed += 1;
                continue;
            };
            if meta.len() > MAX_BYTES {
                continue;
            }
            seen.insert(path.to_owned());

            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as i64);
            let size = meta.len() as i64;
            let old: Option<(i64, i64, i64)> = tx
                .query_row(
                    "SELECT id, mtime, size FROM files WHERE path = ?1",
                    [path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if matches!(old, Some((_, m, s)) if m == mtime && s == size) {
                report.unchanged += 1;
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else {
                report.failed += 1;
                continue;
            };
            let body = String::from_utf8_lossy(&bytes);
            let id = match old {
                Some((id, _, _)) => {
                    tx.execute(
                        "UPDATE files SET mtime = ?2, size = ?3 WHERE id = ?1",
                        params![id, mtime, size],
                    )?;
                    tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
                    report.updated += 1;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO files (path, mtime, size) VALUES (?1, ?2, ?3)",
                        params![path, mtime, size],
                    )?;
                    report.added += 1;
                    tx.last_insert_rowid()
                }
            };
            tx.execute("INSERT INTO texts (rowid, body) VALUES (?1, ?2)", params![id, body])?;
        }

        let stored: Vec<(i64, String)> = tx
            .prepare("SELECT id, path FROM files")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in stored {
            let file = Path::new(&path);
            // Only drop what is really gone, not what we merely could not read.
            if file.starts_with(&root) && !seen.contains(&path) && matches!(file.try_exists(), Ok(false)) {
                tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
                tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
                report.removed += 1;
            }
        }
        tx.commit()?;
        Ok(report)
    }

    /// Every word must appear somewhere in the file. Partial words match.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        // The trigram index needs three characters; shorter words are scanned.
        let (long, short): (Vec<&String>, Vec<&String>) =
            words.iter().partition(|w| w.chars().count() >= 3);

        let mut clauses = Vec::new();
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
            "SELECT files.path, texts.body FROM texts JOIN files ON files.id = texts.rowid
             WHERE {} ORDER BY {order} LIMIT {limit}",
            clauses.join(" AND ")
        );
        let mut statement = self.db.prepare(&sql)?;
        let hits = statement
            .query_map(params_from_iter(args), |r| {
                let body: String = r.get(1)?;
                Ok(Hit { path: r.get(0)?, lines: matching_lines(&body, &words) })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(hits)
    }

    pub fn contains(&self, path: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT 1 FROM files WHERE path = ?1", [path], |_| Ok(()))
            .optional()?
            .is_some())
    }
}

fn matching_lines(body: &str, words: &[String]) -> Vec<Line> {
    body.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let lower = line.to_lowercase();
            let first = words.iter().filter_map(|w| lower.find(w.as_str())).min()?;
            // Keep the match visible in very long lines.
            let start = lower[..first].chars().count().saturating_sub(40);
            let text = line.trim_end().chars().skip(start).take(MAX_LINE_CHARS).collect();
            Some(Line { number: i + 1, text })
        })
        .take(MAX_LINES_PER_HIT)
        .collect()
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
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
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, PathBuf, Index) {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        fs::create_dir(&docs).unwrap();
        let index = Index::open(&tmp.path().join("db/index.db")).unwrap();
        (tmp, docs, index)
    }

    fn names(index: &Index, query: &str) -> Vec<String> {
        let mut names: Vec<String> = index
            .search(query, 50)
            .unwrap()
            .iter()
            .map(|h| Path::new(&h.path).file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn finds_partial_words_across_lines() {
        let (_tmp, docs, mut index) = setup();
        fs::write(docs.join("a.md"), "Invoice 42\n\ndue in March\n").unwrap();
        fs::write(docs.join("b.txt"), "invoice for April\n").unwrap();
        index.index_folder(&docs).unwrap();

        assert_eq!(names(&index, "invoi march"), ["a.md"]);
        assert_eq!(names(&index, "INVOICE"), ["a.md", "b.txt"]);
        let hit = &index.search("march", 50).unwrap()[0];
        assert_eq!((hit.lines[0].number, hit.lines[0].text.as_str()), (3, "due in March"));
    }

    #[test]
    fn short_words_and_punctuation_are_literal() {
        let (_tmp, docs, mut index) = setup();
        fs::write(docs.join("a.txt"), "c++ is not \"go\"\n").unwrap();
        index.index_folder(&docs).unwrap();

        for query in ["c++", "go", "NOT", "\"go", "is c++"] {
            assert_eq!(names(&index, query), ["a.txt"], "query {query}");
        }
        assert!(names(&index, "zz").is_empty());
        assert!(names(&index, "   ").is_empty());
    }

    #[test]
    fn follows_edits_and_deletions() {
        let (_tmp, docs, mut index) = setup();
        let file = docs.join("a.txt");
        fs::write(&file, "apple").unwrap();
        assert_eq!(index.index_folder(&docs).unwrap().added, 1);
        assert_eq!(index.index_folder(&docs).unwrap().unchanged, 1);

        fs::write(&file, "banana split").unwrap();
        assert_eq!(index.index_folder(&docs).unwrap().updated, 1);
        assert!(names(&index, "apple").is_empty());
        assert_eq!(names(&index, "banana"), ["a.txt"]);

        fs::remove_file(&file).unwrap();
        assert_eq!(index.index_folder(&docs).unwrap().removed, 1);
        assert!(names(&index, "banana").is_empty());
    }

    #[test]
    fn skips_hidden_and_keeps_index_when_folder_vanishes() {
        let (_tmp, docs, mut index) = setup();
        fs::create_dir(docs.join(".secret")).unwrap();
        fs::write(docs.join(".secret/key.txt"), "password").unwrap();
        fs::write(docs.join("a.txt"), "password policy").unwrap();
        index.index_folder(&docs).unwrap();
        assert_eq!(names(&index, "password"), ["a.txt"]);

        fs::remove_dir_all(&docs).unwrap();
        assert!(index.index_folder(&docs).is_err());
        assert_eq!(names(&index, "password"), ["a.txt"]);
    }
}
