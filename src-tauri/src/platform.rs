//! The few things that differ between Linux, macOS and Windows: opening files, the clipboard,
//! start at sign-in, process priority and battery state.

use std::path::{Path, PathBuf};
use std::process::Command;

type Reply<T> = Result<T, String>;

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Starts a program and reaps it in the background, so it does not linger as a zombie.
fn launch(mut command: Command) -> Reply<()> {
    let mut child = command.spawn().map_err(fail)?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Opens a file or folder with whatever the desktop uses for it.
pub fn open(target: &Path) -> Reply<()> {
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = Command::new("explorer");
        // Explorer opens files with their default program, and does not return a useful exit code.
        c.arg(target);
        return launch(c);
    };
    #[cfg(not(target_os = "windows"))]
    {
        command.arg(target);
        launch(command)
    }
}

/// Shows a file in its folder, selected where the desktop can do that.
pub fn reveal(file: &Path) -> Reply<()> {
    #[cfg(target_os = "macos")]
    {
        let mut c = Command::new("open");
        c.arg("-R").arg(file);
        return launch(c);
    }
    #[cfg(target_os = "windows")]
    {
        let mut c = Command::new("explorer");
        c.arg(format!("/select,{}", file.display()));
        return launch(c);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    match file.parent() {
        Some(parent) => open(parent),
        None => open(file),
    }
}

/// Makes background work yield to the rest of the desktop.
pub fn lower_priority() {
    #[cfg(unix)]
    unsafe {
        libc::nice(10);
    }
}

/// Bytes of free room on the disk that holds `path`, if it can be told.
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::ffi::CString::new(path.parent().unwrap_or(path).as_os_str().as_bytes()).ok()?;
        let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `dir` is a valid C string and `stats` is a zeroed statvfs the call fills in.
        (unsafe { libc::statvfs(dir.as_ptr(), &mut stats) } == 0).then(|| stats.f_bavail as u64 * stats.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Memory this program holds right now, in megabytes. Zero where it cannot be told.
pub fn memory_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let pages = std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok()))
            .unwrap_or(0);
        // SAFETY: sysconf only reads a system constant.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
        pages * page / 1_048_576
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Asks the allocator to hand memory it no longer uses back to the system.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only returns free memory; it does not touch memory in use.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// The hottest reading of the processor's own sensor in °C. `None` where it cannot be told.
pub fn cpu_temp() -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let sensors = std::fs::read_dir("/sys/class/hwmon").ok()?.flatten().filter(|s| {
            std::fs::read_to_string(s.path().join("name")).is_ok_and(|n| ["k10temp", "zenpower", "coretemp"].contains(&n.trim()))
        });
        sensors
            .flat_map(|s| std::fs::read_dir(s.path()).into_iter().flatten().flatten())
            .filter(|f| f.file_name().to_str().is_some_and(|n| n.starts_with("temp") && n.ends_with("_input")))
            .filter_map(|f| std::fs::read_to_string(f.path()).ok()?.trim().parse::<f64>().ok())
            .map(|milli| milli / 1000.0)
            .reduce(f64::max)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// (busy, total) processor time of all cores since start-up; two readings give the load between them.
pub fn cpu_times() -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let fields: Vec<u64> = stat.lines().next()?.split_whitespace().skip(1).take(8).filter_map(|f| f.parse().ok()).collect();
        let total: u64 = fields.iter().sum();
        // The fourth and fifth fields are time spent idle and waiting for the disk.
        Some((total - fields.get(3)? - fields.get(4)?, total))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// True while a laptop battery is being drained.
