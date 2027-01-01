//! Keeps the index current on a low-priority background thread.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use findling_core::clip::Clip;
use findling_core::meaning::Meaning;
use findling_core::{default_db_path, ocr, Index};
use serde::Serialize;

/// With a folder watcher running, a look every few minutes is only a safety net.
const RESCAN: Duration = Duration::from_secs(20);
const RESCAN_WATCHED: Duration = Duration::from_secs(180);

/// Changed files are looked at once nothing has happened to them for this long, so they are no longer being
/// written, and the others are not kept waiting longer than the cap.
const QUIET: Duration = Duration::from_millis(400);
const SETTLE_CAP: Duration = Duration::from_millis(1500);
/// With more changes waiting than this, one full look is cheaper.
const MANY: usize = 2000;
/// Reading in a long pass makes way for new changes no more often than this, so it gets on even when changes never stop.
const BETWEEN_BREAKS: Duration = Duration::from_secs(10);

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

/// Whether the user paused reading, and whether it waits for the charger right now.
fn switches() -> (bool, bool) {
    let on = |v: &Option<String>| v.as_deref() == Some("true");
    default_db_path()
        .and_then(|db| findling_core::read_settings(&db, ["paused", "pause_on_battery"]))
        .map(|[paused, battery]| (on(&paused), on(&battery) && crate::platform::on_battery()))
        .unwrap_or((false, false))
}

/// Paused by heat or load, or for work on the index itself.
fn held_back() -> bool {
    MAINTENANCE.load(Ordering::SeqCst) || HOT.load(Ordering::SeqCst)
}

