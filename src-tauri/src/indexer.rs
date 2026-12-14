//! Keeps the index current on a low-priority background thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use findling_core::{default_db_path, ocr, Index};
use serde::Serialize;

const RESCAN: Duration = Duration::from_secs(20);

#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub indexing: bool,
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub problem: Option<String>,
    pub paused: bool,
}

fn is_paused() -> bool {
    default_db_path()
        .and_then(|db| Index::open(&db)?.setting("paused"))
        .is_ok_and(|v| v.as_deref() == Some("true"))
}

#[derive(Clone)]
pub struct Indexer {
    status: Arc<Mutex<Status>>,
    restart: Arc<AtomicBool>,
    wake: Sender<()>,
}

impl Indexer {
    /// `bundled` is where an installed package keeps the recognition models.
    pub fn start(bundled: Option<PathBuf>) -> Self {
        let (wake, woken) = mpsc::channel();
        let indexer = Self {
            status: Arc::default(),
            restart: Arc::default(),
            wake,
        };
        let worker = indexer.clone();
        std::thread::spawn(move || {
            // Recognition threads inherit this, so the desktop stays responsive.
            unsafe { libc::nice(10) };
            let engine = ocr::models_dir().and_then(|dir| {
                // Models put in the user's data folder win over the packaged ones.
                match bundled {
                    Some(packaged) if !dir.join("det.onnx").is_file() => ocr::Ocr::load(&packaged),
                    _ => ocr::Ocr::load(&dir),
                }
            });
            let missing = engine.as_ref().err().map(|e| format!("Images are skipped: {e}"));
            let engine = engine.ok();
            if let Ok(index) = default_db_path().and_then(|db| Index::open(&db)) {
                let _ = index.retry_failed();
            }
            loop {
                worker.restart.store(false, Ordering::SeqCst);
                if is_paused() {
                    {
                        let mut status = worker.status.lock().unwrap();
                        status.indexing = false;
                        status.paused = true;
                    }
                    if matches!(woken.recv_timeout(RESCAN), Err(RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    continue;
                }
                worker.status.lock().unwrap().paused = false;
                let result = default_db_path().and_then(|db| {
                    Index::open(&db)?.refresh(engine.as_ref(), &mut |done, total, path| {
                        let mut status = worker.status.lock().unwrap();
                        status.indexing = true;
                        status.done = done;
                        status.total = total;
                        status.current = path.rsplit('/').next().unwrap_or(path).to_owned();
                        !worker.restart.load(Ordering::SeqCst)
                    })
                });
                {
                    let mut status = worker.status.lock().unwrap();
                    status.problem = result.err().map(|e| e.to_string()).or_else(|| missing.clone());
                    status.indexing = worker.restart.load(Ordering::SeqCst);
                }
                if matches!(woken.recv_timeout(RESCAN), Err(RecvTimeoutError::Disconnected)) {
                    break;
                }
            }
        });
        indexer
    }

    /// Call after the list of folders changes.
    pub fn rescan(&self) {
        self.restart.store(true, Ordering::SeqCst);
        self.status.lock().unwrap().indexing = true;
        let _ = self.wake.send(());
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
}