pub fn on_battery() -> bool {
    #[cfg(target_os = "linux")]
    {
        // Only the computer's own battery counts. USB ports and wireless mice also list themselves here, and a
        // USB-C port can say "Discharging" while the charger is plugged in.
        let supplies: Vec<_> = std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten().collect();
        let read = |supply: &std::fs::DirEntry, name: &str| std::fs::read_to_string(supply.path().join(name)).map(|s| s.trim().to_owned()).unwrap_or_default();
        let plugged = supplies.iter().any(|s| read(s, "type") == "Mains" && read(s, "online") == "1");
        let draining = supplies
            .iter()
            .any(|s| read(s, "type") == "Battery" && read(s, "scope") != "Device" && read(s, "status") == "Discharging");
        draining && !plugged
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("pmset")
            .args(["-g", "batt"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("Battery Power"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

/// Puts a picture on the clipboard. `rgba` is width * height * 4 bytes.
pub fn copy_image(app: &tauri::AppHandle, rgba: Vec<u8>, width: usize, height: usize) -> Reply<()> {
    #[cfg(target_os = "linux")]
    {
        use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
        // The clipboard belongs to the window's thread.
        app.run_on_main_thread(move || {
            let pixels = Pixbuf::from_mut_slice(rgba, Colorspace::Rgb, true, 8, width as i32, height as i32, width as i32 * 4);
            let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
            clipboard.set_image(&pixels);
            clipboard.store();
        })
        .map_err(fail)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        let image = arboard::ImageData { width, height, bytes: rgba.into() };
        arboard::Clipboard::new().and_then(|mut c| c.set_image(image)).map_err(fail)
    }
}

/// Puts files on the clipboard so a file manager can paste them. Files that are gone are left out;
/// returns how many were copied.
pub fn copy_files(app: &tauri::AppHandle, paths: Vec<PathBuf>) -> Reply<usize> {
    let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
    if paths.is_empty() {
        return Err("those files are no longer there".into());
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::{TargetEntry, TargetFlags};
        let uris: Vec<String> = paths
            .iter()
            .map(|p| format!("file://{}", p.to_string_lossy().split('/').map(|part| urlencoding(part)).collect::<Vec<_>>().join("/")))
            .collect();
        let plain = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
        let count = paths.len();
        app.run_on_main_thread(move || {
            let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
            // GNOME Files, Nemo and Caja read the first; most other programs read the uri list.
            let targets = [
                TargetEntry::new("x-special/gnome-copied-files", TargetFlags::empty(), 1),
                TargetEntry::new("text/uri-list", TargetFlags::empty(), 2),
                TargetEntry::new("text/plain;charset=utf-8", TargetFlags::empty(), 3),
            ];
            clipboard.set_with_data(&targets, move |_, data, info| match info {
                1 => data.set(&data.target(), 8, format!("copy\n{}", uris.join("\n")).as_bytes()),
                2 => {
                    let list: Vec<&str> = uris.iter().map(String::as_str).collect();
                    data.set_uris(&list);
                }
                _ => {
                    data.set_text(&plain);
                }
            });
        })
        .map_err(fail)?;
        Ok(count)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Err("Copying files is not built for this system yet. Use Copy paths.".into())
    }
}

/// Files and folders on the clipboard, as a file manager puts them there when something is copied. Empty when the
/// clipboard holds something else, such as text.
pub fn clipboard_files(app: &tauri::AppHandle) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let (tx, rx) = std::sync::mpsc::channel();
        let asked = app.run_on_main_thread(move || {
            let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
            let uris: Vec<String> = clipboard.wait_for_uris().into_iter().map(|u| u.to_string()).collect();
            let _ = tx.send(uris);
        });
        if asked.is_err() {
            return Vec::new();
        }
        rx.recv_timeout(std::time::Duration::from_secs(3))
            .unwrap_or_default()
            .iter()
            .filter_map(|uri| gtk::gio::prelude::FileExt::path(&gtk::gio::File::for_uri(uri)))
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
fn urlencoding(part: &str) -> String {
    part.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn exe() -> Reply<PathBuf> {
    std::env::current_exe().map_err(fail)
}

#[cfg(target_os = "linux")]
fn autostart_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("autostart").join("findling.desktop"))
}

#[cfg(target_os = "macos")]
fn autostart_file() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents/app.findling.plist"))
}

pub fn autostart_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        Command::new("reg")
            .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Findling"])
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        autostart_file().is_some_and(|f| f.is_file())
    }
}

/// Starts Findling hidden in the tray when the user signs in.
pub fn set_autostart(on: bool) -> Reply<()> {
    #[cfg(target_os = "windows")]
    {
        const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let mut c = Command::new("reg");
        if on {
            c.args(["add", KEY, "/v", "Findling", "/t", "REG_SZ", "/f", "/d"]).arg(format!("\"{}\" --hidden", exe()?.display()));
        } else {
            c.args(["delete", KEY, "/v", "Findling", "/f"]);
        }
        let output = c.output().map_err(fail)?;
        // Deleting a value that is not there is fine.
        return if output.status.success() || !on { Ok(()) } else { Err("could not change the start-up setting".into()) };
    }
    #[cfg(not(target_os = "windows"))]
    {
        let file = autostart_file().ok_or("no configuration folder")?;
        if !on {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(fail(e)),
                _ => Ok(()),
            };
        }
        let exe = exe()?;
        #[cfg(target_os = "linux")]
        let entry = format!("[Desktop Entry]\nType=Application\nName=Findling\nExec=\"{}\" --hidden\nTerminal=false\n", exe.display());
        #[cfg(target_os = "macos")]
        let entry = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>app.findling</string>\n\
             <key>ProgramArguments</key><array><string>{}</string><string>--hidden</string></array>\n\
             <key>RunAtLoad</key><true/>\n</dict></plist>\n",
            exe.display()
        );
        std::fs::create_dir_all(file.parent().ok_or("no configuration folder")?).map_err(fail)?;
        std::fs::write(file, entry).map_err(fail)
    }
}
