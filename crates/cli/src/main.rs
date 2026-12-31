use std::path::Path;

use anyhow::{bail, Result};
use findling_core::{default_db_path, ocr, Index};

const USAGE: &str = "usage: findling add <folder or file>...\n       findling search <words>...";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let db = default_db_path()?;
    match args.split_first() {
        Some((cmd, paths)) if cmd == "add" && !paths.is_empty() => {
            let mut index = Index::open(&db)?;
            for path in paths {
                index.add_root(Path::new(path))?;
            }
            let engine = ocr::Ocr::load(&ocr::models_dir()?).map(std::sync::Arc::new);
            if let Err(e) = &engine {
                eprintln!("words in pictures and scans are not read: {e}");
            }
            let r = index.refresh(engine.ok().as_ref(), &mut |_, _, _, _| true)?;
            println!(
                "{} added, {} updated, {} unchanged, {} removed, {} unreadable, {} skipped as too slow",
                r.added, r.updated, r.unchanged, r.removed, r.failed, r.slow
            );
        }
        Some((cmd, words)) if cmd == "search" && !words.is_empty() => {
            for hit in Index::open(&db)?.search(&words.join(" "), 20)? {
                println!("{}\n  {}", hit.path, hit.snippet);
            }
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
