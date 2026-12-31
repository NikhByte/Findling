//! Which folders inside an added one are looked at: software projects and links that lead elsewhere.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::Result;
use walkdir::WalkDir;

use crate::extract::{self, Kind};
use crate::{dir_is_skipped, is_skipped, Index, Wanted, SKIPPED_DIRS};

/// The setting that keeps the project folders left out at the last look.
const SKIPPED_SETTING: &str = "skipped_project_paths";
/// How much of a folder is looked at to tell what it mostly holds.
const SAMPLE_DEPTH: usize = 8;
const SAMPLE_ENTRIES: usize = 3000;
/// Code-like files that hold settings or data, so they do not show that a folder is software.
const DATA_EXTENSIONS: &[&str] = &["json", "xml", "yml", "yaml", "toml", "ini", "cfg", "conf", "env"];
/// Source files of languages that are not indexed, which still show that a folder is software.
const OTHER_SOURCE: &[&str] = &["zig", "ex", "exs", "erl", "hs", "ml", "clj", "m", "mm", "jl", "nim", "f90", "asm", "svelte", "ipynb"];
/// Files that nearly every software project carries, so they do not count as the user's documents.
const PROJECT_PAPERS: &[&str] = &["readme", "license", "licence", "copying", "changelog", "contributing", "code_of_conduct", "security", "authors", "notice", "requirements", "cmakelists"];

/// Whether a folder is a software project, and not only a folder that happens to be kept in git or has a list of
/// packages beside a thesis.
pub(crate) fn looks_like_project(dir: &Path) -> bool {
    let markers: Vec<&str> = extract::PROJECT_MARKERS.iter().copied().filter(|m| dir.join(m).exists()).collect();
    // A notes vault is never a project.
    if markers.is_empty() || dir.join(".obsidian").is_dir() {
        return false;
    }
    let (source, documents) = sample(dir);
    // A build file says much more than version control or a list of Python packages.
    if markers.iter().any(|m| !matches!(*m, ".git" | "requirements.txt")) {
        !(documents >= 5 && documents > source * 4)
    } else {
        documents == 0 || documents <= source
    }
}

/// (source files, weight of documents) near the top of a folder. PDF and office files count twice, because
/// software seldom holds them.
fn sample(dir: &Path) -> (usize, usize) {
    let (mut source, mut documents, mut seen) = (0, 0, 0);
    // (folder, depth, holds the program's own pictures, holds its manual)
    let mut queue = VecDeque::from([(dir.to_path_buf(), 0, false, false)]);
    while let Some((folder, depth, assets, manual)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).take(SAMPLE_ENTRIES - seen).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        seen += entries.len();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let Ok(file_type) = entry.file_type() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                if depth < SAMPLE_DEPTH && !dir_is_skipped(&name, &path) {
                    let assets = assets || matches!(name.as_str(), "assets" | "icons" | "static" | "public" | "res" | "resources");
                    let manual = manual || matches!(name.as_str(), "doc" | "docs" | "documentation");
                    queue.push_back((path, depth + 1, assets, manual));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let ext = ext.as_str();
            if OTHER_SOURCE.contains(&ext) || (extract::is_code(&path) && !DATA_EXTENSIONS.contains(&ext)) {
                source += 1;
            } else if ext == "pdf" || crate::office::is_office(&path) {
                documents += 2;
            } else if Kind::of(&path) == Some(Kind::Image) {
                documents += usize::from(!assets);
            } else if matches!(ext, "md" | "markdown" | "txt" | "text" | "tex" | "bib" | "csv" | "eml") {
                let stem = name.split('.').next().unwrap_or_default();
                documents += usize::from(!manual && !PROJECT_PAPERS.contains(&stem));
            }
        }
        if seen >= SAMPLE_ENTRIES {
            break;
        }
    }
    (source, documents)
}

/// Whether a link may be followed. `parent` is the real folder the link is in, so a link back up cannot loop,
/// and nothing that holds the whole home folder is ever taken in.
fn may_follow(target: &Path, parent: &Path, root: &Path, home: &Path) -> bool {
    target.parent().is_some() && !home.starts_with(target) && !parent.starts_with(target) && !root.starts_with(target)
}

fn hidden_or_build(name: Option<&OsStr>, dir: bool) -> bool {
    let name = name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.starts_with('.') || (dir && SKIPPED_DIRS.contains(&name.as_str()))
}

