#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod handoff;
mod indexer;
mod platform;
mod preview;
#[cfg(target_os = "linux")]
mod provider;
mod trashing;

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::{engine::general_purpose::STANDARD, Engine};
use findling_core::extract::render_page;
use findling_core::library::{Counts, Folder};
use findling_core::{default_db_path, first_line, marks, Index, Kind, Mark, Mode, Scope, Sort, WordCount};
use handoff::{PendingQuery, QuickBlur, WindowMemory};
use indexer::{Indexer, Status};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;

const MAX_PREVIEW_LINES: usize = 3000;

type Reply<T> = Result<T, String>;

struct HasTray(bool);

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn open_index() -> Reply<Index> {
    Index::open(&default_db_path().map_err(fail)?).map_err(fail)
}

/// Runs work that reads the index, pictures or other files off the async threads, so one slow command does not
/// hold up all the others.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> Reply<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(fail)?
}

/// What the index takes on disk, with the changes that wait beside it to be merged in.
fn index_size(db: &Path) -> u64 {
    let mut waiting = db.as_os_str().to_owned();
    waiting.push("-wal");
    [db, Path::new(&waiting)].iter().map(|p| std::fs::metadata(p).map_or(0, |m| m.len())).sum()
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
    terms: Vec<String>,
    via: Option<String>,
    /// The related word was found by its meaning.
    sense: bool,
    similar: usize,
    score: Option<u8>,
    counts: Vec<(String, usize)>,
    matched: usize,
    total: usize,
    thumb: Option<String>,
}

/// One file of a whole selection: enough to copy, drag or trash it without loading its card.
#[derive(Serialize)]
struct Picked {
    id: i64,
    path: String,
    score: Option<u8>,
}

/// Every file the search matches, not only the loaded ones. Look-alikes are listed one by one.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn select_all(
    query: String,
    kind: Option<String>,
    folder: Option<String>,
    sort: String,
    mode: String,
    partial: bool,
    lookalikes: Option<bool>,
    indexer: State<'_, Indexer>,
) -> Reply<Vec<Picked>> {
    let indexer = indexer.inner().clone();
    off_thread(move || selection(query, kind, folder, sort, mode, partial, lookalikes, &indexer)).await
}

#[allow(clippy::too_many_arguments)]
fn selection(
    query: String,
    kind: Option<String>,
    folder: Option<String>,
    sort: String,
    mode: String,
    partial: bool,
    lookalikes: Option<bool>,
    indexer: &Indexer,
) -> Reply<Vec<Picked>> {
    let hits = matches(query, kind, folder, sort, false, mode, partial, true, usize::MAX, lookalikes, indexer)?;
    let picked = hits.into_iter().map(|h| Picked { id: h.id, path: h.path, score: h.score }).collect();
    // Thousands of texts were read on the way; hand that memory back.
    platform::release_memory();
    Ok(picked)
}

