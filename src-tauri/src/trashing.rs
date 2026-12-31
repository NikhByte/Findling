//! Moving indexed files to the desktop's trash, and bringing them back.

use std::path::Path;

use findling_core::Index;

use crate::{fail, Reply};

const CHANGED: &str = "That file changed since the list was shown, so nothing was moved to the trash.";
const GONE: &str = "That file is no longer there, so nothing was moved to the trash.";

/// Moves an indexed file to the trash, but only if it is still the one the window showed.
pub fn trash_shown(index: &mut Index, id: i64, shown: &str) -> Reply<()> {
    let paths = index.paths(&[id]).map_err(fail)?;
    let Some(path) = paths.first().filter(|path| path.as_path() == Path::new(shown)) else {
        return Err(CHANGED.into());
    };
    if matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        // Dropped from the list at once, but only if its folder is clearly there: an empty or missing one
        // may be a drive that is away, and those entries are kept.
        if path.parent().and_then(|folder| folder.read_dir().ok()).is_some_and(|mut inside| inside.next().is_some()) {
            index.forget(id).map_err(fail)?;
        }
        return Err(GONE.into());
    }
    trash::delete(path).map_err(fail)?;
    index.forget(id).map_err(fail)
}

/// Puts the newest trashed file of each path back, and answers with those that could not be.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn restore(paths: Vec<String>) -> Reply<Vec<String>> {
    use trash::os_limited::{list, restore_all};
    // The trash notes the time only to the second. Where it keeps a note on disk, that note's own time is finer.
    let when = |item: &trash::TrashItem| (item.time_deleted, std::fs::metadata(&item.id).and_then(|m| m.modified()).ok());
    // The newest of each path, as the same file may have been trashed before.
    let mut newest = std::collections::HashMap::new();
    for item in list().map_err(fail)? {
        let path = item.original_path().to_string_lossy().into_owned();
        if newest.get(&path).is_none_or(|kept| when(kept) <= when(&item)) {
            newest.insert(path, item);
        }
    }
    // One at a time, so a file that cannot go back does not hold up the others.
    Ok(paths.into_iter().filter(|p| newest.remove(p).is_none_or(|item| restore_all([item]).is_err())).collect())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    const SANDBOX: &str = "FINDLING_TRASH_SANDBOX";

    fn refresh(index: &mut Index) {
        index.refresh(None, &mut |_, _, _, _| true).unwrap();
    }

    /// Runs in a second process whose home is a temporary folder, so the real trash is never touched.
    #[test]
    fn only_the_shown_file_is_trashed_and_undo_brings_that_one_back() {
        let Some(root) = std::env::var_os(SANDBOX) else {
            let tmp = std::env::temp_dir().join(format!("findling-trash-test-{}", std::process::id()));
            let (home, data) = (tmp.join("home"), tmp.join("home/.local/share"));
            fs::create_dir_all(&data).unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "trashing::tests::only_the_shown_file_is_trashed_and_undo_brings_that_one_back"])
                .env(SANDBOX, &tmp)
                .env("HOME", home)
                .env("XDG_DATA_HOME", data)
                .status()
                .unwrap();
            let _ = fs::remove_dir_all(&tmp);
            assert!(status.success());
            return;
        };
        let root = std::path::PathBuf::from(root).canonicalize().unwrap();
        for name in ["HOME", "XDG_DATA_HOME"] {
            assert!(Path::new(&std::env::var_os(name).unwrap()).canonicalize().unwrap().starts_with(&root));
        }
        let docs = root.join("home/docs");
        fs::create_dir(&docs).unwrap();
        let mut index = Index::open(&root.join("index.db")).unwrap();
        index.add_root(&docs).unwrap();
        let (shown, other) = (docs.join("shown.txt"), docs.join("other.txt"));
        let shown_text = shown.to_str().unwrap().to_owned();
        fs::write(&shown, "first").unwrap();
        refresh(&mut index);
        let id = index.search("", 5).unwrap()[0].id;

        // The number now stands for something else than what was on screen.
        assert_eq!(trash_shown(&mut index, id, other.to_str().unwrap()), Err(CHANGED.into()));
        assert_eq!(trash_shown(&mut index, id + 100, &shown_text), Err(CHANGED.into()));
        assert!(shown.exists() && index.count().unwrap() == 1);

        // The same name trashed twice in a row: undo brings back the later one.
        trash_shown(&mut index, id, &shown_text).unwrap();
        assert!(!shown.exists() && index.count().unwrap() == 0);
        fs::write(&shown, "second").unwrap();
        refresh(&mut index);
        let second = index.search("", 5).unwrap()[0].id;
        assert_eq!(trash_shown(&mut index, id, &shown_text), Err(CHANGED.into()), "the old number");
        std::thread::sleep(std::time::Duration::from_millis(20));
        trash_shown(&mut index, second, &shown_text).unwrap();
        assert_eq!(restore(vec![shown_text]).unwrap(), Vec::<String>::new());
        assert_eq!(fs::read_to_string(&shown).unwrap(), "second");

        // Deleted elsewhere before the program noticed: plain words, and the entry goes.
        fs::write(&other, "stays").unwrap();
        refresh(&mut index);
        let id = index.search("shown", 5).unwrap()[0].id;
        fs::remove_file(&shown).unwrap();
        let shown_text = shown.to_str().unwrap();
        assert_eq!(trash_shown(&mut index, id, shown_text), Err(GONE.into()));
        assert_eq!(index.count().unwrap(), 1);

        // An empty folder may be a drive that is away, so there the entry is kept.
        let id = index.search("other", 5).unwrap()[0].id;
        fs::remove_file(&other).unwrap();
        assert_eq!(trash_shown(&mut index, id, other.to_str().unwrap()), Err(GONE.into()));
        assert_eq!(index.count().unwrap(), 1);
    }
}
