//! Files that seem to have vanished: whether they are really gone, or only their drive or share is.
//!
//! Two signs keep them. A drive or share that was mounted at or inside an added folder, or behind a link in one, and
//! no longer is keeps its files for as long as its folder shows nothing. Any other folder that held many files and suddenly shows nothing
//! keeps them for an hour, long enough for a share that dropped out to come back and short enough that a folder the
//! user really emptied does not leave dead results around.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::params;

use crate::Index;

/// With fewer files than this, an emptied folder is taken at its word.
const MANY: i64 = 20;
const GRACE_SECS: i64 = 60 * 60;
/// The settings that remember the mounted folders that hold files, and since when a folder has shown nothing.
const MOUNTS: &str = "mount_points";
const EMPTY_SINCE: &str = "empty_since";

#[derive(PartialEq)]
enum Shows {
    Something,
    Nothing,
    Unreadable,
}

/// What a folder shows now. Hidden entries do not count, and a missing folder shows nothing.
fn look(dir: &Path) -> Shows {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Shows::Nothing,
        Err(_) => return Shows::Unreadable,
    };
    for entry in entries {
        match entry {
            Ok(e) if e.file_name().to_string_lossy().starts_with('.') => {}
            Ok(_) => return Shows::Something,
            Err(_) => return Shows::Unreadable,
        }
    }
    Shows::Nothing
}

/// Where something is mounted now. Automount traps stay listed when what they mounted is gone, so they do not count.
fn mounted() -> HashSet<PathBuf> {
    mount_points(&std::fs::read_to_string("/proc/self/mounts").unwrap_or_default())
}

fn mount_points(table: &str) -> HashSet<PathBuf> {
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ').skip(1);
            let (path, kind) = (fields.next()?, fields.next()?);
            let path = path.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\");
            (kind != "autofs").then(|| PathBuf::from(path))
        })
        .collect()
}

/// A mounted folder as reached from an added folder, and whether a link leads there.
type Mount = (PathBuf, bool);

/// Which of the mounted folders lie inside an added folder, or inside a linked folder in one.
fn reached(mounted: &HashSet<PathBuf>, roots: &[String], links: &[(PathBuf, PathBuf)]) -> HashSet<Mount> {
    let mut found = HashSet::new();
    for mount in mounted {
        if roots.iter().any(|r| mount.starts_with(r)) {
            found.insert((mount.clone(), false));
        }
        for (link, target) in links {
            if let Ok(rest) = mount.strip_prefix(target) {
                // Joining an empty rest would leave a slash at the end.
                found.insert((link.components().chain(rest.components()).collect(), true));
            }
        }
    }
    found
}

/// One look's view of what is away, shared by all the files that are missing in it.
pub(crate) struct Away {
    gone_mounts: Vec<Mount>,
    empty_since: BTreeMap<String, i64>,
    /// Folders already judged.
    judged: HashMap<PathBuf, bool>,
    now: i64,
}

impl Away {
    /// `links` are the linked folders walked in this look: the path as reached, and where it really leads.
    pub(crate) fn new(index: &Index, roots: &[String], links: &[(PathBuf, PathBuf)]) -> Result<Self> {
        let saved: Vec<Mount> = index.setting(MOUNTS)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let now_mounted = reached(&mounted(), roots, links);
        let mut remembered: Vec<Mount> = saved.iter().chain(&now_mounted).cloned().collect();
        remembered.sort();
        remembered.dedup();
        let mut kept = Vec::new();
        for mount in remembered {
            let inside = roots.iter().any(|r| mount.0.starts_with(r));
            if inside && (now_mounted.contains(&mount) || index.count_below(&mount.0)? > 0) {
                kept.push(mount);
            }
        }
        if kept != saved {
            index.set_setting(MOUNTS, &serde_json::to_string(&kept)?)?;
        }
        kept.retain(|m| !now_mounted.contains(m));
        let empty_since = index.setting(EMPTY_SINCE)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Ok(Self { gone_mounts: kept, empty_since, judged: HashMap::new(), now })
    }