#[tauri::command]
async fn duplicates() -> Reply<Vec<findling_core::dupes::Group>> {
    // Files read before hashes existed are hashed first, which can take a while.
    tauri::async_runtime::spawn_blocking(|| {
        let groups = open_index()?.duplicates().map_err(fail);
        platform::release_memory();
        groups
    })
    .await
    .map_err(fail)?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn search(
    query: String,
    kind: Option<String>,
    folder: Option<String>,
    sort: String,
    group: bool,
    mode: String,
    partial: bool,
    limit: usize,
    lookalikes: Option<bool>,
    indexer: State<'_, Indexer>,
) -> Reply<Vec<Card>> {
    let indexer = indexer.inner().clone();
    off_thread(move || cards(query, kind, folder, sort, group, mode, partial, limit, lookalikes, &indexer)).await
}

#[allow(clippy::too_many_arguments)]
fn cards(
    query: String,
    kind: Option<String>,
    folder: Option<String>,
    sort: String,
    group: bool,
    mode: String,
    partial: bool,
    limit: usize,
    lookalikes: Option<bool>,
    indexer: &Indexer,
) -> Reply<Vec<Card>> {
    let hits = matches(query, kind, folder, sort, group, mode, partial, false, limit, lookalikes, indexer)?;
    Ok(hits
        .into_iter()
        .map(|h| Card {
            id: h.id,
            path: h.path,
            kind: h.kind,
            modified: h.modified,
            snippet: h.snippet,
            terms: h.terms,
            via: h.via,
            sense: h.sense,
            similar: h.similar,
            score: h.score,
            counts: h.counts,
            matched: h.matched,
            total: h.total,
            thumb: h.thumb.map(|t| data_url("image/jpeg", &t)),
        })
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn matches(
    query: String,
    kind: Option<String>,
    folder: Option<String>,
    sort: String,
    group: bool,
    mode: String,
    partial: bool,
    bare: bool,
    limit: usize,
    lookalikes: Option<bool>,
    indexer: &Indexer,
) -> Reply<Vec<findling_core::Hit>> {
    let sort = match sort.as_str() {
        "newest" => Sort::Newest,
        "oldest" => Sort::Oldest,
        "name" => Sort::Name,
        _ => Sort::Best,
    };
    let mode = match mode.as_str() {
        "any" => Mode::Any,
        "phrase" => Mode::Phrase,
        _ => Mode::All,
    };
    let scope = Scope { kind: kind.as_deref(), folder: folder.as_deref(), sort, group, mode, partial, bare };
    let mut index = open_index()?;
    // Meaning search is parked for a later version; see `indexer::MEANING_ENABLED`.
    if crate::indexer::MEANING_ENABLED && index.setting("meaning").map_err(fail)?.as_deref() != Some("off") {
        index.set_meaning(indexer.meaning());
    }
    let mut hits = index.search_in(&query, &scope, limit).map_err(fail)?;
    // Pictures that look like the words, merged into the text matches by place when sorted by best match,
    // and after them in any other order. Only for plain words, never for an
    // exact phrase, and only when the result bar's switch is on.
    // A hyphen inside a word is part of it; only `-word` leaves something out.
    let leaves_out = query.split_whitespace().any(|w| w.len() > 1 && w.starts_with('-') && !w.starts_with("--"));
    let plain = !query.contains(':') && !query.contains('"') && !leaves_out && query.trim().chars().count() >= 3;
    if plain && lookalikes.unwrap_or(true) && !matches!(mode, Mode::Phrase) && kind.as_deref().is_none_or(|k| k == "image") && index.setting("pictures").map_err(fail)?.as_deref() != Some("off") {
        if let Some(clip) = indexer.clip() {
            index.set_clip(Some(clip));
            let pictures = index.pictures(&query, &scope).unwrap_or_default();
            if matches!(sort, Sort::Best) {
                hits = findling_core::fuse(vec![hits, pictures]);
                // No more than asked for, so that loading more only adds to the end.
                hits.truncate(limit);
            } else {
                let seen: std::collections::HashSet<i64> = hits.iter().map(|h| h.id).collect();
                hits.extend(pictures.into_iter().filter(|h| !seen.contains(&h.id)));
            }
        }
    }
    Ok(hits)
}

/// Links, emails, amounts, dates and reference numbers found in a file's text.
#[tauri::command]
async fn info(id: i64) -> Reply<Vec<findling_core::info::Found>> {
    off_thread(move || Ok(findling_core::info::find(&open_index()?.file(id).map_err(fail)?.body))).await
}

#[derive(Serialize)]
struct PreviewLine {
    number: usize,
    text: String,
}

/// A recognised line and where it is, so it can be picked out on the picture.
#[derive(Serialize)]
struct LineBox {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// The picture as it is on disk, for looking closer than the fitted copy in the preview allows.
#[tauri::command]
async fn full_picture(id: i64) -> Reply<String> {
    off_thread(move || {
        let file = open_index()?.file(id).map_err(fail)?;
        if file.kind != Kind::Image {
            return Err("only pictures have a full size".into());
        }
        if too_large(&file.path, file.kind) {
            return Err(TOO_LARGE.into());
        }
        preview::original(&file.path)
    })
    .await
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
    /// Found by its name only, so it is not opened to be shown either.
    too_large: bool,
    /// The picture's real width, set only when `image` is a smaller copy of it.
    full_width: Option<u32>,
    marks: Vec<Mark>,
    boxes: Vec<LineBox>,
    lines: Vec<PreviewLine>,
    text: String,
    size: u64,
    modified: u64,
}

#[tauri::command]
async fn preview(id: i64, terms: Vec<String>, page: Option<usize>) -> Reply<Preview> {
    off_thread(move || read_preview(id, terms, page)).await
}

fn read_preview(id: i64, terms: Vec<String>, page: Option<usize>) -> Reply<Preview> {
    let file = open_index()?.file(id).map_err(fail)?;
    let words = terms;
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

    let boxes = file
        .pages
        .get(page - 1)
        .into_iter()
        .flatten()
        .map(|l| LineBox { text: l.text.clone(), x: l.x0, y: l.y0, w: l.x1 - l.x0, h: l.y1 - l.y0 })
        .collect();

    let large = too_large(&file.path, file.kind);
    let shown = match file.kind {
        Kind::Text => None,
        _ if large => None,
        Kind::Image => Some(preview::picture(&file.path)?),
        // A damaged or locked PDF has no picture; the window says so.
        Kind::Pdf => preview::pdf_page(&file.path, page).ok(),
    };

    let mut lines = Vec::new();
    if file.kind == Kind::Text {
        // Show a window of a long file that contains the first match.
        let first = first_line(&file.body, &words).unwrap_or(0);
        lines = file
            .body
            .lines()
            .enumerate()
            .skip(first.saturating_sub(MAX_PREVIEW_LINES / 2))
            .take(MAX_PREVIEW_LINES)
            .map(|(i, l)| PreviewLine { number: i + 1, text: l.chars().take(2000).collect() })
            .collect();
    }

    let meta = std::fs::metadata(&file.path).ok();
    let modified = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Ok(Preview {
        size: meta.map_or(0, |m| m.len()),
        modified,
        id,
        path: file.path.to_string_lossy().into_owned(),
        kind: file.kind.name(),
        page,
        page_count,
        match_pages,
        image: shown.as_ref().map(|s| s.url.clone()),
        too_large: large,
        full_width: shown.and_then(|s| s.full_width),
        marks,
        boxes,
        lines,
        text: file.body,
    })
}

const SETTINGS: &[&str] = &["theme", "view", "paused", "close_to_tray", "group", "include_code", "speed", "meaning", "pause_on_battery", "pictures", "photos"];

#[derive(Serialize)]
struct Overview {
    roots: Vec<String>,
    folders: Vec<Folder>,
    excluded: Vec<String>,
    counts: Counts,
    /// Changes when files are added, changed or removed, so the results are asked for again.
    files_revision: i64,
    suggestions: Vec<String>,
    saved: Vec<String>,
    settings: HashMap<String, String>,
    status: Status,
    autostart: bool,
    index_bytes: u64,
    /// Space inside the index file that is free and could be given back.
    index_free_bytes: u64,
    data_dir: String,
    /// Where this app is, for setting up a keyboard shortcut.
    program: String,
    /// Files and project folders left out by the code rules, at the last look.
    skipped_code: usize,
    skipped_projects: usize,
    /// Some of those project folders, and the ones the user chose to include.
    skipped_project_paths: Vec<String>,
    included_projects: Vec<String>,
    /// Camera photos whose text is not read because only screenshots are.
    skipped_photos: usize,
    /// Files found by name only, because they are too large.
    too_large: usize,
}

/// How many files contain each typed word, for the chips under the search box.
#[tauri::command]
async fn word_counts(query: String, kind: Option<String>, folder: Option<String>) -> Reply<Vec<WordCount>> {
    off_thread(move || {
        let scope = Scope { kind: kind.as_deref(), folder: folder.as_deref(), ..Scope::default() };
        open_index()?.word_counts(&query, &scope).map_err(fail)
    })
    .await
}

/// The folder list goes through the path of every file, and the window asks for it every moment. So it is kept,
/// with the connection that tells whether anything was saved since.
#[derive(Default)]
struct FolderList(Mutex<Option<KeptFolders>>);

struct KeptFolders {
    index: Index,
    version: i64,
    folders: Vec<Folder>,
    /// When the index file was made: a connection to one that was deleted would answer from it for ever.
    made: Option<std::time::SystemTime>,
}

impl FolderList {
    fn get(&self) -> Reply<Vec<Folder>> {
        let mut kept = self.0.lock().map_err(fail)?;
        let made = default_db_path().ok().and_then(|db| std::fs::metadata(db).ok()?.created().ok());
        if let Some(k) = kept.as_ref().filter(|k| k.made == made) {
            if k.index.data_version().map_err(fail)? == k.version {
                return Ok(k.folders.clone());
            }
        }
        let index = match kept.take().filter(|k| k.made == made) {
            Some(k) => k.index,
            None => open_index()?,
        };
        // Asked for before the list is made, so a change in between is noticed the next time.
        let version = index.data_version().map_err(fail)?;
        let folders = index.folders().map_err(fail)?;
        *kept = Some(KeptFolders { index, version, folders: folders.clone(), made });
        Ok(folders)
    }
}

#[tauri::command]
async fn overview(app: tauri::AppHandle) -> Reply<Overview> {
    off_thread(move || read_overview(&app.state::<Indexer>(), &app.state::<FolderList>())).await
}

fn read_overview(indexer: &Indexer, folders: &FolderList) -> Reply<Overview> {
    let index = open_index()?;
    let roots = index.roots().map_err(fail)?;
    let home = dirs::home_dir().unwrap_or_default();
    let suggestions = ["Pictures/Screenshots", "Documents", "Downloads", "Pictures"]
        .iter()
        .map(|d| home.join(d))
        .filter(|d| d.is_dir() && !roots.iter().any(|r| d.starts_with(r)))
        .map(|d| d.to_string_lossy().into_owned())
        .collect();
    let mut settings = HashMap::new();
    for key in SETTINGS {
        if let Some(value) = index.setting(key).map_err(fail)? {
            settings.insert((*key).to_owned(), value);
        }
    }
    let skipped = index
        .setting("skipped")
        .map_err(fail)?
        .and_then(|s| s.split_once(',').map(|(a, b)| (a.parse().unwrap_or(0), b.parse().unwrap_or(0))))
        .unwrap_or((0, 0));
    let db = default_db_path().map_err(fail)?;
    Ok(Overview {
        folders: folders.get()?,
        excluded: index.excluded().map_err(fail)?,
        counts: index.counts().map_err(fail)?,
        files_revision: index.revision().map_err(fail)?,
        saved: index.saved().map_err(fail)?,
        roots,
        suggestions,
        settings,
        status: indexer.status(),
        skipped_code: skipped.0,
        skipped_projects: skipped.1,
        skipped_project_paths: index.skipped_project_paths().map_err(fail)?.into_iter().take(50).collect(),
        included_projects: index.included_projects().map_err(fail)?,
        skipped_photos: index.setting("skipped_photos").map_err(fail)?.and_then(|s| s.parse().ok()).unwrap_or(0),
        too_large: index.too_large_count().map_err(fail)?,
        program: std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
        autostart: platform::autostart_enabled(),
        index_bytes: index_size(&db),
        index_free_bytes: index.sizes().map_or(0, |s| s.1),
        data_dir: db.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
    })
}

#[tauri::command]
async fn set_setting(key: String, value: String, indexer: State<'_, Indexer>) -> Reply<()> {
    if !SETTINGS.contains(&key.as_str()) {
        return Err("unknown setting".into());
    }
    let indexer = indexer.inner().clone();
    off_thread(move || {
        open_index()?.set_setting(&key, &value).map_err(fail)?;
        if key == "paused" || key == "include_code" || key == "meaning" || key == "pictures" || key == "photos" {
            indexer.rescan();
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_excluded(path: String, exclude: bool, indexer: State<'_, Indexer>) -> Reply<()> {
    let indexer = indexer.inner().clone();
    off_thread(move || {
        open_index()?.set_excluded(&path, exclude).map_err(fail)?;
        indexer.rescan();
        Ok(())
    })
    .await
}

/// Indexes a skipped project folder after all, or takes that back.
#[tauri::command]
async fn include_project(path: String, include: bool, indexer: State<'_, Indexer>) -> Reply<()> {
    let indexer = indexer.inner().clone();
    off_thread(move || {
        open_index()?.set_project_included(&path, include).map_err(fail)?;
        indexer.rescan();
        Ok(())
    })
    .await
}

/// `reread` reads every file again; `clear` empties the index first.
#[tauri::command]
async fn rescan(reread: bool, clear: bool, indexer: State<'_, Indexer>) -> Reply<()> {
    let indexer = indexer.inner().clone();
    off_thread(move || {
        let mut index = open_index()?;
        if clear {
            index.clear().map_err(fail)?;
        } else if reread {
            index.reread_all().map_err(fail)?;
        }
        indexer.rescan();
        Ok(())
    })
    .await
}

const TOO_LARGE: &str = "This file is too large to show a picture of.";

/// A file too large to be read is not opened to be drawn either.
fn too_large(path: &Path, kind: Kind) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > kind.limit_for(path))
}

/// A larger picture than the list's, made on demand for the grid.
#[tauri::command]
async fn thumbnail(id: i64) -> Reply<String> {
    off_thread(move || grid_picture(id)).await
}

fn grid_picture(id: i64) -> Reply<String> {
    let file = open_index()?.file(id).map_err(fail)?;
    if too_large(&file.path, file.kind) {
        return Err(TOO_LARGE.into());
    }
    let picture = match file.kind {
        Kind::Image => read_picture(&file.path)?,
        Kind::Pdf => render_page(&file.path, 1, 50).map_err(fail)?,
        Kind::Text => return Err("text files have no picture".into()),
    };
    let mut jpeg = Cursor::new(Vec::new());
    picture
        .thumbnail(360, 360)
        .to_rgb8()
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .map_err(fail)?;
    Ok(data_url("image/jpeg", jpeg.get_ref()))
}

/// A small picture of one PDF page (counting from 1), for the page strip in the preview.
#[tauri::command]
async fn page_thumb(id: i64, page: usize) -> Reply<String> {
    off_thread(move || strip_picture(id, page)).await
}

fn strip_picture(id: i64, page: usize) -> Reply<String> {
    let file = open_index()?.file(id).map_err(fail)?;
    if file.kind != Kind::Pdf {
        return Err("only PDFs have pages".into());
    }
    if too_large(&file.path, file.kind) {
        return Err(TOO_LARGE.into());
    }
    preview::pdf_thumb(&file.path, page).map(|shown| shown.url.clone())
}

#[derive(Serialize)]
struct Crop {
    image: String,
    /// Where the matches fall in the cropped picture, as fractions.
    marks: Vec<Mark>,
}

/// The part of a picture or PDF page around the first match, for the result list.
#[tauri::command]
async fn crop(id: i64, terms: Vec<String>) -> Reply<Crop> {
    off_thread(move || cut_crop(id, terms)).await
}

fn cut_crop(id: i64, terms: Vec<String>) -> Reply<Crop> {
    let file = open_index()?.file(id).map_err(fail)?;
    let (page, found) = file
        .pages
        .iter()
        .enumerate()
        .find_map(|(i, lines)| {
            let found = marks(lines, &terms);
            (!found.is_empty()).then_some((i + 1, found))
        })
        .ok_or("nothing to show")?;
    if too_large(&file.path, file.kind) {
        return Err(TOO_LARGE.into());
    }
    let picture = match file.kind {
        Kind::Image => std::sync::Arc::new(read_picture(&file.path)?),
        Kind::Pdf => preview::pdf_pixels(&file.path, page, 100)?,
        Kind::Text => return Err("text files have no picture".into()),
    };
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    let (cw, ch) = (w.min(1000.0), h.min(300.0));
    let first = &found[0];
    let left = ((first.x + first.w / 2.0) * w - cw / 2.0).clamp(0.0, w - cw);
    let top = ((first.y + first.h / 2.0) * h - ch / 2.0).clamp(0.0, h - ch);
    let piece = picture.crop_imm(left as u32, top as u32, cw as u32, ch as u32);
    let piece = if piece.width() > 720 { piece.resize(720, 720, image::imageops::FilterType::Triangle) } else { piece };

    let inside = found
        .iter()
        .filter_map(|m| {
            let (x0, y0) = ((m.x * w - left) / cw, (m.y * h - top) / ch);
            let (x1, y1) = (x0 + m.w * w / cw, y0 + m.h * h / ch);
            (x1 > 0.0 && x0 < 1.0 && y1 > 0.0 && y0 < 1.0).then(|| Mark {
                term: m.term,
                x: x0.max(0.0),
                y: y0.max(0.0),
                w: x1.min(1.0) - x0.max(0.0),
                h: y1.min(1.0) - y0.max(0.0),
            })
        })
        .collect();
    let mut jpeg = Cursor::new(Vec::new());
    piece.to_rgb8().write_to(&mut jpeg, image::ImageFormat::Jpeg).map_err(fail)?;
    Ok(Crop { image: data_url("image/jpeg", jpeg.get_ref()), marks: inside })
}

/// Brings trashed files back to where they were, and answers with those that could not be.
#[cfg(any(target_os = "linux", target_os = "windows"))]
#[tauri::command]
async fn undo_trash(paths: Vec<String>, indexer: State<'_, Indexer>) -> Reply<Vec<String>> {
    let indexer = indexer.inner().clone();
    off_thread(move || restore(paths, &indexer)).await
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn restore(paths: Vec<String>, indexer: &Indexer) -> Reply<Vec<String>> {
    let count = paths.len();
    let left = trashing::restore(paths)?;
    if left.len() < count {
        // They left the index when they were trashed, so they have to be read again to show up in the results.
        indexer.rescan();
    }
    Ok(left)
}

/// macOS gives no way to list or restore the trash from here; the file stays in the Trash.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
#[tauri::command]
async fn undo_trash(_paths: Vec<String>) -> Reply<Vec<String>> {
    Err("Restore it from the Trash in Finder".into())
}

/// Puts the chosen files on the clipboard, so they can be pasted into a file manager.
#[tauri::command]
async fn copy_files(ids: Vec<i64>, app: tauri::AppHandle) -> Reply<usize> {
    off_thread(move || files_to_clipboard(ids, app)).await
}

fn files_to_clipboard(ids: Vec<i64>, app: tauri::AppHandle) -> Reply<usize> {
    let paths = open_index()?.paths(&ids).map_err(fail)?;
    platform::copy_files(&app, paths)
}

/// Puts the picture, or a PDF page, on the clipboard. The web view cannot do this itself.
#[tauri::command]
async fn copy_image(id: i64, page: usize, app: tauri::AppHandle) -> Reply<()> {
    off_thread(move || picture_to_clipboard(id, page, app)).await
}

fn picture_to_clipboard(id: i64, page: usize, app: tauri::AppHandle) -> Reply<()> {
    let file = open_index()?.file(id).map_err(fail)?;
    let picture = match file.kind {
        Kind::Image => read_picture(&file.path)?,
        Kind::Pdf => render_page(&file.path, page.max(1), 150).map_err(fail)?,
        Kind::Text => return Err("text files have no picture".into()),
    };
    let rgba = picture.into_rgba8();
    let (width, height) = (rgba.width() as usize, rgba.height() as usize);
    platform::copy_image(&app, rgba.into_raw(), width, height)
}

/// Opens a picture by what is inside it. An empty file, or one still being written, gets a plain explanation
/// instead of the decoder's own words.
fn read_picture(path: &Path) -> Reply<image::DynamicImage> {
    if std::fs::metadata(path).map(|m| m.len() == 0).unwrap_or(false) {
        return Err("This picture is an empty file, so there is nothing to show.".into());
    }
    image::ImageReader::open(path)
        .map_err(fail)?
        .with_guessed_format()
        .map_err(fail)?
        .decode()
        .map_err(|_| "Findling could not read this picture. It may be damaged, or still being saved.".to_owned())
}

/// Moves an indexed file to the desktop's trash, from where it can be restored. `path` is what the window showed.
#[tauri::command]
async fn trash_item(id: i64, path: String) -> Reply<()> {
    off_thread(move || trashing::trash_shown(&mut open_index()?, id, &path)).await
}

#[tauri::command]
async fn open_path(path: String) -> Reply<()> {
    off_thread(move || open_folder(path)).await
}

fn open_folder(path: String) -> Reply<()> {
    // Only the places the app itself shows: its data folder and added folders.
    let index = open_index()?;
    let target = Path::new(&path);
    let data = default_db_path().map_err(fail)?;
    let allowed = data.parent() == Some(target)
        || index.roots().map_err(fail)?.iter().any(|r| target.starts_with(r) && target.is_dir());
    if !allowed {
        return Err("not one of your folders".into());
    }
    platform::open(target)
}

#[tauri::command]
async fn set_autostart(on: bool) -> Reply<()> {
    off_thread(move || platform::set_autostart(on)).await
}

#[tauri::command]
async fn set_saved(query: String, keep: bool) -> Reply<()> {
    off_thread(move || open_index()?.set_saved(&query, keep).map_err(fail)).await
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
    let indexer = indexer.inner().clone();
    off_thread(move || add(paths, &indexer)).await
}

/// How many items pasted from the clipboard were new to the index, and how many were already covered.
#[derive(Serialize)]
struct Pasted {
    added: usize,
    known: usize,
}

/// Ctrl+V of files or folders copied in a file manager: adds them to the index. Does nothing, and says so with
/// zeros, when the clipboard holds something else.
#[tauri::command]
async fn paste_files(app: tauri::AppHandle, indexer: State<'_, Indexer>) -> Reply<Pasted> {
    let indexer = indexer.inner().clone();
    off_thread(move || add_from_clipboard(app, &indexer)).await
}

fn add_from_clipboard(app: tauri::AppHandle, indexer: &Indexer) -> Reply<Pasted> {
    let found: Vec<PathBuf> = platform::clipboard_files(&app).into_iter().filter(|p| p.exists()).collect();
    let roots = open_index()?.roots().map_err(fail)?;
    // A file inside a folder that is already indexed needs nothing.
    let (known, fresh): (Vec<PathBuf>, Vec<PathBuf>) =
        found.into_iter().partition(|p| roots.iter().any(|r| p.starts_with(r)));
    let added = fresh.len();
    if added > 0 {
        add(fresh, indexer)?;
    }
    Ok(Pasted { added, known: known.len() })
}

#[tauri::command]
async fn pick(app: tauri::AppHandle, folders: bool, indexer: State<'_, Indexer>) -> Reply<()> {
    let indexer = indexer.inner().clone();
    off_thread(move || choose(app, folders, &indexer)).await
}

fn choose(app: tauri::AppHandle, folders: bool, indexer: &Indexer) -> Reply<()> {
    let dialog = app.dialog().file();
    let picked = if folders { dialog.blocking_pick_folders() } else { dialog.blocking_pick_files() };
    let Some(picked) = picked else {
        return Ok(());
    };
    add(picked.into_iter().filter_map(|p| p.into_path().ok()).collect(), indexer)
}

#[tauri::command]
async fn remove_root(path: String, indexer: State<'_, Indexer>) -> Reply<()> {
    let indexer = indexer.inner().clone();
    off_thread(move || {
        open_index()?.remove_root(&path).map_err(fail)?;
        indexer.rescan();
        Ok(())
    })
    .await
}

/// Takes an id, so only indexed files can be opened.
#[tauri::command]
async fn open_item(id: i64, folder: bool) -> Reply<()> {
    off_thread(move || open_file(id, folder)).await
}

fn open_file(id: i64, folder: bool) -> Reply<()> {
    let file = open_index()?.file(id).map_err(fail)?;
    if folder { platform::reveal(&file.path) } else { platform::open(&file.path) }
}

#[tauri::command]
fn close_window(window: tauri::Window) -> Reply<()> {
    window.close().map_err(fail)
}

/// Hides the window the call came from. The quick-open window is kept for the next time.
#[tauri::command]
fn hide_window(window: tauri::Window, blur: State<'_, QuickBlur>) -> Reply<()> {
    // Closed on purpose, so the next press of the shortcut opens it again.
    if window.label() == "quick" {
        blur.0.lock().map_err(fail)?.take();
    }
    window.hide().map_err(fail)
}

/// Brings up the main window, from the quick-open window, with what was typed there.
/// Async, because it may have to make the window, which Windows cannot do from the main thread.
#[tauri::command]
async fn open_main(app: tauri::AppHandle, text: Option<String>) {
    search_for(&app, text.unwrap_or_default().trim());
}

/// Shows the main window and puts the words in its search box. No words leaves the box as it is.
fn search_for(app: &tauri::AppHandle, text: &str) {
    if !text.is_empty() {
        // Kept until the window takes it, in case its page is still loading.
        *app.state::<PendingQuery>().0.lock().unwrap() = Some(text.to_owned());
        let _ = app.emit_to("main", "search-for", text);
    }
    show(app);
    app.state::<QuickBlur>().0.lock().unwrap().take();
    if let Some(window) = app.get_webview_window("quick") {
        let _ = window.hide();
    }
}

/// The words handed to the main window that it has not shown yet.
#[tauri::command]
fn take_query(pending: State<'_, PendingQuery>) -> Option<String> {
    pending.0.lock().ok()?.take()
}

#[derive(Serialize)]
struct Unread {
    failed: Vec<String>,
    slow: Vec<String>,
}

/// Paths of the files that could not be read, and of those skipped because they took too long.
#[tauri::command]
async fn unreadable() -> Reply<Unread> {
    off_thread(unread_paths).await
}

fn unread_paths() -> Reply<Unread> {
    let index = open_index()?;
    Ok(Unread { failed: index.failed_paths(200).map_err(fail)?, slow: index.slow_paths(200).map_err(fail)? })
}

/// A plain-text report for a bug report: versions, counts and settings. No file names or contents.
#[tauri::command]
async fn diagnostics(app: tauri::AppHandle, indexer: State<'_, Indexer>) -> Reply<String> {
    let indexer = indexer.inner().clone();
    off_thread(move || report(app, &indexer)).await
}

fn report(app: tauri::AppHandle, indexer: &Indexer) -> Reply<String> {
    let index = open_index()?;
    let counts = index.counts().map_err(fail)?;
    let status = indexer.status();
    let system = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_owned())))
        .unwrap_or_else(|| std::env::consts::OS.to_owned());
    let db = default_db_path().map_err(fail)?;
    let setting = |key: &str| index.setting(key).ok().flatten().unwrap_or_else(|| "default".into());
    let (vectors, waiting) = index.meaning_progress().map_err(fail)?;
    Ok(format!(
        "Findling {}\nSystem: {} ({})\nFolders: {}\nFiles: {} (pictures {}, PDFs {}, text and documents {}), unreadable {}, skipped as too slow {}, too large and found by name only {}\n\
         Index size: {} bytes\nMemory in use: {} MB, reading restarted for memory {} times\nReading: {}, speed {}, pause on battery {}\nCode files included: {}\n\
         Text in pictures: {}, photos read: {}, camera photos without their text read {}\nMeaning model: {}, switch {}, words understood {}, waiting {}\nLast problem: {}\n",
        app.package_info().version,
        system,
        std::env::consts::ARCH,
        index.roots().map_err(fail)?.len(),
        counts.all, counts.image, counts.pdf, counts.text, counts.failed, counts.slow,
        index.too_large_count().map_err(fail)?,
        index_size(&db),
        status.memory_mb,
        status.memory_resets,
        if status.paused && status.user_paused { "paused by the user" } else if status.paused { "paused on battery" } else if status.indexing { "in progress" } else { "idle" },
        setting("speed"),
        setting("pause_on_battery"),
        setting("include_code"),
        if status.problem.as_deref().is_some_and(|p| p.starts_with("Words in pictures are not read")) { "model missing" } else { "ready" },
        if setting("photos") == "all" { "all pictures" } else { "screenshots only" },
        index.setting("skipped_photos").ok().flatten().unwrap_or_else(|| "0".into()),
        if status.meaning_ready { "installed" } else { "not installed" },
        setting("meaning"),
        vectors,
        waiting,
        status.problem.unwrap_or_else(|| "none".into()),
    ))
}

/// Makes the index file smaller. Reading waits meanwhile and carries on by itself.
#[tauri::command]
async fn shrink_index(indexer: State<'_, Indexer>) -> Reply<findling_core::ShrinkReport> {
    let indexer = indexer.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let db = default_db_path().map_err(fail)?;
        indexer
            .while_idle(|| {
                let mut index = Index::open(&db).map_err(fail)?;
                index.shrink(!indexer::MEANING_ENABLED, platform::free_space(&db)).map_err(fail)
            })
            .and_then(|done| done)
    })
    .await
    .map_err(fail)?
}

/// Words that start with what was typed, for the search box.
#[tauri::command]
async fn suggest(prefix: String) -> Reply<Vec<String>> {
    off_thread(move || open_index()?.suggest(&prefix, 6).map_err(fail)).await
}

/// Name and the `is:` search each one stands for, in the order they are shown.
const COLLECTIONS: [(&str, &str); 7] = [
    ("Screenshots", "screenshot"),
    ("Camera", "camera"),
    ("WhatsApp", "whatsapp"),
    ("Bills and receipts", "receipt"),
    ("Tickets", "ticket"),
    ("Documents", "document"),
    ("Downloads", "download"),
];

#[derive(Serialize)]
struct Collection {
    label: String,
    query: String,
    /// One of the user's own folders.
    album: bool,
    count: usize,
}

/// The categories that have something in them, then the user's own folders with the most files, for the home band.
#[tauri::command]
async fn collections() -> Reply<Vec<Collection>> {
    off_thread(home_collections).await
}

fn home_collections() -> Reply<Vec<Collection>> {
    let index = open_index()?;
    let mut found = Vec::new();
    for (label, key) in COLLECTIONS {
        let category = findling_core::category::Category::of(key).ok_or("unknown collection")?;
        let count = index.count_category(category).map_err(fail)?;
        if count > 0 {
            found.push(Collection { label: label.into(), query: format!("is:{key}"), album: false, count });
        }
    }
    for (name, count) in index.albums(8, 20).map_err(fail)? {
        found.push(Collection { query: format!("in:\"{name}\""), label: name, album: true, count });
    }
    Ok(found)
}

/// Files per month, newest first, for the home band.
#[tauri::command]
async fn timeline() -> Reply<Vec<(String, usize)>> {
    off_thread(|| open_index()?.timeline(18).map_err(fail)).await
}

/// The small centred search window. Shown if hidden, hidden if it is already in front.
fn toggle_quick(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("quick") {
        let since_blur = app.state::<QuickBlur>().0.lock().unwrap().take().map(|at| at.elapsed());
        if handoff::closes_quick(window.is_visible().unwrap_or(false), window.is_focused().unwrap_or(false), since_blur) {
            let _ = window.hide();
        } else {
            let _ = window.show();
            let _ = window.set_focus();
            let _ = window.emit("quick-shown", ());
        }
        return;
    }
    let built = tauri::WebviewWindowBuilder::new(app, "quick", tauri::WebviewUrl::App("index.html?quick=1".into()))
        .title("Findling")
        .inner_size(680.0, 460.0)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .center()
        .build();
    if let Ok(window) = built {
        let _ = window.set_focus();
    }
}

fn show(app: &tauri::AppHandle) {
    // The main window is gone if it was closed while the quick-open window kept the app running.
    // Not while still starting, when setup is about to make it.
    if app.get_webview_window("main").is_none() && app.try_state::<HasTray>().is_some() {
        let _ = handoff::build_main(app, true);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn setting(key: &str) -> Option<String> {
    open_index().ok()?.setting(key).ok()?
}

/// Whether closing the main window leaves Findling running, reachable from the tray.
fn keeps_running(app: &tauri::AppHandle) -> bool {
    app.state::<HasTray>().0 && setting("close_to_tray").as_deref() == Some("true")
}

/// The tray icon keeps Findling reachable while its window is closed.
fn add_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Findling", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", "Pause or resume reading", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::new()
        .menu(&Menu::with_items(app, &[&open, &pause, &quit])?)
        .tooltip("Findling")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show(app),
            "pause" => {
                let next = if setting("paused").as_deref() == Some("true") { "false" } else { "true" };
                if let Ok(index) = open_index() {
                    let _ = index.set_setting("paused", next);
                    app.state::<Indexer>().rescan();
                }
            }
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn main() {
    // GNOME starts the app this way to ask for search results. No window, no single-instance check.
    #[cfg(target_os = "linux")]
    if handoff::launched().provider {
        if let Err(e) = provider::run() {
            eprintln!("search provider: {e}");
            std::process::exit(1);
        }
        return;
    }
    tauri::Builder::default()
        // Running the command again shows the window, or closes it if it is in front.
        // Bind it to a desktop shortcut.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            let asked = handoff::launch(&args);
            if let Some(text) = asked.search {
                // Always shows the window: this is a request to see results, not the toggle.
                search_for(app, &text);
                return;
            }
            if asked.quick {
                toggle_quick(app);
                return;
            }
            match app.get_webview_window("main") {
                Some(window) if window.is_focused().unwrap_or(false) => {
                    let _ = window.minimize();
                }
                _ => show(app),
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        // Here and not in setup: a second launch can arrive before setup has run.
        .manage(PendingQuery::default())
        .manage(QuickBlur::default())
        .manage(WindowMemory::default())
        .setup(|app| {
            let bundled = app.path().resource_dir().ok().map(|d| d.join("models"));
            app.manage(Indexer::start(bundled));
            app.manage(FolderList::default());
            // Without a tray the app still works; closing then quits.
            let tray = add_tray(app).is_ok();
            let asked = handoff::launched();
            // Words to search for always bring up the main window.
            let quick = tray && asked.search.is_none() && asked.quick;
            let hidden = quick || (tray && asked.search.is_none() && asked.hidden);
            if let Some(text) = asked.search.filter(|t| !t.is_empty()) {
                *app.state::<PendingQuery>().0.lock().unwrap() = Some(text);
            }
            handoff::build_main(app.handle(), !hidden)?;
            app.manage(HasTray(tray));
            if quick {
                // Started by the quick-open shortcut: only the small window, the main one stays hidden.
                toggle_quick(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                if window.label() == "main" {
                    handoff::remember_window(window.app_handle());
                }
                if keeps_running(window.app_handle()) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            WindowEvent::Focused(focused) if window.label() == "quick" => handoff::quick_focus(window.app_handle(), *focused),
            WindowEvent::Resized(_) if window.label() == "main" => handoff::remember_window_soon(window.app_handle()),
            // The hidden quick-open window would keep the program alive with nothing to show for it.
            WindowEvent::Destroyed if window.label() == "main" && !keeps_running(window.app_handle()) => window.app_handle().exit(0),
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            search, select_all, duplicates, preview, info, suggest, timeline, collections, hide_window, open_main, take_query, unreadable, shrink_index, paste_files, diagnostics, page_thumb, full_picture, overview, word_counts, set_saved, set_setting, set_excluded, include_project, rescan, thumbnail,
            trash_item, undo_trash, crop, copy_image, copy_files, open_path, set_autostart, add_paths, pick, remove_root, open_item, close_window
        ])
        .build(tauri::generate_context!())
        .expect("failed to start Findling")
        .run(|app, event| {
            // "Quit" in the tray ends the app without closing the window first.
            if let tauri::RunEvent::Exit = event {
                handoff::remember_window(app);
            }
        });
}
