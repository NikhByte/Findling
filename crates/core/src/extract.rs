//! Turns one file into searchable text, line positions and a thumbnail.

use std::io::{Cursor, Read};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use image::{DynamicImage, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};

use crate::ocr::Ocr;

const TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt", "text", "log", "csv", "html", "htm", "json", "xml", "yml", "yaml", "toml", "ini", "js", "ts", "css", "py", "rs", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "sh", "bash", "sql", "jsx", "tsx", "vue", "lua", "pl", "r", "scala", "dart", "gradle", "cfg", "conf", "env", "eml"];
/// Text-like files that are mostly code or data, left out unless the user asks for them.
pub const CODE_EXTENSIONS: &[&str] = &["json", "html", "htm", "xml", "yml", "yaml", "toml", "ini", "js", "ts", "css", "py", "rs", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "sh", "bash", "sql", "jsx", "tsx", "vue", "lua", "pl", "r", "scala", "dart", "gradle", "cfg", "conf", "env"];
/// A folder holding one of these is a software project.
pub const PROJECT_MARKERS: &[&str] = &[
    ".git", "package.json", "Cargo.toml", "pyproject.toml", "go.mod", "pom.xml", "composer.json", "Gemfile",
    "requirements.txt", "build.gradle", "CMakeLists.txt",
];
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];
const MAX_PDF_PAGES: usize = 100;
/// A PDF page with less embedded text than this is treated as a scan.
const SCAN_THRESHOLD: usize = 40;
const THUMB_SIZE: u32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Pdf,
    Image,
}