    /// Whether the entry of a file that is not there is to be kept all the same.
    pub(crate) fn keeps(&mut self, index: &Index, file: &Path) -> Result<bool> {
        // A link that was taken away is not a drive that dropped out; one that leads nowhere is seen to elsewhere.
        let away = |(m, link): &Mount| file.starts_with(m) && (!link || m.is_dir()) && look(m) != Shows::Something;
        if self.gone_mounts.iter().any(away) {
            return Ok(true);
        }
        // The nearest folder that is still there.
        let Some(dir) = file.ancestors().skip(1).find(|d| d.is_dir()) else { return Ok(false) };
        if let Some(keep) = self.judged.get(dir) {
            return Ok(*keep);
        }
        let keep = match look(dir) {
            Shows::Unreadable => true,
            Shows::Something => false,
            Shows::Nothing if index.count_below(dir)? < MANY => false,
            Shows::Nothing => {
                let since = *self.empty_since.entry(dir.to_string_lossy().into_owned()).or_insert(self.now);
                self.now - since < GRACE_SECS
            }
        };
        self.judged.insert(dir.to_path_buf(), keep);
        Ok(keep)
    }

    /// Remembers which folders show nothing. One that has files again, or none left in the index, starts afresh.
    pub(crate) fn save(mut self, index: &Index) -> Result<()> {
        let mut over = Vec::new();
        for dir in self.empty_since.keys() {
            if look(Path::new(dir)) != Shows::Nothing || index.count_below(Path::new(dir))? == 0 {
                over.push(dir.clone());
            }
        }
        for dir in over {
            self.empty_since.remove(&dir);
        }
        let text = serde_json::to_string(&self.empty_since)?;
        if index.setting(EMPTY_SINCE)?.as_deref().unwrap_or("{}") != text {
            index.set_setting(EMPTY_SINCE, &text)?;
        }
        Ok(())
    }
}

/// For a limited look, which keeps no notes of its own: whether a missing file may be missing only because its drive
/// or share is, so that a full look has to judge it. Changes nothing.
pub(crate) fn unsure(index: &Index, roots: &[String], file: &Path) -> Result<bool> {
    let mounts: Vec<Mount> = index.setting(MOUNTS)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    if mounts.iter().any(|(m, _)| file.starts_with(m) && look(m) != Shows::Something) {
        return Ok(true);
    }
    let Some(dir) = file.ancestors().skip(1).find(|d| d.is_dir()) else { return Ok(true) };
    Ok(match look(dir) {
        Shows::Something => false,
        Shows::Unreadable => true,
        // An added folder that is gone or empty, or an emptied one that held many files.
        Shows::Nothing => {
            let inside = roots.iter().any(|r| dir.starts_with(r) && dir != Path::new(r));
            !inside || index.count_below(dir)? >= MANY
        }
    })
}

