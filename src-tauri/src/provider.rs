//! GNOME Shell search provider: press Super, type, and Findling's results appear in the overview.
//!
//! GNOME starts `findling-app --search-provider` on demand through D-Bus activation, asks it for
//! results as the user types, and asks it to open a file when one is picked. It only reads the index.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use findling_core::{default_db_path, Index};
use zbus::zvariant::Value;

pub const BUS_NAME: &str = "app.findling.SearchProvider";
pub const OBJECT_PATH: &str = "/app/findling/SearchProvider";
const MAX_RESULTS: usize = 6;
/// The provider stops by itself when GNOME has not asked for anything for this long.
const IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(120);

pub struct Provider {
    idle: std::sync::Arc<std::sync::Mutex<std::time::Instant>>,
}

fn open_index() -> Option<Index> {
    Index::open(&default_db_path().ok()?).ok()
}

/// Result identifiers are file ids, as text.
fn find(terms: &[String]) -> Vec<String> {
    let query = terms.join(" ");
    if query.trim().chars().count() < 2 {
        return Vec::new();
    }
    open_index()
        .and_then(|index| index.search(&query, MAX_RESULTS).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|hit| hit.id.to_string())
        .collect()
}

fn icon_for(kind: &str) -> &'static str {
    match kind {
        "image" => "image-x-generic",
        "pdf" => "application-pdf",
        _ => "text-x-generic",
    }
}

fn tilde(path: &Path) -> String {
    match dirs::home_dir() {
        Some(home) => match path.strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

/// Starts a program and waits for its end on the side, so that it does not stay behind in the list of processes.
fn start(command: &mut Command) {
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

impl Provider {
    fn touch(&self) {
        *self.idle.lock().unwrap() = std::time::Instant::now();
    }
}

#[zbus::interface(name = "org.gnome.Shell.SearchProvider2")]
impl Provider {
    fn get_initial_result_set(&self, terms: Vec<String>) -> Vec<String> {
        self.touch();
        find(&terms)
    }

    fn get_subsearch_result_set(&self, _previous: Vec<String>, terms: Vec<String>) -> Vec<String> {
        self.touch();
        find(&terms)
    }

    fn get_result_metas(&self, identifiers: Vec<String>) -> Vec<HashMap<String, Value<'static>>> {
        self.touch();
        let Some(index) = open_index() else { return Vec::new() };
        identifiers
            .into_iter()
            .filter_map(|id| {
                let file = index.file(id.parse().ok()?).ok()?;
                let name = file.path.file_name()?.to_string_lossy().into_owned();
                let folder = file.path.parent().map(tilde).unwrap_or_default();
                let mut meta: HashMap<String, Value<'static>> = HashMap::new();
                meta.insert("id".into(), Value::from(id));
                meta.insert("name".into(), Value::from(name));
                meta.insert("description".into(), Value::from(folder));
                meta.insert("gicon".into(), Value::from(icon_for(file.kind.name()).to_owned()));
                Some(meta)
            })
            .collect()
    }

    fn activate_result(&self, identifier: String, _terms: Vec<String>, _timestamp: u32) {
        self.touch();
        let path = identifier.parse().ok().and_then(|id| open_index()?.file(id).ok()).map(|f| f.path);
        if let Some(path) = path {
            start(Command::new("xdg-open").arg(path));
        }
    }

    /// "Show all results" in the overview: bring up the Findling window.
    fn launch_search(&self, terms: Vec<String>, _timestamp: u32) {
        self.touch();
        if let Ok(exe) = std::env::current_exe() {
            // The words go last: everything after --search is taken as text.
            start(Command::new(exe).arg("--search").args(terms));
        }
    }
}

/// Serves the provider until it has been idle for a while. Returns when it should exit.
pub fn run() -> zbus::Result<()> {
    let idle = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
    let _connection = zbus::blocking::connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, Provider { idle: idle.clone() })?
        .build()?;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if idle.lock().unwrap().elapsed() > IDLE_EXIT {
            return Ok(());
        }
    }
}