/// The walking rules for one look at the added folders. Each folder is judged once, so the walk and the clean-up
/// of old entries always agree.
pub(crate) struct Rules {
    roots: Vec<String>,
    /// Where the added folders really are.
    real_roots: Vec<PathBuf>,
    home: PathBuf,
    excluded: Vec<String>,
    included: Vec<String>,
    include_code: bool,
    projects: HashMap<PathBuf, bool>,
    links: HashMap<PathBuf, bool>,
    /// Real places already reached through a link, so nothing is indexed twice.
    linked_dirs: HashSet<PathBuf>,
    linked_files: HashSet<PathBuf>,
    /// The linked folders that were walked: the path as reached, and where it really leads.
    pub(crate) followed: Vec<(PathBuf, PathBuf)>,
    /// The project folders left out.
    pub(crate) skipped: BTreeSet<String>,
    /// Set for a limited look: the walk goes only down to these paths and follows no links.
    pub(crate) only: Option<Wanted>,
    /// A limited look came across a link.
    pub(crate) met_link: bool,
}

impl Rules {
    pub(crate) fn new(roots: &[String], excluded: Vec<String>, included: Vec<String>, include_code: bool) -> Self {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        Self {
            roots: roots.to_vec(),
            real_roots: roots.iter().map(|r| real(Path::new(r))).collect(),
            home: dirs::home_dir().map(|h| real(&h)).unwrap_or_default(),
            excluded,
            included,
            include_code,
            projects: HashMap::new(),
            links: HashMap::new(),
            linked_dirs: HashSet::new(),
            linked_files: HashSet::new(),
            followed: Vec::new(),
            skipped: BTreeSet::new(),
            only: None,
            met_link: false,
        }
    }

    /// A project folder that is left out. What the user chose to include never is.
    fn is_project(&mut self, dir: &Path) -> bool {
        if let Some(known) = self.projects.get(dir) {
            return *known;
        }
        let is = !self.included.iter().any(|i| dir.starts_with(i)) && looks_like_project(dir);
        self.projects.insert(dir.to_path_buf(), is);
        is
    }

    /// Whether a file sits in a project folder below its added folder.
    pub(crate) fn in_project(&mut self, file: &Path) -> bool {
        let Some(root) = self.roots.iter().find(|r| file.starts_with(r)).cloned() else { return false };
        file.ancestors().skip(1).take_while(|d| *d != Path::new(&root) && d.starts_with(&root)).any(|d| self.is_project(d))
    }

    /// Whether a path goes through a link below its added folder. Such an entry stays only while the walk still
    /// reaches it: the link may now lead somewhere that is not followed.
    pub(crate) fn through_link(&mut self, file: &Path) -> bool {
        let Some(root) = self.roots.iter().find(|r| file.starts_with(r)) else { return false };
        let links = &mut self.links;
        file.ancestors()
            .take_while(|p| *p != Path::new(root) && p.starts_with(root))
            .any(|p| *links.entry(p.to_path_buf()).or_insert_with(|| p.is_symlink()))
    }

    /// Whether a path goes through a linked folder that is still there but leads nowhere right now, like one on an
    /// unplugged drive. A link to a single file has nothing below it.
    pub(crate) fn behind_dead_link(&self, file: &Path) -> bool {
        let Some(root) = self.roots.iter().find(|r| file.starts_with(r)) else { return false };
        file.ancestors()
            .skip(1)
            .take_while(|p| *p != Path::new(root) && p.starts_with(root))
            .any(|p| p.is_symlink() && !p.exists())
    }

    /// Every file to look at under one added folder, with links followed where that is safe. Paths are as
    /// reached under the added folder.
    pub(crate) fn files(&mut self, root: &str) -> Vec<PathBuf> {
        let real_root = Path::new(root).canonicalize().unwrap_or_else(|_| root.into());
        let (mut files, mut dirs, mut file_links) = (Vec::new(), VecDeque::new(), Vec::new());
        let mut links = self.walk(Path::new(root), None, &mut files);
        if self.only.is_some() {
            self.met_link |= !links.is_empty();
            return files;
        }
        loop {
            // In a fixed order, so the same one of two links wins every time.
            links.sort();
            for link in links.drain(..) {
                if link.is_dir() {
                    dirs.push_back(link);
                } else {
                    file_links.push(link);
                }
            }
            let Some(link) = dirs.pop_front() else { break };
            let Some(target) = self.target_of(&link, &real_root) else { continue };
            if hidden_or_build(target.file_name(), true) || target.ancestors().any(|d| self.linked_dirs.contains(d)) {
                continue;
            }
            links = self.walk(&link, Some(&target), &mut files);
        }
        // Files last: one inside a linked folder is already there.
        for link in file_links {
            let Some(target) = self.target_of(&link, &real_root) else { continue };
            let there = target.ancestors().skip(1).any(|d| self.linked_dirs.contains(d));
            if !there && target.is_file() && !hidden_or_build(target.file_name(), false) && self.linked_files.insert(target) {
                files.push(link);
            }
        }
        files
    }

