#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use findling_core::{default_db_path, Hit, Index};

fn open_index() -> Result<Index, String> {
    let path = default_db_path().map_err(|e| e.to_string())?;
    Index::open(&path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn search(query: String) -> Result<Vec<Hit>, String> {
    open_index()?.search(&query, 50).map_err(|e| e.to_string())
}

#[tauri::command]
async fn open_file(path: String) -> Result<(), String> {
    // Only open files the user chose to index.
    if !open_index()?.contains(&path).map_err(|e| e.to_string())? {
        return Err("not an indexed file".into());
    }
    let mut child = std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[tauri::command]
fn close_window(window: tauri::Window) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![search, open_file, close_window])
        .run(tauri::generate_context!())
        .expect("failed to start Findling");
}