/// Paused by any of those, by the user, or by the wish to keep reading to when the charger is in.
fn is_paused() -> bool {
    held_back() || matches!(switches(), (true, _) | (_, true))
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
                let (user, battery) = switches();
                let now = user || battery || held_back();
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
            // Watching starts before anything slow, so nothing that happens meanwhile is missed.
            let changes = Arc::new(Mutex::new(Changes::default()));
            let mut watch = Watch::new(wake_again, changes.clone());
            let mut watching = watch.sync();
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
            let missing = engine.as_ref().err().map(|e| format!("Words in pictures are not read: {e}"));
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
            let mut full_due = true;
            let mut extras_due = true;
            let mut full_at = Instant::now();
            // When a long pass last made way, and whether it has yet to carry on from that.
            let broke_off = Cell::new(None::<Instant>);
            let resuming = Cell::new(false);
            loop {
                if worker.restart.swap(false, Ordering::SeqCst) {
                    full_due = true;
                }
                let every = if watching { RESCAN_WATCHED } else { RESCAN };
                // Lost events need a full look too, but not one right after another.
                let lost = changes.lock().unwrap().lost;
                full_due |= full_at.elapsed() >= if lost { RESCAN } else { every };
                if full_due {
                    watching = watch.sync();
                }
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
                // A few changed files go before everything else.
                let batch = changes.lock().unwrap().take(Instant::now());
                let full = batch.is_empty() && full_due;
                if batch.is_empty() && !full && !extras_due {
                    {
                        let mut status = worker.status.lock().unwrap();
                        status.paused = false;
                        status.state = "idle".into();
                    }
                    let mut wait = if lost { RESCAN } else { every }.saturating_sub(full_at.elapsed());
                    if let Some(due) = changes.lock().unwrap().due() {
                        wait = wait.min(due.saturating_duration_since(Instant::now()));
                    }
                    if matches!(woken.recv_timeout(wait), Err(RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    continue;
                }
                if full {
                    changes.lock().unwrap().lost = false;
                }
                // Whether the pass was stopped before it was through.
                let stopped = Cell::new(false);
                let waiting = || changes.lock().unwrap().due().is_some_and(|due| due <= Instant::now());
                // Whether reading should make way for them. Carrying on means walking the folders again, so not
                // over and over.
                let make_way = || {
                    let now = broke_off.get().is_none_or(|t| t.elapsed() >= BETWEEN_BREAKS) && waiting();
                    if now {
                        broke_off.set(Some(Instant::now()));
                        resuming.set(true);
                    }
                    now
                };
                {
                    let mut status = worker.status.lock().unwrap();
                    status.paused = false;
                    if full {
                        status.state = "looking".into();
                    }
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
                    let mut progress = |done: usize, total: usize, path: &str, slow: usize| {
                        let took = last.elapsed();
                        if done > 0 {
                            recent.push_back(took.as_secs_f64());
                            if recent.len() > 25 {
                                recent.pop_front();
                            }
                            if rest > 0.0 {
                                std::thread::sleep(took.mul_f64(rest).min(Duration::from_secs(3)));
                            }
                        } else if resuming.replace(false) {
                            // The wait until the next break counts from here, after the folders were walked again.
                            broke_off.set(Some(Instant::now()));
                        }
                        // A short breather even in Fast, so a click in the window (Resume, Scan now, a setting)
                        // can take its turn to save instead of waiting behind a long run of files.
                        std::thread::sleep(Duration::from_millis(15));
                        last = Instant::now();
                        *worker.phase.lock().unwrap() = Some(last);
                        // Too much memory held: stop here, start the engine afresh, and carry on.
                        if crate::platform::memory_mb() > limit && engine.is_some() {
                            crate::platform::release_memory();
                            if crate::platform::memory_mb() > limit {
                                memory_full.store(true, Ordering::SeqCst);
                                stopped.set(true);
                                return false;
                            }
                        }
                        {
                            let mut status = worker.status.lock().unwrap();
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
                        }
                        let go_on = !worker.restart.load(Ordering::SeqCst) && !worker.hold.load(Ordering::SeqCst) && !make_way();
                        stopped.set(!go_on);
                        go_on
                    };
                    // Photos whose words are not read are looked at as they are stored.
                    if index.setting("pictures")?.as_deref() != Some("off") {
                        index.set_clip(worker.clip.get().cloned());
                    }
                    let report = if full {
                        let report = index.refresh(engine.as_ref(), &mut progress)?;
                        index.set_setting("skipped", &format!("{},{}", report.skipped_code, report.skipped_projects))?;
                        index.set_setting("skipped_photos", &report.skipped_photos.to_string())?;
                        report
                    } else if !batch.is_empty() {
                        // Its counts of skipped files cover these paths only, so the stored totals are left alone.
                        let report = index.refresh_paths(&batch, engine.as_ref(), &mut progress)?;
                        if report.look_again {
                            // Like lost events: a full look soon, but not one right after another.
                            changes.lock().unwrap().lost = true;
                        }
                        report
                    } else {
                        Default::default()
                    };
                    if stopped.get() {
                        return Ok(report.problem);
                    }
                    if full {
                        (full_due, full_at) = (false, Instant::now());
                    }
                    extras_due |= full || report.added + report.updated + report.removed > 0;
                    // A full look still to come does the rest itself.
                    if full_due || !extras_due {
                        return Ok(report.problem);
                    }
                    let interrupted = Cell::new(false);
                    let stop = || {
                        let stop = worker.restart.load(Ordering::SeqCst) || is_paused() || waiting();
                        interrupted.set(interrupted.get() || stop);
                        stop
                    };
                    // Hashes for files read before they existed, a few at a time.
                    while index.backfill_hashes(20)? > 0 && !stop() {}
                    // Meaning vectors for new words. Search works meanwhile and improves as this goes.
                    if let (Some(meaning), true, false, false) = (worker.meaning(), MEANING_ENABLED, index.setting("meaning")?.as_deref() == Some("off"), interrupted.get()) {
                        index.set_meaning(Some(meaning));
                        loop {
                            let waiting = index.embed_pending(64)?;
                            let done = index.meaning_progress()?.0;
                            {
                                let mut status = worker.status.lock().unwrap();
                                (status.meaning_done, status.meaning_waiting) = (done, waiting);
                            }
                            if waiting == 0 || stop() {
                                break;
                            }
                            if rest > 0.0 {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                    // Picture vectors, a few at a time, after everything else is done.
                    if let (Some(clip), false, false) = (worker.clip.get().cloned(), index.setting("pictures")?.as_deref() == Some("off"), interrupted.get()) {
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
                            if waiting == 0 || stop() {
                                break;
                            }
                            if rest > 0.0 {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                    // Once many files were removed or re-read, the index is joined up again in short steps.
                    let may_tidy = || !interrupted.get() && !memory_full.load(Ordering::SeqCst) && !stop();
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
                    extras_due = interrupted.get();
                    Ok(report.problem)
                });
                // Changes that were not got through stay for later.
                if stopped.get() {
                    changes.lock().unwrap().put_back(batch, Instant::now());
                }
                {
                    let mut status = worker.status.lock().unwrap();
                    match result {
                        Ok(Some(problem)) => status.problem = Some(problem),
                        // A look at a few files says nothing about the problems of the others.
                        Ok(None) if full => status.problem = missing.clone(),
                        Ok(None) => {}
                        Err(e) => {
                            status.problem = Some(e.to_string());
                            // Tried again at the next regular look, not at once.
                            (full_due, full_at, extras_due) = (false, Instant::now(), false);
                        }
                    }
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
                // Held, though not yet seen as paused: wait for the switch to be looked at again.
                if stopped.get()
                    && worker.hold.load(Ordering::SeqCst)
                    && matches!(woken.recv_timeout(Duration::from_secs(1)), Err(RecvTimeoutError::Disconnected))
                {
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

/// Files and folders the watcher has seen change, waiting to be looked at.
#[derive(Default)]
struct Changes {
    /// Each with the time something last happened to it.
    paths: HashMap<PathBuf, Instant>,
    /// Since when the oldest of them has been waiting.
    since: Option<Instant>,
    /// Some changes went unrecorded, so only a full look will find them.
    lost: bool,
}

impl Changes {
    /// Returns true when the worker should be told: these are the first changes, or some were just lost.
    fn add(&mut self, path: PathBuf, now: Instant) -> bool {
        let first = self.paths.is_empty();
        self.since.get_or_insert(now);
        self.paths.insert(path, now);
        if self.paths.len() <= MANY {
            return first;
        }
        self.paths.clear();
        self.since = None;
        !std::mem::replace(&mut self.lost, true)
    }

    /// When there is next something to take: once all is quiet, or at the cap once anything is.
    fn due(&self) -> Option<Instant> {
        let (first, last) = (*self.paths.values().min()?, *self.paths.values().max()?);
        Some((first + QUIET).max((last + QUIET).min(self.since? + SETTLE_CAP)))
    }

    /// The changes ready to be looked at. Files still being written stay.
    fn take(&mut self, now: Instant) -> Vec<PathBuf> {
        if self.due().is_none_or(|due| due > now) {
            return Vec::new();
        }
        let mut ready = Vec::new();
        self.paths.retain(|path, last| {
            let busy = now.saturating_duration_since(*last) < QUIET;
            if !busy {
                ready.push(path.clone());
            }
            busy
        });
        self.since = (!self.paths.is_empty()).then_some(now);
        ready
    }

    /// Returns changes that were taken but not got through.
    fn put_back(&mut self, paths: Vec<PathBuf>, now: Instant) {
        for path in paths {
            self.since.get_or_insert(now);
            self.paths.entry(path).or_insert_with(|| now.checked_sub(QUIET).unwrap_or(now));
        }
    }
}

/// Whether a change at `path` can matter. Hidden files are never read, and the app's own files (`own`: its data
/// folder, and the index with its helper files) change with every file it reads.
fn matters(path: &Path, roots: &[String], own: &[PathBuf; 2]) -> bool {
    let [data, db] = own;
    if path.starts_with(data) || path.as_os_str().as_encoded_bytes().starts_with(db.as_os_str().as_encoded_bytes()) {
        return false;
    }
    let Some(below) = roots.iter().find_map(|r| path.strip_prefix(r).ok()) else { return true };
    !below.components().any(|c| c.as_os_str().as_encoded_bytes().starts_with(b"."))
}

/// The one folder watcher. It lives as long as the worker; only its list of folders changes.
struct Watch {
    watcher: Option<RecommendedWatcher>,
    roots: Arc<Mutex<Vec<String>>>,
    /// The folders being watched, each with what it was on disk at the time.
    watched: HashMap<String, (u64, u64)>,
    /// The system would not watch any more folders.
    full: Arc<AtomicBool>,
}

/// Tells a folder from another one put in its place, which is not watched yet.
fn identity(path: &str) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    return Some(std::os::unix::fs::MetadataExt::dev(&meta)).map(|dev| (dev, std::os::unix::fs::MetadataExt::ino(&meta)));
    #[cfg(not(unix))]
    return Some(meta).map(|_| (0, 0));
}

impl Watch {
    fn new(wake: Sender<()>, changes: Arc<Mutex<Changes>>) -> Self {
        let roots: Arc<Mutex<Vec<String>>> = Arc::default();
        let full: Arc<AtomicBool> = Arc::default();
        let own = [findling_core::data_dir().unwrap_or_default(), default_db_path().unwrap_or_default()];
        let (seen, added, limit) = (changes, roots.clone(), full.clone());
        let handler = move |event: notify::Result<notify::Event>| {
            let now = Instant::now();
            let tell = match event {
                // Reading a file, ours included, is not a change.
                Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => false,
                Ok(event) if event.need_rescan() => !std::mem::replace(&mut seen.lock().unwrap().lost, true),
                Ok(event) => {
                    let roots = added.lock().unwrap();
                    let mut changes = seen.lock().unwrap();
                    let mut tell = false;
                    for path in event.paths {
                        // An added folder that goes or is replaced has to be watched anew by the next full look.
                        if matches!(event.kind, notify::EventKind::Remove(_) | notify::EventKind::Modify(notify::event::ModifyKind::Name(_)))
                            && roots.iter().any(|r| path == Path::new(r))
                        {
                            tell |= !std::mem::replace(&mut changes.lost, true);
                        }
                        if matters(&path, &roots, &own) {
                            tell |= changes.add(path, now);
                        }
                    }
                    tell
                }
                Err(e) => {
                    if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) {
                        limit.store(true, Ordering::SeqCst);
                    }
                    !std::mem::replace(&mut seen.lock().unwrap().lost, true)
                }
            };
            if tell {
                let _ = wake.send(());
            }
        };
        let watcher = notify::recommended_watcher(handler).ok();
        Self { watcher, roots, watched: HashMap::new(), full }
    }

    /// Makes the watched folders match the added ones. Returns false when one that is there cannot be watched,
    /// so the regular look stays frequent. A missing one (say, an unplugged drive) does not count.
    fn sync(&mut self) -> bool {
        let Some(watcher) = &mut self.watcher else { return false };
        let Ok(roots) = default_db_path().and_then(|db| Index::open(&db)?.roots()) else { return false };
        self.roots.lock().unwrap().clone_from(&roots);
        let gone: Vec<String> = self
            .watched
            .iter()
            .filter(|(root, was)| !roots.contains(root) || identity(root) != Some(**was))
            .map(|(root, _)| root.clone())
            .collect();
        if !gone.is_empty() {
            for root in &gone {
                let _ = watcher.unwatch(Path::new(root));
            }
            // Removing one folder also removes the watches of any inside it, so the others are added again.
            self.watched.clear();
            self.full.store(false, Ordering::SeqCst);
        }
        let mut all = true;
        for root in &roots {
            let Some(found) = identity(root) else { continue };
            if self.watched.contains_key(root) {
                continue;
            }
            if watcher.watch(Path::new(root), RecursiveMode::Recursive).is_ok() {
                self.watched.insert(root.clone(), found);
            } else {
                all = false;
            }
        }
        all && !self.full.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::{matters, too_hot, Changes, MANY, QUIET, SETTLE_CAP};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn waits_for_changes_to_settle_and_leaves_growing_files() {
        let start = Instant::now();
        let mut changes = Changes::default();
        assert!(changes.due().is_none());
        assert!(changes.add("a".into(), start));
        assert!(!changes.add("b".into(), start + 100 * MS));
        // Quiet for long enough: both together.
        assert_eq!(changes.due(), Some(start + 100 * MS + QUIET));
        assert!(changes.take(start + 200 * MS).is_empty());
        assert_eq!(changes.take(start + 600 * MS).len(), 2);
        assert!(changes.due().is_none());

        // A file that keeps growing does not hold up another for longer than the cap, and stays behind.
        changes.add("done".into(), start);
        for step in 0..=15 {
            changes.add("growing".into(), start + step * 100 * MS);
        }
        assert_eq!(changes.take(start + SETTLE_CAP), [PathBuf::from("done")]);
        assert!(changes.take(start + 1600 * MS).is_empty());
        assert_eq!(changes.take(start + 1500 * MS + QUIET), [PathBuf::from("growing")]);
    }

    #[test]
    fn keeps_unfinished_changes_and_gives_up_on_a_flood() {
        let now = Instant::now() + Duration::from_secs(10);
        let mut changes = Changes::default();
        changes.put_back(vec!["a".into()], now);
        assert_eq!(changes.take(now), [PathBuf::from("a")]);

        for i in 0..MANY {
            changes.add(format!("{i}").into(), now);
        }
        assert!(!changes.lost);
        assert!(changes.add("one more".into(), now));
        assert!(changes.lost && changes.due().is_none());
    }

    #[test]
    fn ignores_hidden_files_and_its_own() {
        let roots = vec!["/home/me/.notes".to_owned(), "/home/me/docs".to_owned()];
        let own = [PathBuf::from("/home/me/docs/data"), PathBuf::from("/home/me/docs/i.db")];
        let ok = |p: &str| matters(Path::new(p), &roots, &own);
        assert!(ok("/home/me/docs/a.txt"));
        // A hidden added folder is wanted all the same.
        assert!(ok("/home/me/.notes/a.txt"));
        assert!(!ok("/home/me/docs/.git/index"));
        assert!(!ok("/home/me/docs/data/models"));
        assert!(!ok("/home/me/docs/i.db-wal"));
    }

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
