//! Keeps the index current on a low-priority background thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use findling_core::clip::Clip;
use findling_core::meaning::Meaning;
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
    /// Reading is held back because the laptop is running on its battery.
    pub on_battery: bool,
    /// Reading is held back because the processor is too hot or too busy.
    pub hot: bool,
    /// The processor's temperature in °C and its use in percent over the last half minute, where they can be told.
    pub temp: Option<f64>,
    pub load: Option<f64>,
    /// Reading pauses above these.
    pub max_temp: f64,
    pub max_load: f64,
    /// The pause switch is on, whatever the battery is doing.
    pub user_paused: bool,
    /// What is happening now: "looking" (walking the folders), "reading", "pictures" (learning what pictures show),
    /// "tidying" (keeping the index small), "paused" or "idle".
    pub state: String,
    /// Seconds spent on the current file, or on the current step when it is not a file.
    pub secs: u64,
    /// Paused, but still finishing the file that was already being read.
    pub finishing: bool,
    /// A file that takes longer than this many seconds is skipped.
    pub limit_secs: u64,
    /// Files skipped, now and in earlier runs, because reading them took too long.
    pub slow_skipped: usize,
    /// The index is being made smaller, so reading is on hold until that is done.
    pub shrinking: bool,
    /// Memory the program holds, in megabytes.
    pub memory_mb: u64,
    /// How often reading was restarted fresh because memory grew past the limit.
    pub memory_resets: usize,
    /// Seconds left at the recent pace, once there is a pace to go by.
    pub eta: Option<u64>,
    /// The meaning model is installed and loaded.
    pub meaning_ready: bool,
    /// Words that have a meaning vector, and words still waiting for one.
    pub meaning_done: usize,
    pub meaning_waiting: usize,
    /// The picture model is installed, and how many pictures still wait for a vector.
    pub pictures_ready: bool,
    pub pictures_waiting: usize,
}

/// Search by meaning ("kettle" finds "teapot") is switched off in this version. The code stays so it can come
/// back once its results are good enough.
pub const MEANING_ENABLED: bool = false;

/// Reading is restarted with a fresh text recognition engine when the program holds more memory than this, in
/// megabytes. The engine keeps buffers sized for the biggest pictures it has seen, and they only go away with it.
/// `FINDLING_MEMORY_MB` changes it for trials.
const MEMORY_LIMIT_MB: u64 = 1200;

