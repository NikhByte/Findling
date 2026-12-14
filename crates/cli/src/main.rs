use std::path::Path;

use anyhow::{bail, Result};
use findling_core::{default_db_path, Index};

const USAGE: &str = "usage: findling index <folder>...\n       findling search <words>...";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let db = default_db_path()?;
    match args.split_first() {
        Some((cmd, folders)) if cmd == "index" && !folders.is_empty() => {
            let mut index = Index::open(&db)?;
            for folder in folders {
                let r = index.index_folder(Path::new(folder))?;
                println!(
                    "{folder}: {} added, {} updated, {} unchanged, {} removed, {} unreadable",
                    r.added, r.updated, r.unchanged, r.removed, r.failed
                );
            }
        }
        Some((cmd, words)) if cmd == "search" && !words.is_empty() => {
            for hit in Index::open(&db)?.search(&words.join(" "), 20)? {
                println!("{}", hit.path);
                for line in hit.lines {
                    println!("  {}: {}", line.number, line.text.trim_start());
                }
            }
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
