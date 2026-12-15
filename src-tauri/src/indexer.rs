//! Keeps the index current on a low-priority background thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use findling_core::{default_db_path, ocr, Index};
use serde::Serialize;

/// With a folder watcher running, a look every few minutes is only a safety net.
const RESCAN: Duration = Duration::from_secs(20);
const RESCAN_WATCHED: Duration = Duration::from_secs(180);

#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub indexing: bool,
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub problem: Option<String>,
    pub paused: bool,
    /// Seconds left at the recent pace, once there is a pace to go by.
    pub eta: Option<u64>,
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
        let wake_again = indexer.wake.clone();
        std::thread::spawn(move || {
            let mut watcher: Option<RecommendedWatcher> = None;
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
                    let mut index = Index::open(&db)?;
                    // Gentle leaves half the time free, Fast uses all of it.
                    let rest = match index.setting("speed")?.as_deref() {
                        Some("gentle") => 1.0,
                        Some("fast") => 0.0,
                        _ => 0.25,
                    };
                    let mut last = Instant::now();
                    let mut recent: VecDeque<f64> = VecDeque::new();
                    let report = index.refresh(engine.as_ref(), &mut |done, total, path| {
                        let took = last.elapsed();
                        if done > 0 {
                            recent.push_back(took.as_secs_f64());
                            if recent.len() > 25 {
                                recent.pop_front();
                            }
                            if rest > 0.0 {
                                std::thread::sleep(took.mul_f64(rest).min(Duration::from_secs(3)));
                            }
                        }
                        last = Instant::now();
                        let mut status = worker.status.lock().unwrap();
                        status.indexing = true;
                        status.done = done;
                        status.total = total;
                        status.current = path.rsplit('/').next().unwrap_or(path).to_owned();
                        status.eta = (recent.len() >= 5).then(|| {
                            let each = recent.iter().sum::<f64>() / recent.len() as f64 * (1.0 + rest);
                            (each * total.saturating_sub(done) as f64) as u64
                        });
                        !worker.restart.load(Ordering::SeqCst)
                    })?;
                    index.set_setting("skipped", &format!("{},{}", report.skipped_code, report.skipped_projects))?;
                    // Hashes for files read before they existed, a few at a time.
                    while index.backfill_hashes(200)? > 0 && !worker.restart.load(Ordering::SeqCst) {}
                    Ok(())
                });
                {
                    let mut status = worker.status.lock().unwrap();
                    status.problem = result.err().map(|e| e.to_string()).or_else(|| missing.clone());
                    status.indexing = worker.restart.load(Ordering::SeqCst);
                    status.eta = None;
                }
                // Watch the folders so a new file is read within moments, not at the next look.
                let watching = watcher_for(&wake_again, &mut watcher);
                let wait = if watching { RESCAN_WATCHED } else { RESCAN };
                if matches!(woken.recv_timeout(wait), Err(RecvTimeoutError::Disconnected)) {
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

/// Watches every added folder. Changes ask for a new look, at most once a second.
/// Returns false when watching is not possible, so the regular look stays frequent.
fn watcher_for(wake: &Sender<()>, current: &mut Option<RecommendedWatcher>) -> bool {
    let Ok(roots) = default_db_path().and_then(|db| Index::open(&db)?.roots()) else {
        return current.is_some();
    };
    let last = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(5)));
    let (wake, seen) = (wake.clone(), last);
    let handler = move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        let mut last = seen.lock().unwrap();
        if last.elapsed() > Duration::from_secs(1) {
            *last = Instant::now();
            let _ = wake.send(());
        }
    };
    let Ok(mut fresh) = notify::recommended_watcher(handler) else { return false };
    let mut any = false;
    for root in roots {
        any |= fresh.watch(std::path::Path::new(&root), RecursiveMode::Recursive).is_ok();
    }
    *current = Some(fresh);
    any
}
