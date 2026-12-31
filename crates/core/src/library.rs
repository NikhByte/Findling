//! What the window needs besides searching: the folder tree, counts, settings and exclusions.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::Result;
use rusqlite::{params_from_iter, OptionalExtension};
use serde::Serialize;

use crate::category::Category;
use crate::{filters, query, Index, Scope};

#[derive(Debug, Clone, Serialize, PartialEq)]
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

    /// Files found by name only, because they are too large to read.
    pub fn too_large_count(&self) -> Result<usize> {
        let sql = "SELECT count(*) FROM files WHERE partial = 2";
        Ok(self.db.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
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
        let mut gone = self.all_files()?;
        gone.retain(|(_, file)| Path::new(file).starts_with(path));
        self.delete(&gone.iter().map(|f| f.0).collect::<Vec<_>>())
    }

    /// The user's own folders with the most files, `most` at the most, with the number that `in:"name"` finds. Folders a
    /// category already stands for are left out, and so are those with fewer than `least` files.
    pub fn albums(&self, most: usize, least: usize) -> Result<Vec<(String, usize)>> {
        let known = [Category::Screenshot, Category::Camera, Category::WhatsApp, Category::Download].map(|c| format!("NOT {}", c.clause()));
        let mut statement = self.db.prepare(&format!("SELECT files.path FROM files WHERE {}", known.join(" AND ")))?;
        let mut rows = statement.query([])?;
        let mut sizes: HashMap<String, usize> = HashMap::new();
        while let Some(row) = rows.next()? {
            let name = Path::new(row.get_ref(0)?.as_str()?).parent().and_then(Path::file_name).and_then(|n| n.to_str());
            // A quote cannot be typed inside `in:"..."`. Names such as "0" or "100" say nothing.
            if let Some(name) = name.filter(|n| !n.contains('"') && n.chars().filter(|c| c.is_alphabetic()).count() >= 2) {
                *sizes.entry(name.to_owned()).or_default() += 1;
            }
        }
        let mut found: Vec<(String, usize)> = sizes.into_iter().filter(|(_, n)| *n >= least).collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(most);
        for (name, count) in &mut found {
            let query = query::parse(&format!("in:\"{name}\""));
            let (clauses, args) = filters(&query, &Scope::default());
            let sql = format!("SELECT count(*) FROM files WHERE {}", clauses.join(" AND "));
            *count = self.db.query_row(&sql, params_from_iter(args), |r| r.get::<_, i64>(0))? as usize;
        }
        Ok(found)
    }

    /// How many files are of this kind, the same ones that `is:` finds.
    pub fn count_category(&self, category: Category) -> Result<usize> {
        let query = query::Query { category: Some(category), ..Default::default() };
        let (clauses, args) = filters(&query, &Scope::default());
        let filter = clauses.join(" AND ");
        if !category.needs_text() {
            let sql = format!("SELECT count(*) FROM files WHERE {filter}");
            return Ok(self.db.query_row(&sql, params_from_iter(args), |r| r.get::<_, i64>(0))? as usize);
        }
        let mut statement = self.db.prepare(&format!("SELECT texts.body FROM files JOIN texts ON texts.rowid = files.id WHERE {filter}"))?;
        let mut rows = statement.query(params_from_iter(args))?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += usize::from(category.fits(row.get_ref(0)?.as_str()?));
        }
        Ok(count)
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
        // and make the file larger. Picture vectors go with the files. File numbers carry on from where they were.
        let tx = self.db.transaction()?;
        crate::keep_highest_id(&tx)?;
        tx.execute_batch(&format!(
            "DROP TABLE texts; {}; DELETE FROM files; DELETE FROM vocab; DELETE FROM image_vecs;
             UPDATE settings SET value = '0' WHERE key = '{}';",
            crate::TEXTS,
            crate::TIDY_COUNT
        ))?;
        crate::count_change(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Drops one file from the index, after it was moved to the trash.
    pub fn forget(&mut self, id: i64) -> Result<()> {
        self.delete(&[id])
    }
}