impl Index {
    /// How many indexed files lie inside a folder.
    fn count_below(&self, dir: &Path) -> Result<i64> {
        let dir = dir.to_string_lossy();
        let dir = dir.trim_end_matches(MAIN_SEPARATOR);
        let after = (MAIN_SEPARATOR as u8 + 1) as char;
        Ok(self
            .db
            .prepare_cached("SELECT count(*) FROM files WHERE path >= ?1 AND path < ?2")?
            .query_row(params![format!("{dir}{MAIN_SEPARATOR}"), format!("{dir}{after}")], |r| r.get(0))?)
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

    fn fill(dir: &Path, files: i64) {
        fs::create_dir_all(dir).unwrap();
        for n in 0..files {
            fs::write(dir.join(format!("{n}.txt")), "ibis").unwrap();
        }
    }

    fn empty(dir: &Path) {
        fs::remove_dir_all(dir).unwrap();
        fs::create_dir(dir).unwrap();
    }

    fn removed(index: &mut Index) -> usize {
        index.refresh(None, &mut |_, _, _, _| true).unwrap().removed
    }

    fn an_hour_passes(index: &Index) {
        let mut since: BTreeMap<String, i64> = serde_json::from_str(&index.setting(EMPTY_SINCE).unwrap().unwrap()).unwrap();
        since.values_mut().for_each(|t| *t -= GRACE_SECS);
        index.set_setting(EMPTY_SINCE, &serde_json::to_string(&since).unwrap()).unwrap();
    }

    /// As if the folder had been a mounted drive at an earlier look.
    fn was_mounted(index: &Index, dir: &Path) {
        index.set_setting(MOUNTS, &serde_json::to_string(&[(dir, dir.is_symlink())]).unwrap()).unwrap();
    }

    #[test]
    fn a_folder_that_suddenly_shows_nothing_keeps_its_files_for_a_while() {
        for sub in ["", "share"] {
            let (_tmp, docs, mut index) = setup();
            fs::write(docs.join("beside.txt"), "ibis").unwrap();
            if sub.is_empty() {
                fs::remove_file(docs.join("beside.txt")).unwrap();
            }
            let dir = docs.join(sub);
            fill(&dir, MANY);
            removed(&mut index);
            let all = index.count().unwrap();
            empty(&dir);
            assert_eq!(removed(&mut index), 0, "{sub:?}");
            assert_eq!(removed(&mut index), 0);
            an_hour_passes(&index);
            assert_eq!(removed(&mut index), MANY as usize);
            assert_eq!(index.count().unwrap(), all - MANY as usize);
        }
    }

    #[test]
    fn files_that_come_back_start_the_hour_afresh() {
        let (_tmp, docs, mut index) = setup();
        fill(&docs, MANY);
        removed(&mut index);
        empty(&docs);
        removed(&mut index);
        an_hour_passes(&index);
        fill(&docs, MANY);
        assert_eq!(removed(&mut index), 0);
        empty(&docs);
        assert_eq!(removed(&mut index), 0);
    }

    #[test]
    fn one_deleted_file_or_a_small_emptied_folder_goes_at_once() {
        let (_tmp, docs, mut index) = setup();
        fill(&docs.join("many"), MANY + 1);
        fill(&docs.join("few"), 3);
        removed(&mut index);
        fs::remove_file(docs.join("many/0.txt")).unwrap();
        assert_eq!(removed(&mut index), 1);
        empty(&docs.join("few"));
        assert_eq!(removed(&mut index), 3);
        // A folder deleted altogether, beside other things, is not a drive that dropped out.
        fs::remove_dir_all(docs.join("many")).unwrap();
        assert_eq!(removed(&mut index), MANY as usize);
    }

    #[test]
    fn a_drive_that_is_no_longer_mounted_keeps_its_files() {
        for sub in ["", "usb"] {
            let (_tmp, docs, mut index) = setup();
            fs::write(docs.join("beside.txt"), "ibis").unwrap();
            if sub.is_empty() {
                fs::remove_file(docs.join("beside.txt")).unwrap();
            }
            let dir = docs.join(sub);
            fill(&dir, 2);
            removed(&mut index);
            was_mounted(&index, &dir);
            empty(&dir);
            assert_eq!(removed(&mut index), 0, "{sub:?}");
            // Also when the empty folder it was mounted on is taken away too.
            fs::remove_dir(&dir).unwrap();
            assert_eq!(removed(&mut index), 0);
            // A folder in ordinary use again is cleaned up as usual.
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("new.txt"), "ibis").unwrap();
            assert_eq!(removed(&mut index), 2);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_drive_that_is_no_longer_mounted_keeps_its_files() {
        let (tmp, docs, mut index) = setup();
        let target = tmp.path().canonicalize().unwrap().join("drive");
        fill(&target, 2);
        let link = docs.join("nas");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        removed(&mut index);
        assert_eq!(index.count().unwrap(), 2);
        was_mounted(&index, &link);
        empty(&target);
        assert_eq!(removed(&mut index), 0);
        // Taking the link away takes its files with it.
        fs::remove_file(&link).unwrap();
        assert_eq!(removed(&mut index), 2);
    }

    fn limited(index: &mut Index, path: &Path) -> crate::IndexReport {
        index.refresh_paths(&[path.to_path_buf()], None, &mut |_, _, _, _| true).unwrap()
    }

    #[test]
    fn a_limited_look_forgets_nothing_when_a_folder_shows_nothing() {
        for sub in ["", "share"] {
            let (_tmp, docs, mut index) = setup();
            fs::write(docs.join("beside.txt"), "ibis").unwrap();
            if sub.is_empty() {
                fs::remove_file(docs.join("beside.txt")).unwrap();
            }
            // Without the slash that joining nothing leaves.
            let dir: PathBuf = docs.join(sub).components().collect();
            fill(&dir, MANY);
            removed(&mut index);
            empty(&dir);
            for path in [dir.clone(), dir.join("0.txt"), docs.clone()] {
                let report = limited(&mut index, &path);
                assert_eq!(report.removed, 0, "{sub:?}");
                assert!(report.look_again);
            }
        }
        // The added folder itself is gone, or only few files were in it.
        let (_tmp, docs, mut index) = setup();
        fill(&docs, 2);
        removed(&mut index);
        empty(&docs);
        assert_eq!(limited(&mut index, &docs.join("0.txt")).removed, 0);
        fs::remove_dir(&docs).unwrap();
        assert_eq!(limited(&mut index, &docs).removed, 0);
        assert_eq!(index.count().unwrap(), 2);
    }

    #[test]
    fn limited_looks_leave_the_notes_of_full_ones_alone() {
        let (_tmp, docs, mut index) = setup();
        fs::write(docs.join("beside.txt"), "ibis").unwrap();
        fill(&docs.join("share"), MANY);
        fill(&docs.join("usb"), 2);
        removed(&mut index);
        was_mounted(&index, &docs.join("usb"));
        empty(&docs.join("share"));
        fs::remove_dir_all(docs.join("usb")).unwrap();
        assert_eq!(removed(&mut index), 0);
        let notes = |index: &Index| (index.setting(MOUNTS).unwrap(), index.setting(EMPTY_SINCE).unwrap());
        let before = notes(&index);
        // Also one that sees neither folder.
        for path in ["beside.txt", "share", "usb", "usb/0.txt"] {
            assert_eq!(limited(&mut index, &docs.join(path)).removed, 0, "{path}");
        }
        assert_eq!(notes(&index), before);
        an_hour_passes(&index);
        assert_eq!(removed(&mut index), MANY as usize);
    }

    #[cfg(unix)]
    #[test]
    fn a_limited_look_keeps_what_is_behind_an_emptied_link() {
        let (tmp, docs, mut index) = setup();
        let target = tmp.path().canonicalize().unwrap().join("drive");
        fill(&target, 2);
        fs::create_dir(docs.join("folder")).unwrap();
        fs::write(docs.join("folder/beside.txt"), "ibis").unwrap();
        std::os::unix::fs::symlink(&target, docs.join("folder/nas")).unwrap();
        removed(&mut index);
        empty(&target);
        assert_eq!(limited(&mut index, &docs.join("folder")).removed, 0);
        assert_eq!(limited(&mut index, &docs.join("folder/nas/0.txt")).removed, 0);
    }

    #[test]
    fn a_mount_is_known_by_the_path_it_is_reached_by() {
        let mounted = HashSet::from(["/mnt/nas", "/home/me/docs/usb", "/proc"].map(PathBuf::from));
        let links = [(PathBuf::from("/home/me/docs/nas"), PathBuf::from("/mnt/nas"))];
        let found = reached(&mounted, &["/home/me/docs".to_owned()], &links);
        assert_eq!(found, HashSet::from([("/home/me/docs/usb".into(), false), ("/home/me/docs/nas".into(), true)]));
    }

    #[test]
    fn reads_the_table_of_mounts() {
        let table = "sshfs#me@host: /home/me/My\\040Share fuse.sshfs rw 0 0\nsystemd-1 /home/me/nas autofs rw 0 0\n";
        assert_eq!(mount_points(table), HashSet::from([PathBuf::from("/home/me/My Share")]));
    }
}
