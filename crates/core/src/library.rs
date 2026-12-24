//! What the window needs besides searching: the folder tree, counts, settings and exclusions.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::Index;

#[derive(Debug, Serialize, PartialEq)]
pub struct Folder {
    pub path: String,
    pub name: String,
    /// 0 for a folder the user added.
    pub depth: usize,
    /// Files inside, at any depth.
    pub count: usize,
    pub has_children: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Counts {
    pub all: usize,
    pub image: usize,
    pub pdf: usize,
    pub text: usize,
    pub failed: usize,
    /// Skipped because reading them took too long.
    pub slow: usize,
}

impl Index {
    pub fn counts(&self) -> Result<Counts> {
        let mut counts = Counts::default();
        let mut statement = self.db.prepare("SELECT kind, failed, count(*) FROM files GROUP BY kind, failed")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let (kind, failed, n): (String, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let n = n as usize;
            counts.all += n;
            match kind.as_str() {
                "image" => counts.image += n,
                "pdf" => counts.pdf += n,
                _ => counts.text += n,
            }
            match failed {
                0 => {}
                2 => counts.slow += n,
                _ => counts.failed += n,
            }
        }
        Ok(counts)
    }

    /// Every added folder with its subfolders, in the order a tree shows them.
    pub fn folders(&self) -> Result<Vec<Folder>> {
        let roots = self.roots()?;
        // Keyed by path components, so children sort directly after their parent.
        let mut found: BTreeMap<Vec<String>, (String, usize, usize)> = BTreeMap::new();
        let top: Vec<&String> = roots
            .iter()
            .filter(|r| !roots.iter().any(|o| o != *r && Path::new(r).starts_with(o)))
            .filter(|r| !Path::new(r).is_file())
            .collect();
        let key = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>();
        for root in &top {
            found.insert(key(Path::new(root)), ((*root).clone(), 0, 0));
        }
        let mut statement = self.db.prepare("SELECT path FROM files")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let file = Path::new(&path);
            let Some(root) = top.iter().find(|r| file.starts_with(r)) else { continue };
            let root_depth = Path::new(root).components().count();
            for dir in file.ancestors().skip(1) {
                if !dir.starts_with(root) {
                    break;
                }
                let entry = found
                    .entry(key(dir))
                    .or_insert_with(|| (dir.to_string_lossy().into_owned(), dir.components().count() - root_depth, 0));
                entry.2 += 1;
            }
        }
        let keys: Vec<&Vec<String>> = found.keys().collect();
        Ok(found
            .iter()
            .enumerate()
            .map(|(i, (key, (path, depth, count)))| Folder {
                path: path.clone(),
                name: key.last().cloned().unwrap_or_default(),
                depth: *depth,
                count: *count,
                has_children: keys.get(i + 1).is_some_and(|next| next.starts_with(key)),
            })
            .collect())
    }

    pub fn excluded(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT path FROM excluded ORDER BY path")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// An excluded folder is forgotten now and skipped from then on. Its files stay on disk.
    pub fn set_excluded(&mut self, path: &str, exclude: bool) -> Result<()> {
        if !exclude {
            self.db.execute("DELETE FROM excluded WHERE path = ?1", [path])?;
            return Ok(());
        }
        self.db.execute("INSERT OR IGNORE INTO excluded (path) VALUES (?1)", [path])?;
        for (id, file) in self.all_files()? {
            if Path::new(&file).starts_with(path) {
                self.delete(id)?;
            }
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            [key, value],
        )?;
        Ok(())
    }

    /// Reads every file again at the next refresh.
    pub fn reread_all(&self) -> Result<()> {
        self.db.execute("UPDATE files SET mtime = -1", [])?;
        Ok(())
    }

    /// Empties the index. Added folders and settings stay.
    pub fn clear(&mut self) -> Result<()> {
        // Dropping the search index frees its pages at once. Deleting its rows would add a note for each of them
        // and make the file larger. Picture vectors go too, because file numbers start again from one.
        let tx = self.db.transaction()?;
        tx.execute_batch(&format!(
            "DROP TABLE texts; {}; DELETE FROM files; DELETE FROM vocab; DELETE FROM image_vecs;
             UPDATE settings SET value = '0' WHERE key = '{}';",
            crate::TEXTS,
            crate::TIDY_COUNT
        ))?;
        tx.commit()?;
        Ok(())
    }

    /// Drops one file from the index, after it was moved to the trash.
    pub fn forget(&mut self, id: i64) -> Result<()> {
        self.delete(id)
    }
}