    /// Where a link really leads, if it is to be followed. A dangling one leads nowhere.
    fn target_of(&self, link: &Path, real_root: &Path) -> Option<PathBuf> {
        let target = link.canonicalize().ok()?;
        let parent = link.parent()?.canonicalize().ok()?;
        // What lies inside an added folder is reached there.
        let added = self.real_roots.iter().any(|r| target.starts_with(r));
        (!added && may_follow(&target, &parent, real_root, &self.home)).then_some(target)
    }

    /// Walks one folder without following links, and returns the links found. `target` is set when `start` is
    /// itself a link.
    fn walk(&mut self, start: &Path, target: Option<&Path>, files: &mut Vec<PathBuf>) -> Vec<PathBuf> {
        let mut links = Vec::new();
        let mut walk = WalkDir::new(start).into_iter();
        let mut reached = true;
        while let Some(entry) = walk.next() {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            // A linked folder is a folder, though its own entry says link.
            let is_dir = entry.file_type().is_dir() || (entry.depth() == 0 && path.is_dir());
            if self.only.as_ref().is_some_and(|w| !w.leads_to(path)) {
                if entry.file_type().is_dir() {
                    walk.skip_current_dir();
                }
                continue;
            }
            // The added folder itself was asked for, whatever it is called.
            if entry.depth() > 0 || target.is_some() {
                let real = target.filter(|_| is_dir).map(|t| t.join(path.strip_prefix(start).unwrap_or(path)));
                let left_out = is_skipped(&entry)
                    || (is_dir && dir_is_skipped(&entry.file_name().to_string_lossy(), path))
                    || self.excluded.iter().any(|x| path.starts_with(x))
                    // Another added folder, or a place already reached through a link.
                    || real.as_ref().is_some_and(|r| self.real_roots.contains(r) || self.linked_dirs.contains(r));
                let project = !left_out && is_dir && !self.include_code && self.is_project(path);
                if project && !self.roots.iter().any(|r| Path::new(r) == path) {
                    if let Some(path) = path.to_str() {
                        self.skipped.insert(path.to_owned());
                    }
                }
                if left_out || project {
                    if is_dir {
                        walk.skip_current_dir();
                    }
                    reached &= entry.depth() > 0;
                    continue;
                }
            }
            if entry.depth() > 0 && entry.path_is_symlink() {
                // A link with the name of a build folder is left out like the folder.
                if !(hidden_or_build(Some(entry.file_name()), path.is_dir())) {
                    links.push(path.to_path_buf());
                }
            } else if entry.file_type().is_file() {
                files.push(path.to_path_buf());
            }
        }
        if let Some(target) = target.filter(|_| reached) {
            self.linked_dirs.insert(target.to_path_buf());
            self.followed.push((start.to_path_buf(), target.to_path_buf()));
        }
        links
    }
}

