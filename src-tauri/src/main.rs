#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod indexer;

use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine};
use findling_core::extract::render_page;
use findling_core::{default_db_path, marks, words, Index, Kind, Mark};
use indexer::{Indexer, Status};
use serde::Serialize;
use tauri::{Manager, State};
use tauri_plugin_dialog::DialogExt;

const MAX_PREVIEW_LINES: usize = 3000;

type Reply<T> = Result<T, String>;

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn open_index() -> Reply<Index> {
    Index::open(&default_db_path().map_err(fail)?).map_err(fail)
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

#[derive(Serialize)]
struct Card {
    id: i64,
    path: String,
    kind: String,
    modified: i64,
    snippet: String,
    thumb: Option<String>,
}

#[tauri::command]
async fn search(query: String) -> Reply<Vec<Card>> {
    let hits = open_index()?.search(&query, 60).map_err(fail)?;
    Ok(hits
        .into_iter()
        .map(|h| Card {
            id: h.id,
            path: h.path,
            kind: h.kind,
            modified: h.modified,
            snippet: h.snippet,
            thumb: h.thumb.map(|t| data_url("image/jpeg", &t)),
        })
        .collect())
}

#[derive(Serialize)]
struct PreviewLine {
    number: usize,
    text: String,
}

#[derive(Serialize)]
struct Preview {
    id: i64,
    path: String,
    kind: &'static str,
    page: usize,
    page_count: usize,
    match_pages: Vec<usize>,
    image: Option<String>,
    marks: Vec<Mark>,
    lines: Vec<PreviewLine>,
    text: String,
}

#[tauri::command]
async fn preview(id: i64, query: String, page: Option<usize>) -> Reply<Preview> {
    let file = open_index()?.file(id).map_err(fail)?;
    let words = words(&query);
    let match_pages: Vec<usize> = file
        .pages
        .iter()
        .enumerate()
        .filter(|(_, lines)| !marks(lines, &words).is_empty())
        .map(|(i, _)| i + 1)
        .collect();
    let page_count = file.pages.len().max(1);
    let page = page.or_else(|| match_pages.first().copied()).unwrap_or(1).clamp(1, page_count);
    let marks = file.pages.get(page - 1).map(|l| marks(l, &words)).unwrap_or_default();

    let image = match file.kind {
        Kind::Text => None,
        Kind::Image => {
            let bytes = std::fs::read(&file.path).map_err(fail)?;
            let mime = image::guess_format(&bytes).map_err(fail)?.to_mime_type();
            Some(data_url(mime, &bytes))
        }
        // A damaged or locked PDF has no picture; the window says so.
        Kind::Pdf => render_page(&file.path, page, 110).ok().and_then(|drawn| {
            let mut png = Cursor::new(Vec::new());
            drawn.write_to(&mut png, image::ImageFormat::Png).ok()?;
            Some(data_url("image/png", png.get_ref()))
        }),
    };

    let mut lines = Vec::new();
    if file.kind == Kind::Text {
        // Show a window of a long file that contains the first match.
        let first = file
            .body
            .lines()
            .position(|l| {
                let lower = l.to_lowercase();
                words.iter().any(|w| lower.contains(w.as_str()))
            })
            .unwrap_or(0);
        lines = file
            .body
            .lines()
            .enumerate()
            .skip(first.saturating_sub(MAX_PREVIEW_LINES / 2))
            .take(MAX_PREVIEW_LINES)
            .map(|(i, l)| PreviewLine { number: i + 1, text: l.chars().take(2000).collect() })
            .collect();
    }

    Ok(Preview {
        id,
        path: file.path.to_string_lossy().into_owned(),
        kind: file.kind.name(),
        page,
        page_count,
        match_pages,
        image,
        marks,
        lines,
        text: file.body,
    })
}

#[derive(Serialize)]
struct Library {
    roots: Vec<String>,
    files: usize,
    failed: usize,
    suggestions: Vec<String>,
    status: Status,
}

#[tauri::command]
async fn library(indexer: State<'_, Indexer>) -> Reply<Library> {
    let index = open_index()?;
    let roots = index.roots().map_err(fail)?;
    let home = dirs::home_dir().unwrap_or_default();
    let suggestions = ["Pictures/Screenshots", "Documents", "Downloads"]
        .iter()
        .map(|d| home.join(d))
        .filter(|d| d.is_dir())
        .map(|d| d.to_string_lossy().into_owned())
        .filter(|d| !roots.contains(d))
        .collect();
    Ok(Library {
        files: index.count().map_err(fail)?,
        failed: index.failed_count().map_err(fail)?,
        roots, suggestions, status: indexer.status(),
    })
}

/// Adds what it can and reports the rest.
fn add(paths: Vec<PathBuf>, indexer: &Indexer) -> Reply<()> {
    let index = open_index()?;
    let problems: Vec<String> = paths
        .iter()
        .filter_map(|p| index.add_root(p).err())
        .map(fail)
        .collect();
    indexer.rescan();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

#[tauri::command]
async fn add_paths(paths: Vec<PathBuf>, indexer: State<'_, Indexer>) -> Reply<()> {
    add(paths, &indexer)
}

#[tauri::command]
async fn pick(app: tauri::AppHandle, folders: bool, indexer: State<'_, Indexer>) -> Reply<()> {
    let dialog = app.dialog().file();
    let picked = if folders { dialog.blocking_pick_folders() } else { dialog.blocking_pick_files() };
    let Some(picked) = picked else {
        return Ok(());
    };
    add(picked.into_iter().filter_map(|p| p.into_path().ok()).collect(), &indexer)
}

#[tauri::command]
async fn remove_root(path: String, indexer: State<'_, Indexer>) -> Reply<()> {
    open_index()?.remove_root(&path).map_err(fail)?;
    indexer.rescan();
    Ok(())
}

fn xdg_open(target: &Path) -> Reply<()> {
    let mut child = std::process::Command::new("xdg-open").arg(target).spawn().map_err(fail)?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Takes an id, so only indexed files can be opened.
#[tauri::command]
async fn open_item(id: i64, folder: bool) -> Reply<()> {
    let file = open_index()?.file(id).map_err(fail)?;
    match file.path.parent() {
        Some(parent) if folder => xdg_open(parent),
        _ => xdg_open(&file.path),
    }
}

#[tauri::command]
fn close_window(window: tauri::Window) -> Reply<()> {
    window.close().map_err(fail)
}

fn main() {
    tauri::Builder::default()
        // Running the command again shows the window, or closes it if it is in front.
        // Bind it to a desktop shortcut.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                if window.is_focused().unwrap_or(false) {
                    let _ = window.minimize();
                } else {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let bundled = app.path().resource_dir().ok().map(|d| d.join("models"));
            app.manage(Indexer::start(bundled));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            search, preview, library, add_paths, pick, remove_root, open_item, close_window
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Findling");
}
