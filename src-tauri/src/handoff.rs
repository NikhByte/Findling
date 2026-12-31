//! How words and the windows are handed around: the command line, the quick-open shortcut and the
//! main window's remembered size.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use findling_core::default_db_path;
use tauri::{AppHandle, Manager};

/// What the command line asks for.
#[derive(Debug, Default, PartialEq)]
pub struct Launch {
    pub provider: bool,
    pub quick: bool,
    pub hidden: bool,
    /// The words after `--search`. May be empty.
    pub search: Option<String>,
}

/// Everything after `--search` is what to look for, even when it looks like an option.
pub fn launch(args: &[String]) -> Launch {
    let at = args.iter().position(|a| a == "--search");
    let options = &args[..at.unwrap_or(args.len())];
    let has = |name: &str| options.iter().any(|a| a == name);
    Launch {
        provider: has("--search-provider"),
        quick: has("--quick"),
        hidden: has("--hidden"),
        search: at.map(|i| args[i + 1..].join(" ").trim().to_owned()),
    }
}

pub fn launched() -> Launch {
    launch(&std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>())
}

/// Words waiting for the main window to ask for them.
#[derive(Default)]
pub struct PendingQuery(pub Mutex<Option<String>>);

/// When the quick-open window last hid itself because something else took the focus.
#[derive(Default)]
pub struct QuickBlur(pub Mutex<Option<Instant>>);

/// On Wayland the shortcut itself takes the focus away, so the window is already hidden when the
/// request to toggle it arrives. A toggle this soon after means "it was open".
const BLUR_GRACE: Duration = Duration::from_millis(400);

/// Focus can drop for a few milliseconds while the window is being put on screen.
const BLUR_SETTLE: Duration = Duration::from_millis(100);

/// The quick-open window goes away when something else takes the focus, and stays gone.
pub fn quick_focus(app: &AppHandle, focused: bool) {
    let Some(window) = app.get_webview_window("quick") else { return };
    // Hiding the window also reports lost focus, so only one still on screen counts.
    if !focused && !window.is_visible().unwrap_or(false) {
        return;
    }
    if let Ok(mut blur) = app.state::<QuickBlur>().0.lock() {
        *blur = (!focused).then(Instant::now);
    }
    if focused {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(BLUR_SETTLE);
        let _ = app.run_on_main_thread(move || {
            if !window.is_focused().unwrap_or(true) {
                let _ = window.hide();
            }
        });
    });
}

/// Whether the shortcut should leave the quick-open window hidden.
pub fn closes_quick(visible: bool, focused: bool, since_blur: Option<Duration>) -> bool {
    (visible && focused) || since_blur.is_some_and(|since| since < BLUR_GRACE)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

/// The same as the window's minimum in tauri.conf.json.
const SMALLEST: (u32, u32) = (720, 440);

fn parse_size(text: &str) -> Option<Size> {
    let mut parts = text.split_whitespace().map(|p| p.parse::<u32>().ok().filter(|n| *n <= 20_000));
    let (width, height, maximized) = (parts.next()??, parts.next()??, parts.next()??);
    (width > 0 && height > 0 && maximized <= 1 && parts.next().is_none())
        .then_some(Size { width, height, maximized: maximized == 1 })
}

/// No larger than the screen, no smaller than the window can be.
fn fit(size: Size, screen: Option<(u32, u32)>) -> Size {
    let (wide, high) = screen.unwrap_or((u32::MAX, u32::MAX));
    Size { width: size.width.min(wide).max(SMALLEST.0), height: size.height.min(high).max(SMALLEST.1), ..size }
}

#[derive(Default)]
pub struct WindowMemory(Mutex<Memory>);

#[derive(Default)]
struct Memory {
    size: Option<Size>,
    /// A look at the size is already on its way.
    waiting: bool,
}

fn memory_file() -> Option<PathBuf> {
    Some(default_db_path().ok()?.with_file_name("window"))
}

/// Makes the main window, at the size it had last time.
pub fn build_main(app: &AppHandle, visible: bool) -> tauri::Result<()> {
    let Some(config) = app.config().app.windows.iter().find(|w| w.label == "main") else {
        return Ok(());
    };
    let mut builder = tauri::WebviewWindowBuilder::from_config(app, config)?.visible(visible);
    let saved = memory_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| parse_size(&t));
    if let Some(saved) = saved {
        let screen = app
            .primary_monitor()
            .ok()
            .flatten()
            .or_else(|| app.available_monitors().ok()?.into_iter().next())
            .map(|m| {
                let size = m.work_area().size.to_logical::<u32>(m.scale_factor());
                (size.width, size.height)
            });
        let size = fit(saved, screen);
        builder = builder.inner_size(size.width.into(), size.height.into()).maximized(size.maximized);
        app.state::<WindowMemory>().0.lock().unwrap().size = Some(size);
    }
    builder.build()?;
    Ok(())
}

