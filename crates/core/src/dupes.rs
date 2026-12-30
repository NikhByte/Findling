//! Files that are there more than once: exact copies, and pictures that look nearly the same.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::{Index, Look};

#[derive(Debug, Clone, Serialize)]
pub struct Copy {
    pub id: i64,
    pub path: String,
    pub size: i64,
    /// Seconds since 1970.
    pub modified: i64,
}

#[derive(Debug, Serialize)]
pub struct Group {
    /// The files are byte for byte the same. Otherwise they are pictures that only look alike.
    pub exact: bool,
    /// Every one of them sits in the same folder.
    pub same_folder: bool,
    /// The oldest first.
    pub files: Vec<Copy>,
}

fn group(exact: bool, mut files: Vec<Copy>) -> Group {
    files.sort_by(|a, b| (a.modified, a.path.len(), &a.path).cmp(&(b.modified, b.path.len(), &b.path)));
    let same_folder = files.iter().all(|f| Path::new(&f.path).parent() == Path::new(&files[0].path).parent());
    Group { exact, same_folder, files }
}

impl Index {
    /// Groups of copies, those within one folder first, then the ones that waste the most room.
    pub fn duplicates(&mut self) -> Result<Vec<Group>> {
        let mut waiting = usize::MAX;
        loop {
            let left = self.backfill_hashes(200)?;
            if left == 0 || left >= waiting {
                break;
            }
            waiting = left;
        }
        let mut statement = self.db.prepare(
            "SELECT files.id, files.path, files.size, files.mtime, files.hash, files.kind FROM files ORDER BY files.mtime, files.path",
        )?;
        // Asked for one picture at a time: the sort above would otherwise carry every text and small picture along.
        let mut look = self.db.prepare("SELECT files.thumb, texts.body FROM files JOIN texts ON texts.rowid = files.id WHERE files.id = ?1 AND files.thumb IS NOT NULL")?;
        let mut rows = statement.query([])?;
        let mut exact: HashMap<String, Vec<Copy>> = HashMap::new();
        // One picture of each content, so exact copies are not listed a second time as look-alikes.
        let mut seen = HashSet::new();
        let mut pictures: Vec<(Look, Copy)> = Vec::new();
        while let Some(row) = rows.next()? {
            let file = Copy { id: row.get(0)?, path: row.get(1)?, size: row.get(2)?, modified: row.get::<_, i64>(3)? / 1_000_000_000 };
            let hash = row.get::<_, Option<String>>(4)?.filter(|h| !h.is_empty());
            if let Some(hash) = &hash {
                exact.entry(hash.clone()).or_default().push(file.clone());
                if !seen.insert(hash.clone()) {
                    continue;
                }
            }
            if row.get::<_, String>(5)? == "image" {
                let parts = look.query_row([file.id], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))).optional()?;
                if let Some(look) = parts.and_then(|(thumb, body)| Look::new(&thumb, &body)) {
                    pictures.push((look, file));
                }
            }
        }
        let mut groups: Vec<Group> = exact.into_values().filter(|f| f.len() > 1).map(|f| group(true, f)).collect();
        let mut taken = vec![false; pictures.len()];
        for first in 0..pictures.len() {
            if taken[first] {
                continue;
            }
            let (look, file) = &pictures[first];
            let mut alike = vec![file.clone()];
            for (at, (other, file)) in pictures.iter().enumerate().skip(first + 1) {
                if !taken[at] && look.nearly(other) {
                    taken[at] = true;
                    alike.push(file.clone());
                }
            }
            if alike.len() > 1 {
                groups.push(group(false, alike));
            }
        }
        let extra = |g: &Group| g.files.iter().skip(1).map(|f| f.size).sum::<i64>();
        groups.sort_by_key(|g| (!g.exact, !g.same_folder, std::cmp::Reverse(extra(g))));
        Ok(groups)
    }
}

impl Look {
    /// Stricter than the folding in search results: without words to compare, the pictures must be closer.
    pub(crate) fn nearly(&self, other: &Self) -> bool {
        let apart = (self.hash ^ other.hash).count_ones();
        // The cheap test first: nearly every pair fails it, and comparing words takes far longer.
        !self.plain() && !other.plain() && apart <= 8 && self.matches(other) && (!self.words.is_empty() && !other.words.is_empty() || apart <= 3)
    }
}