impl Index {
    /// Project folders left out at the last look, by path.
    pub fn skipped_project_paths(&self) -> Result<Vec<String>> {
        Ok(self.setting(SKIPPED_SETTING)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }

    /// Project folders the user asked to have indexed all the same.
    pub fn included_projects(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT path FROM included ORDER BY path")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Includes a skipped project folder, or takes that back. The next refresh reads or forgets its files.
    pub fn set_project_included(&mut self, path: &str, include: bool) -> Result<()> {
        if !include {
            self.db.execute("DELETE FROM included WHERE path = ?1", [path])?;
            return Ok(());
        }
        self.db.execute("INSERT OR IGNORE INTO included (path) VALUES (?1)", [path])?;
        let mut skipped = self.skipped_project_paths()?;
        skipped.retain(|p| !Path::new(p).starts_with(path));
        self.set_skipped_projects(&skipped)
    }

    pub(crate) fn set_skipped_projects(&self, paths: &[String]) -> Result<()> {
        // Saved only when it changed, so an open window does not reload for nothing.
        if self.skipped_project_paths()? != paths {
            self.set_setting(SKIPPED_SETTING, &serde_json::to_string(paths)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, PathBuf, Index) {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().canonicalize().unwrap().join("docs");
        fs::create_dir(&docs).unwrap();
        let index = Index::open(&tmp.path().join("db/index.db")).unwrap();
        index.add_root(&docs).unwrap();
        (tmp, docs, index)
    }

    fn refresh(index: &mut Index) -> crate::IndexReport {
        index.refresh(None, &mut |_, _, _, _| true).unwrap()
    }

    fn put(path: PathBuf, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// Paths below `docs` of the files that have the word.
    fn found(index: &Index, docs: &Path, word: &str) -> Vec<String> {
        let mut found: Vec<String> = index
            .search(word, 50)
            .unwrap()
            .iter()
            .map(|h| Path::new(&h.path).strip_prefix(docs).unwrap().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn keeps_notes_and_thesis_folders_and_leaves_out_software() {
        let (_tmp, docs, mut index) = setup();
        // A notes vault kept in git, with a plugin's package list.
        fs::create_dir_all(docs.join("Notes/.obsidian")).unwrap();
        fs::create_dir_all(docs.join("Notes/.git")).unwrap();
        put(docs.join("Notes/package.json"), "{}");
        put(docs.join("Notes/day.md"), "osprey diary");
        // Notes in git without the vault marker.
        fs::create_dir_all(docs.join("Papers/.git")).unwrap();
        put(docs.join("Papers/reading/list.md"), "osprey reading");
        // A thesis with a few scripts.
        put(docs.join("Thesis/requirements.txt"), "numpy");
        for n in 0..3 {
            put(docs.join(format!("Thesis/plot{n}.py")), "# osprey");
        }
        put(docs.join("Thesis/chapters/one.md"), "osprey chapter");
        put(docs.join("Thesis/draft.pdf"), "not a real pdf");
        put(docs.join("Thesis/form.docx"), "not a real document");
        // A real project, with a readme, a manual and icons.
        put(docs.join("app/package.json"), "{}");
        put(docs.join("app/README.md"), "osprey readme");
        put(docs.join("app/docs/guide.md"), "osprey guide");
        put(docs.join("app/assets/icon.png"), "x");
        for n in 0..4 {
            put(docs.join(format!("app/src/main/java/com/example/app/File{n}.java")), "// osprey");
        }
        fs::create_dir_all(docs.join("tool/.git")).unwrap();
        put(docs.join("tool/README.md"), "osprey tool");
        put(docs.join("tool/run.sh"), "# osprey");

        let kept = ["Notes/day.md", "Papers/reading/list.md", "Thesis/chapters/one.md"];
        let first = refresh(&mut index);
        assert_eq!(found(&index, &docs, "osprey"), kept);
        assert_eq!(first.skipped_projects, 2);
        let text = |p: &str| docs.join(p).to_string_lossy().into_owned();
        assert_eq!(index.skipped_project_paths().unwrap(), [text("app"), text("tool")]);

        // Judged the same when old entries are looked over, so nothing comes and goes.
        let again = refresh(&mut index);
        assert_eq!((again.added, again.removed), (0, 0));

        // Including one brings its documents, and code files still follow their own switch.
        index.set_project_included(&text("app"), true).unwrap();
        assert_eq!(index.skipped_project_paths().unwrap(), [text("tool")]);
        assert_eq!(index.included_projects().unwrap(), [text("app")]);
        refresh(&mut index);
        let again = refresh(&mut index);
        assert_eq!((again.added, again.removed), (0, 0));
        assert_eq!(found(&index, &docs, "osprey").len(), kept.len() + 2);
        index.set_setting("include_code", "true").unwrap();
        refresh(&mut index);
        assert!(found(&index, &docs, "osprey").contains(&"app/src/main/java/com/example/app/File0.java".to_owned()));
        assert!(index.skipped_project_paths().unwrap().is_empty());

        index.set_setting("include_code", "false").unwrap();
        index.set_project_included(&text("app"), false).unwrap();
        refresh(&mut index);
        assert_eq!(found(&index, &docs, "osprey"), kept);
        assert_eq!(index.skipped_project_paths().unwrap(), [text("app"), text("tool")]);
    }

    #[cfg(unix)]
    #[test]
    fn follows_links_once_and_forgets_them_when_removed() {
        use std::os::unix::fs::symlink;
        let (tmp, docs, mut index) = setup();
        let outside = docs.parent().unwrap().join("outside");
        put(outside.join("shared/a.txt"), "heron shared");
        put(outside.join("shared/deeper/b.txt"), "heron deeper");
        put(outside.join("single.txt"), "heron single");
        put(outside.join(".private/c.txt"), "heron private");
        put(docs.join("here/d.txt"), "heron here");

        symlink(outside.join("shared"), docs.join("linked")).unwrap();
        // The same place again, and a part of it.
        symlink(outside.join("shared"), docs.join("linked_again")).unwrap();
        symlink(outside.join("shared/deeper"), docs.join("part")).unwrap();
        symlink(outside.join("single.txt"), docs.join("one.txt")).unwrap();
        symlink(outside.join("single.txt"), docs.join("two.txt")).unwrap();
        // Already inside the added folder.
        symlink(docs.join("here"), docs.join("shortcut")).unwrap();
        symlink(docs.join("here/d.txt"), docs.join("d_again.txt")).unwrap();
        // Back up: loops, and places that hold the added folder.
        symlink(&docs, outside.join("shared/back")).unwrap();
        symlink(&outside, outside.join("shared/deeper/up")).unwrap();
        symlink(docs.parent().unwrap(), docs.join("everything")).unwrap();
        // Dangling, hidden or build-folder names, and a hidden target.
        symlink(outside.join("nothing"), docs.join("dangling")).unwrap();
        symlink(outside.join("shared"), docs.join(".secret")).unwrap();
        symlink(outside.join("shared"), docs.join("node_modules")).unwrap();
        symlink(outside.join(".private"), docs.join("open")).unwrap();

        refresh(&mut index);
        let all = ["here/d.txt", "linked/a.txt", "linked/deeper/b.txt", "one.txt"];
        assert_eq!(found(&index, &docs, "heron"), all);
        let again = refresh(&mut index);
        assert_eq!((again.added, again.removed, again.unchanged), (0, 0, 4));

        // Without the first link the next one serves, and nothing stays under the old name.
        fs::remove_file(docs.join("linked")).unwrap();
        fs::remove_file(docs.join("one.txt")).unwrap();
        refresh(&mut index);
        assert_eq!(found(&index, &docs, "heron"), ["here/d.txt", "linked_again/a.txt", "linked_again/deeper/b.txt", "two.txt"]);
        fs::remove_file(docs.join("linked_again")).unwrap();
        fs::remove_file(docs.join("part")).unwrap();
        fs::remove_file(docs.join("two.txt")).unwrap();
        refresh(&mut index);
        assert_eq!(found(&index, &docs, "heron"), ["here/d.txt"]);

        // A folder reached through a link that is added by itself is indexed there, not twice.
        symlink(outside.join("shared"), docs.join("linked")).unwrap();
        refresh(&mut index);
        index.add_root(&outside.join("shared")).unwrap();
        refresh(&mut index);
        assert_eq!(index.search("heron", 50).unwrap().len(), 3);
        drop(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_on_an_unplugged_drive_keeps_its_entries() {
        let (_tmp, docs, mut index) = setup();
        let drive = docs.parent().unwrap().join("drive");
        put(drive.join("music/a.txt"), "stork song");
        std::os::unix::fs::symlink(drive.join("music"), docs.join("music")).unwrap();
        refresh(&mut index);
        fs::rename(&drive, docs.parent().unwrap().join("away")).unwrap();
        assert_eq!(refresh(&mut index).removed, 0);
        assert_eq!(found(&index, &docs, "stork"), ["music/a.txt"]);
        fs::remove_file(docs.join("music")).unwrap();
        assert_eq!(refresh(&mut index).removed, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_project_or_environment_is_left_out_like_any_other() {
        use std::os::unix::fs::symlink;
        let (_tmp, docs, mut index) = setup();
        let outside = docs.parent().unwrap().join("outside");
        put(outside.join("code/package.json"), "{}");
        put(outside.join("code/README.md"), "egret readme");
        put(outside.join("env/pyvenv.cfg"), "home = /usr/bin");
        put(outside.join("env/notes.txt"), "egret environment");
        symlink(outside.join("code"), docs.join("work")).unwrap();
        symlink(outside.join("env"), docs.join("python")).unwrap();

        refresh(&mut index);
        assert!(found(&index, &docs, "egret").is_empty());
        let work = docs.join("work").to_string_lossy().into_owned();
        assert_eq!(index.skipped_project_paths().unwrap(), std::slice::from_ref(&work));

        index.set_project_included(&work, true).unwrap();
        refresh(&mut index);
        assert_eq!(found(&index, &docs, "egret"), ["work/README.md"]);
        assert_eq!(refresh(&mut index).removed, 0);
    }

    #[test]
    fn never_follows_a_link_to_home_the_top_or_above_itself() {
        let may = |target: &str| may_follow(Path::new(target), Path::new("/home/u/docs/sub"), Path::new("/home/u/docs"), Path::new("/home/u"));
        for target in ["/", "/home", "/home/u", "/home/u/docs", "/home/u/docs/sub"] {
            assert!(!may(target), "{target}");
        }
        assert!(may("/home/u/music"));
        assert!(may("/mnt/disk/photos"));
    }
}