fn memory_limit() -> u64 {
    std::env::var("FINDLING_MEMORY_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(MEMORY_LIMIT_MB)
}

/// Set while the index is being made smaller: nothing else may write to it.
static MAINTENANCE: AtomicBool = AtomicBool::new(false);

/// Set while the processor is too hot or too busy for reading.
static HOT: AtomicBool = AtomicBool::new(false);

/// Reading pauses above either of these, and carries on once both are well below again, so it does not flicker.
const HOT_C: f64 = 90.0;
const COOL_C: f64 = 80.0;
const BUSY: f64 = 85.0;
const CALM: f64 = 70.0;

fn too_hot(was: bool, temp: Option<f64>, load: Option<f64>) -> bool {
    let (max_temp, max_load) = if was { (COOL_C, CALM) } else { (HOT_C, BUSY) };
    temp.is_some_and(|t| t > max_temp) || load.is_some_and(|l| l > max_load)
}

/// Paused by the user, by heat or load, by the wish to keep reading to when the charger is in, or for work on the index itself.
fn is_paused() -> bool {
    if MAINTENANCE.load(Ordering::SeqCst) || HOT.load(Ordering::SeqCst) {
        return true;
    }
    let on = |db: &std::path::Path, key: &str| findling_core::read_setting(db, key).map(|v| v.as_deref() == Some("true"));
    default_db_path()
        .and_then(|db| Ok(on(&db, "paused")? || (on(&db, "pause_on_battery")? && crate::platform::on_battery())))
        .unwrap_or(false)
}

#[derive(Clone)]
pub struct Indexer {
    status: Arc<Mutex<Status>>,
    restart: Arc<AtomicBool>,
    /// Set while reading should stop: paused, or on battery with that setting on. Checked between files.
    hold: Arc<AtomicBool>,
    /// When the current file or step began; empty when no pass is running.
    phase: Arc<Mutex<Option<Instant>>>,
    wake: Sender<()>,
    meaning: Arc<OnceLock<Arc<Meaning>>>,
    clip: Arc<OnceLock<Arc<Clip>>>,
}

impl Indexer {
    /// `bundled` is where an installed package keeps the recognition models.
    pub fn start(bundled: Option<PathBuf>) -> Self {
        let bundled_meaning = bundled.as_ref().map(|d| d.join("meaning"));
        let bundled_pictures = bundled.as_ref().map(|d| d.join("pictures"));
        let (wake, woken) = mpsc::channel();
        let indexer = Self {
            status: Arc::default(),
            restart: Arc::default(),
            hold: Arc::default(),
            phase: Arc::default(),
            wake,
            meaning: Arc::default(),
            clip: Arc::default(),
        };
        let worker = indexer.clone();
        let wake_again = indexer.wake.clone();
        // Looks at the pause switch and the power cable every few seconds, so unplugging stops a scan that
        // is already running, and plugging in starts reading again without waiting for the next look.
        {
            let (watch, wake) = (indexer.clone(), indexer.wake.clone());
            std::thread::spawn(move || {
            // Processor time at each of the last looks: the load is averaged over about half a minute.
            let mut times: VecDeque<(u64, u64)> = VecDeque::new();
            loop {
                std::thread::sleep(Duration::from_secs(5));
                times.extend(crate::platform::cpu_times());
                if times.len() > 7 {
                    times.pop_front();
                }
                let load = match (times.front(), times.back()) {
                    (Some(a), Some(b)) if times.len() == 7 => Some((b.0 - a.0) as f64 * 100.0 / (b.1 - a.1).max(1) as f64),
                    _ => None,
                };
                let temp = crate::platform::cpu_temp();
                let hot = too_hot(HOT.load(Ordering::SeqCst), temp, load);
                HOT.store(hot, Ordering::SeqCst);
                let battery = default_db_path()
                    .and_then(|db| findling_core::read_setting(&db, "pause_on_battery"))
                    .map(|v| v.as_deref() == Some("true"))
                    .unwrap_or(false)
                    && crate::platform::on_battery();
                let now = is_paused();
                let user = default_db_path()
                    .and_then(|db| findling_core::read_setting(&db, "paused"))
                    .map(|v| v.as_deref() == Some("true"))
                    .unwrap_or(false);
                {
                    let mut status = watch.status.lock().unwrap();
                    status.on_battery = battery;
                    status.hot = hot;
                    (status.temp, status.load) = (temp, load);
                    (status.max_temp, status.max_load) = (HOT_C, BUSY);
                    status.user_paused = user;
                }
                if watch.hold.swap(now, Ordering::SeqCst) != now {
                    watch.status.lock().unwrap().paused = now;
                    if !now {
                        let _ = wake.send(());
                    }
                }
            }
            });
        }
        std::thread::spawn(move || {
            let mut watcher: Option<RecommendedWatcher> = None;
            // Recognition threads inherit this, so the desktop stays responsive.
            crate::platform::lower_priority();
            let load_engine = move || {
                ocr::models_dir().and_then(|dir| {
                    // Models put in the user's data folder win over the packaged ones.
                    match &bundled {
                        Some(packaged) if !dir.join("det.onnx").is_file() => ocr::Ocr::load(packaged),
                        _ => ocr::Ocr::load(&dir),
                    }
                })
            };
            let engine = load_engine();
            let missing = engine.as_ref().err().map(|e| format!("Images are skipped: {e}"));
            let mut engine = engine.ok().map(Arc::new);
            // Raised when a fresh engine alone already needs more than the limit, so it is not restarted for nothing.
            let mut limit = memory_limit();
            let memory_full = Arc::new(AtomicBool::new(false));
            // The meaning model is optional. Without it, search works by spelling alone.
            let meaning_dirs = [ocr::models_dir().ok().map(|d| d.join("meaning")), bundled_meaning];
            if let (true, Some(model)) = (MEANING_ENABLED, meaning_dirs.into_iter().flatten().find_map(|d| Meaning::load(&d).ok())) {
                let _ = worker.meaning.set(Arc::new(model));
                worker.status.lock().unwrap().meaning_ready = true;
            }
            let picture_dirs = [ocr::models_dir().ok().map(|d| d.join("pictures")), bundled_pictures];
            if let Some(model) = picture_dirs.into_iter().flatten().find_map(|d| Clip::load(&d).ok()) {
                let _ = worker.clip.set(Arc::new(model));
                worker.status.lock().unwrap().pictures_ready = true;
            }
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
                        status.state = "paused".into();
                    }
                    *worker.phase.lock().unwrap() = None;
                    if matches!(woken.recv_timeout(RESCAN), Err(RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    continue;
                }
                {
                    let mut status = worker.status.lock().unwrap();
                    status.paused = false;
                    status.state = "looking".into();
                }
                *worker.phase.lock().unwrap() = Some(Instant::now());
                let result = default_db_path().and_then(|db| {
                    let mut index = Index::open(&db)?;
                    let slow_before = index.slow_count()?;
                    {
                        let mut status = worker.status.lock().unwrap();
                        status.limit_secs = index.read_limit().as_secs();
                        status.slow_skipped = slow_before;
                    }
                    // Gentle leaves half the time free, Fast uses all of it.
                    let rest = match index.setting("speed")?.as_deref() {
                        Some("gentle") => 1.0,
                        Some("fast") => 0.0,
                        _ => 0.25,
                    };
                    let mut last = Instant::now();
                    let mut recent: VecDeque<f64> = VecDeque::new();
                    let report = index.refresh(engine.as_ref(), &mut |done, total, path, slow| {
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
                        // A short breather even in Fast, so a click in the window (Resume, Scan now, a setting)
                        // can take its turn to save instead of waiting behind a long run of files.
                        std::thread::sleep(Duration::from_millis(15));
                        last = Instant::now();
                        *worker.phase.lock().unwrap() = Some(last);
                        let mut status = worker.status.lock().unwrap();
                        // Too much memory held: stop here, start the engine afresh, and carry on.
                        if crate::platform::memory_mb() > limit && engine.is_some() {
                            crate::platform::release_memory();
                            if crate::platform::memory_mb() > limit {
                                memory_full.store(true, Ordering::SeqCst);
                                return false;
                            }
                        }
                        status.state = "reading".into();
                        status.slow_skipped = slow_before + slow;
                        status.indexing = true;
                        status.done = done;
                        status.total = total;
                        status.current = path.rsplit('/').next().unwrap_or(path).to_owned();
                        status.eta = (recent.len() >= 5).then(|| {
                            let each = recent.iter().sum::<f64>() / recent.len() as f64 * (1.0 + rest);
                            (each * total.saturating_sub(done) as f64) as u64
                        });
                        !worker.restart.load(Ordering::SeqCst) && !worker.hold.load(Ordering::SeqCst)
                    })?;
                    index.set_setting("skipped", &format!("{},{}", report.skipped_code, report.skipped_projects))?;
                    index.set_setting("skipped_photos", &report.skipped_photos.to_string())?;
                    // Hashes for files read before they existed, a few at a time.
                    while index.backfill_hashes(200)? > 0 && !worker.restart.load(Ordering::SeqCst) {}
                    // Meaning vectors for new words. Search works meanwhile and improves as this goes.
                    if let (Some(meaning), true, false) = (worker.meaning(), MEANING_ENABLED, index.setting("meaning")?.as_deref() == Some("off")) {
                        index.set_meaning(Some(meaning));
                        loop {
                            let waiting = index.embed_pending(64)?;
                            let done = index.meaning_progress()?.0;
                            {
                                let mut status = worker.status.lock().unwrap();
                                (status.meaning_done, status.meaning_waiting) = (done, waiting);
                            }
                            if waiting == 0 || worker.restart.load(Ordering::SeqCst) || is_paused() {
                                break;
                            }
                            if rest > 0.0 {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                    // Picture vectors, a few at a time, after everything else is done.
                    if let (Some(clip), false) = (worker.clip.get().cloned(), index.setting("pictures")?.as_deref() == Some("off")) {
                        index.set_clip(Some(clip));
                        worker.status.lock().unwrap().state = "pictures".into();
                        loop {
                            *worker.phase.lock().unwrap() = Some(Instant::now());
                            // The switch is read for every batch, so turning it off stops this at once.
                            if index.setting("pictures")?.as_deref() == Some("off") {
                                worker.status.lock().unwrap().pictures_waiting = 0;
                                break;
                            }
                            let waiting = index.embed_pictures(8)?;
                            worker.status.lock().unwrap().pictures_waiting = waiting;
                            if waiting == 0 || worker.restart.load(Ordering::SeqCst) || is_paused() {
                                break;
                            }
                            if rest > 0.0 {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                    // Once many files were removed or re-read, the index is joined up again in short steps.
                    let may_tidy = || !worker.restart.load(Ordering::SeqCst) && !memory_full.load(Ordering::SeqCst) && !is_paused();
                    if may_tidy() && index.needs_tidy()? {
                        {
                            let mut status = worker.status.lock().unwrap();
                            status.indexing = false;
                            status.state = "tidying".into();
                        }
                        *worker.phase.lock().unwrap() = Some(Instant::now());
                        index.tidy(&mut || {
                            // Leaves room between steps for a save from the window.
                            std::thread::sleep(Duration::from_millis(if rest > 0.0 { 50 } else { 15 }));
                            may_tidy()
                        })?;
                    }
                    Ok(report.problem)
                });
                {
                    let mut status = worker.status.lock().unwrap();
                    status.problem = match result {
                        Ok(problem) => problem.or_else(|| missing.clone()),
                        Err(e) => Some(e.to_string()),
                    };
                    status.indexing = worker.restart.load(Ordering::SeqCst);
                    status.eta = None;
                    status.state = if status.paused { "paused" } else { "idle" }.into();
                }
                *worker.phase.lock().unwrap() = None;
                if memory_full.swap(false, Ordering::SeqCst) {
                    drop(engine.take());
                    crate::platform::release_memory();
                    engine = load_engine().ok().map(Arc::new);
                    let now = crate::platform::memory_mb();
                    if now > limit * 2 / 3 {
                        limit = now + 700;
                    }
                    worker.status.lock().unwrap().memory_resets += 1;
                    continue;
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

    /// Holds reading, waits for the file in hand to finish, runs `work`, then lets reading carry on.
    /// Only one such job can run at a time.
    pub fn while_idle<T>(&self, work: impl FnOnce() -> T) -> Result<T, String> {
        if MAINTENANCE.swap(true, Ordering::SeqCst) {
            return Err("The index is already being shrunk.".into());
        }
        self.hold.store(true, Ordering::SeqCst);
        self.status.lock().unwrap().paused = true;
        // A file being read can take up to its time limit, and a skipped one a little longer to stop.
        let give_up = Instant::now() + Duration::from_secs(150);
        let mut quiet = 0;
        while quiet < 3 && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(200));
            quiet = if self.phase.lock().unwrap().is_none() { quiet + 1 } else { 0 };
        }
        let busy = self.phase.lock().unwrap().is_some();
        let result = if busy { Err("Reading is still busy with a file. Try again in a minute.".to_owned()) } else { Ok(work()) };
        MAINTENANCE.store(false, Ordering::SeqCst);
        self.hold.store(is_paused(), Ordering::SeqCst);
        let _ = self.wake.send(());
        result
    }

    /// Call after the list of folders changes.
    pub fn rescan(&self) {
        self.restart.store(true, Ordering::SeqCst);
        self.status.lock().unwrap().indexing = true;
        let _ = self.wake.send(());
    }

    /// The loaded meaning model, if one is installed.
    pub fn meaning(&self) -> Option<Arc<Meaning>> {
        self.meaning.get().cloned()
    }

    /// The loaded picture model, if one is installed.
    pub fn clip(&self) -> Option<Arc<Clip>> {
        self.clip.get().cloned()
    }

    pub fn status(&self) -> Status {
        let mut status = self.status.lock().unwrap().clone();
        let started = *self.phase.lock().unwrap();
        status.secs = started.map_or(0, |t| t.elapsed().as_secs());
        status.finishing = status.paused && started.is_some();
        status.shrinking = MAINTENANCE.load(Ordering::SeqCst);
        status.memory_mb = crate::platform::memory_mb();
        if status.paused && !status.finishing {
            status.state = "paused".into();
        }
        status
    }
}

/// Watches every added folder. Changes ask for a new look, at most once a second.
/// Returns false when watching is not possible, so the regular look stays frequent.
fn watcher_for(wake: &Sender<()>, current: &mut Option<RecommendedWatcher>) -> bool {
    let Ok(roots) = default_db_path().and_then(|db| Index::open(&db)?.roots()) else {
        return current.is_some();
    };
    let last = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(5)));
    // A rename is two events close together, and a copy is many. The first one wakes the scan at once; the
    // rest, which would otherwise be dropped, make it look once more when things have settled.
    let trailing = Arc::new(std::sync::atomic::AtomicBool::new(false));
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
        } else if !trailing.swap(true, Ordering::SeqCst) {
            let (wake, trailing) = (wake.clone(), trailing.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                trailing.store(false, Ordering::SeqCst);
                let _ = wake.send(());
            });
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

#[cfg(test)]
mod tests {
    use super::too_hot;

    #[test]
    fn pauses_when_hot_or_busy_and_waits_to_cool() {
        assert!(!too_hot(false, Some(85.0), Some(80.0)));
        assert!(too_hot(false, Some(91.0), Some(10.0)));
        assert!(too_hot(false, Some(50.0), Some(90.0)));
        assert!(too_hot(true, Some(85.0), Some(10.0)));
        assert!(!too_hot(true, Some(75.0), Some(60.0)));
        assert!(!too_hot(false, None, None));
    }
}