/// The main window's size and whether it is maximised, if it is on screen to be asked.
fn measure(app: &AppHandle) -> Option<(Option<(u32, u32)>, bool)> {
    let window = app.get_webview_window("main")?;
    if !window.is_visible().ok()? || window.is_minimized().ok()? {
        return None;
    }
    // GTK's own numbers: what the window library reports includes the frame on Wayland, so the
    // window would grow at every start.
    #[cfg(target_os = "linux")]
    let (size, maximized) = {
        use gtk::prelude::GtkWindowExt;
        let inner = window.gtk_window().ok()?;
        let (w, h) = inner.size();
        ((w.max(0) as u32, h.max(0) as u32), inner.is_maximized())
    };
    #[cfg(not(target_os = "linux"))]
    let (size, maximized) = {
        let s = window.inner_size().ok()?.to_logical::<u32>(window.scale_factor().ok()?);
        ((s.width, s.height), window.is_maximized().ok()?)
    };
    Some(((!maximized).then_some(size), maximized))
}

/// Writes down the main window's size now. Must run on the main thread.
pub fn remember_window(app: &AppHandle) {
    let measured = measure(app);
    let state = app.state::<WindowMemory>();
    let mut memory = state.0.lock().unwrap();
    memory.waiting = false;
    let Some((normal, maximized)) = measured else { return };
    // While maximised, the size to go back to stays as it was.
    let Some((width, height)) = normal.or_else(|| {
        memory.size.map(|s| (s.width, s.height)).or_else(|| {
            let config = app.config().app.windows.iter().find(|w| w.label == "main")?;
            Some((config.width as u32, config.height as u32))
        })
    }) else {
        return;
    };
    let size = Size { width, height, maximized };
    if memory.size != Some(size) {
        memory.size = Some(size);
        if let Some(file) = memory_file() {
            let _ = std::fs::write(file, format!("{width} {height} {}", u8::from(maximized)));
        }
    }
}

/// Looks at the size a second from now, once it has settled. Resizing sends a stream of changes.
pub fn remember_window_soon(app: &AppHandle) {
    let state = app.state::<WindowMemory>();
    if std::mem::replace(&mut state.0.lock().unwrap().waiting, true) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || remember_window(&handle));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn words_after_search_are_words() {
        let got = launch(&args(&["findling-app", "--search", "\"red", "car\"", "--quick", "--hidden", "-x", "--search"]));
        assert_eq!(got.search.as_deref(), Some("\"red car\" --quick --hidden -x --search"));
        assert!(!got.quick && !got.hidden && !got.provider);
        assert_eq!(launch(&args(&["findling-app", "--search", "--search-provider"])).search.as_deref(), Some("--search-provider"));
        assert!(!launch(&args(&["findling-app", "--search", "--search-provider"])).provider);
    }

    #[test]
    fn options_without_search_still_count() {
        assert_eq!(launch(&args(&["findling-app", "--quick"])), Launch { quick: true, ..Launch::default() });
        assert_eq!(launch(&args(&["findling-app", "--search"])).search.as_deref(), Some(""));
        assert_eq!(launch(&args(&["findling-app"])), Launch::default());
    }

    #[test]
    fn shortcut_does_not_reopen_what_it_just_closed() {
        let ms = |n| Some(Duration::from_millis(n));
        assert!(closes_quick(true, true, None));
        assert!(closes_quick(false, false, ms(50)));
        assert!(!closes_quick(false, false, None));
        assert!(!closes_quick(false, false, ms(900)));
        assert!(!closes_quick(true, false, None));
    }

    #[test]
    fn saved_size_is_checked_and_kept_on_screen() {
        assert_eq!(parse_size("900 600 1\n"), Some(Size { width: 900, height: 600, maximized: true }));
        for bad in ["", "900 600", "0 600 0", "-1 600 0", "900 600 2", "900 600 0 4", "999999 600 0", "a b c"] {
            assert_eq!(parse_size(bad), None, "{bad:?}");
        }
        let size = |width, height| Size { width, height, maximized: false };
        assert_eq!(fit(size(3000, 2000), Some((1920, 1040))), size(1920, 1040));
        assert_eq!(fit(size(100, 100), Some((1920, 1040))), size(720, 440));
        assert_eq!(fit(size(900, 600), Some((640, 400))), size(720, 440));
        assert_eq!(fit(size(900, 600), None), size(900, 600));
    }
}