pub fn is_code(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| CODE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Words in a file name that say it is a screen capture.
const SCREENSHOT_NAMES: &[&str] = &["screenshot", "screen shot", "screen_shot", "screen-shot", "screencap", "screen capture", "screen_capture"];

/// Formats a camera does not write, so a file in one of them was made by software: a screenshot, a scan, an export.
const MADE_BY_SOFTWARE: &[&str] = &["png", "webp", "bmp", "tif", "tiff"];

/// Whether a picture is a screenshot or other made-by-software image rather than a camera photo. A camera photo is
/// a JPEG (or HEIC) that is not named like a screenshot.
pub fn looks_like_screenshot(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    SCREENSHOT_NAMES.iter().any(|n| name.contains(n)) || MADE_BY_SOFTWARE.contains(&ext.as_str())
}

pub fn is_project(dir: &Path) -> bool {
    PROJECT_MARKERS.iter().any(|m| dir.join(m).exists())
}

impl Kind {
    pub fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if TEXT_EXTENSIONS.contains(&ext.as_str()) || crate::office::EXTENSIONS.contains(&ext.as_str()) {
            Some(Self::Text)
        } else if ext == "pdf" {
            Some(Self::Pdf)
        } else if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            Some(Self::Image)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Pdf => "pdf",
            Self::Image => "image",
        }
    }

    /// Documents are zipped and often hold pictures, so they get a larger limit than plain text.
    pub fn limit_for(self, path: &Path) -> u64 {
        if crate::office::is_office(path) {
            200 * 1024 * 1024
        } else {
            self.max_bytes()
        }
    }

    pub fn max_bytes(self) -> u64 {
        match self {
            Self::Text => 5 * 1024 * 1024,
            Self::Pdf => 100 * 1024 * 1024,
            Self::Image => 30 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextLine {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[derive(Debug, Default)]
pub struct Extracted {
    pub body: String,
    /// One entry per page for PDFs, a single one for images, none for text files.
    pub pages: Vec<Vec<TextLine>>,
    pub thumb: Option<Vec<u8>>,
}

pub fn extract(path: &Path, kind: Kind, ocr: Option<&Ocr>) -> Result<Extracted> {
    match kind {
        Kind::Text if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml")) => {
            Ok(Extracted { body: crate::mail::read(&std::fs::read(path)?), ..Extracted::default() })
        }
        Kind::Text if crate::office::is_office(path) => {
            Ok(Extracted { body: crate::office::read(path)?, ..Extracted::default() })
        }
        Kind::Text => Ok(Extracted {
            body: String::from_utf8_lossy(&std::fs::read(path)?).into_owned(),
            ..Extracted::default()
        }),
        Kind::Image => {
            // A camera photo can be 100 megapixels, and reading that whole takes minutes. Text in a photo is
            // still readable at a smaller size, and screenshots are never shrunk.
            let image = fit_for_reading(open_image(path)?);
            let lines = ocr.context("text recognition is not available")?.read(image.to_rgb8())?;
            let mut body = join(std::slice::from_ref(&lines));
            for code in qr_codes(&image) {
                body.push_str("\nQR code: ");
                body.push_str(&code);
            }
            Ok(Extracted {
                body,
                thumb: Some(thumbnail(&image)?),
                pages: vec![lines],
            })
        }
        Kind::Pdf => extract_pdf(path, ocr),
    }
}

/// A picture without its text: only the small picture is made, which is quick.
pub fn picture(path: &Path) -> Result<Extracted> {
    let image = open_image(path)?;
    Ok(Extracted { body: String::new(), pages: vec![Vec::new()], thumb: Some(thumbnail(&image)?) })
}

/// Decodes by content, so a wrongly named file still opens. Limits guard against huge images.
fn open_image(path: &Path) -> Result<DynamicImage> {
    Ok(ImageReader::open(path)?.with_guessed_format()?.decode()?)
}

/// The shorter side is never more than this when a picture is read for text.
const READ_SHORT_SIDE: u32 = 2400;

/// Shrinks very large pictures (camera photos) before text recognition. Pictures whose shorter side is
/// 2400 pixels or less, which covers screenshots and scans, are returned as they are.
pub fn fit_for_reading(image: DynamicImage) -> DynamicImage {
    let short = image.width().min(image.height());
    if short <= READ_SHORT_SIDE {
        return image;
    }
    let scale = READ_SHORT_SIDE as f64 / short as f64;
    let (w, h) = (((image.width() as f64 * scale) as u32).max(1), ((image.height() as f64 * scale) as u32).max(1));
    image.thumbnail(w, h)
}

/// Whatever QR codes the picture holds, as text.
fn qr_codes(image: &DynamicImage) -> Vec<String> {
    let mut prepared = rqrr::PreparedImage::prepare(image.to_luma8());
    prepared
        .detect_grids()
        .iter()
        .filter_map(|grid| grid.decode().ok())
        .map(|(_, content)| content)
        .collect()
}

fn thumbnail(image: &DynamicImage) -> Result<Vec<u8>> {
    let small = image.thumbnail(THUMB_SIZE, THUMB_SIZE).to_rgb8();
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, ImageFormat::Jpeg)?;
    Ok(out.into_inner())
}

fn join(pages: &[Vec<TextLine>]) -> String {
    pages
        .iter()
        .flatten()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs a program to its end and keeps what it wrote. It is stopped when the file being read on this thread is
/// given up on; left running, it would hold up every file after it.
pub(crate) fn run(command: &mut Command, missing: &'static str) -> Result<Output> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context(missing)?;
    // Read while it runs, or a program with much to say would wait forever for room.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if crate::ocr::cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("reading took too long");
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    };
    Ok(Output { status, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() })
}

fn extract_pdf(path: &Path, ocr: Option<&Ocr>) -> Result<Extracted> {
    let output = run(
        Command::new("pdftotext").args(["-bbox-layout", "-enc", "UTF-8", "-l", &MAX_PDF_PAGES.to_string()]).arg(path).arg("-"),
        "pdftotext is not installed (package poppler-utils)",
    )?;
    if !output.status.success() {
        bail!("cannot read PDF: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let mut pages = parse_bbox(&String::from_utf8_lossy(&output.stdout));
    let mut thumb = None;
    for (i, lines) in pages.iter_mut().enumerate() {
        if crate::ocr::cancelled() {
            bail!("reading took too long");
        }
        let scanned = lines.iter().map(|l| l.text.len()).sum::<usize>() < SCAN_THRESHOLD;
        if i == 0 {
            thumb = Some(thumbnail(&DynamicImage::ImageRgb8(render_page(path, 1, 40)?.to_rgb8()))?);
        }
        if let (true, Some(ocr)) = (scanned, ocr) {
            let read = ocr.read(render_page(path, i + 1, 150)?.to_rgb8())?;
            if !read.is_empty() {
                *lines = read;
            }
        }
    }
    Ok(Extracted { body: join(&pages), pages, thumb })
}

/// Draws one PDF page (counted from 1) to an image.
pub fn render_page(path: &Path, page: usize, dpi: u32) -> Result<DynamicImage> {
    let dir = tempfile::tempdir()?;
    let prefix = dir.path().join("page");
    let number = page.to_string();
    let output = run(
        Command::new("pdftoppm")
            .args(["-png", "-singlefile", "-r", &dpi.to_string(), "-f", &number, "-l", &number])
            // Keeps an oversized page from filling memory.
            .args(["-scale-to", &(dpi * 14).to_string()])
            .arg(path)
            .arg(&prefix),
        "pdftoppm is not installed (package poppler-utils)",
    )?;
    if !output.status.success() {
        bail!("cannot draw page {page}");
    }
    open_image(&prefix.with_extension("png"))
}

/// Reads the XHTML written by `pdftotext -bbox-layout`, one tag per source line.
fn parse_bbox(xml: &str) -> Vec<Vec<TextLine>> {
    let mut pages: Vec<Vec<TextLine>> = Vec::new();
    let (mut width, mut height) = (1.0, 1.0);
    let mut current: Option<TextLine> = None;
    for raw in xml.lines().map(str::trim) {
        if raw.starts_with("<page ") {
            width = attribute(raw, "width").unwrap_or(1.0).max(1.0);
            height = attribute(raw, "height").unwrap_or(1.0).max(1.0);
            pages.push(Vec::new());
        } else if raw.starts_with("<line ") {
            let at = |name, size| attribute(raw, name).map_or(0.0, |v| v / size);
            current = Some(TextLine {
                text: String::new(),
                x0: at("xMin", width),
                y0: at("yMin", height),
                x1: at("xMax", width),
                y1: at("yMax", height),
            });
        } else if raw.starts_with("<word ") {
            let word = raw.split_once('>').and_then(|(_, rest)| rest.rsplit_once('<'));
            if let (Some(line), Some((word, _))) = (current.as_mut(), word) {
                if !line.text.is_empty() {
                    line.text.push(' ');
                }
                line.text.push_str(&unescape(word));
            }
        } else if raw.starts_with("</line>") {
            if let (Some(page), Some(line)) = (pages.last_mut(), current.take()) {
                page.push(line);
            }
        }
    }
    pages
}

fn attribute(tag: &str, name: &str) -> Option<f32> {
    let rest = &tag[tag.find(&format!("{name}=\""))? + name.len() + 2..];
    rest[..rest.find('"')?].parse().ok()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}
