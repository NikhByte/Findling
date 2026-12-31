//! Turns one file into searchable text, line positions and a thumbnail.

use std::cell::RefCell;
use std::io::{Cursor, Read};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use image::{DynamicImage, ImageFormat, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};

use crate::ocr::Ocr;

const TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt", "text", "log", "csv", "html", "htm", "json", "xml", "yml", "yaml", "toml", "ini", "js", "ts", "css", "py", "rs", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "sh", "bash", "sql", "jsx", "tsx", "vue", "lua", "pl", "r", "scala", "dart", "gradle", "cfg", "conf", "env", "eml"];
/// Text-like files that are mostly code or data, left out unless the user asks for them.
pub const CODE_EXTENSIONS: &[&str] = &["json", "html", "htm", "xml", "yml", "yaml", "toml", "ini", "js", "ts", "css", "py", "rs", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "swift", "sh", "bash", "sql", "jsx", "tsx", "vue", "lua", "pl", "r", "scala", "dart", "gradle", "cfg", "conf", "env"];
/// A folder holding one of these may be a software project; `folders` looks at what else is in it.
pub const PROJECT_MARKERS: &[&str] = &[
    ".git", "package.json", "Cargo.toml", "pyproject.toml", "go.mod", "pom.xml", "composer.json", "Gemfile",
    "requirements.txt", "build.gradle", "CMakeLists.txt",
];
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];
const MAX_PDF_PAGES: usize = 100;
/// A PDF page with less embedded text than this is treated as a scan.
const SCAN_THRESHOLD: usize = 40;
/// A page with more text than this, or with lines covering more of it than `SPARSE_COVER`, has been typed. Below
/// both, it may be a scan with a typed header, footer or stamp, if a picture fills at least `PICTURE_COVER` of it.
const SPARSE_CHARS: usize = 500;
const SPARSE_COVER: f32 = 0.2;
const PICTURE_COVER: f32 = 0.5;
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

/// What a reader passes on besides its result, so that it is not lost when the file takes too long.
#[derive(Debug, Default)]
pub struct Handover {
    /// The pages as far as they are read, and the small picture. The text is put together when it is taken.
    pub so_far: Option<Extracted>,
    /// A scanned page was left unread, because text recognition is not there.
    pub unread_scan: bool,
}

impl Handover {
    pub fn take(&mut self) -> Option<Extracted> {
        self.so_far.take().map(|mut read| {
            read.body = join(&read.pages);
            read
        })
    }
}

thread_local! {
    static HANDOVER: RefCell<Option<Arc<Mutex<Handover>>>> = const { RefCell::new(None) };
}

/// Ties the place for unfinished work to the current thread.
pub fn hand_over_to(place: Arc<Mutex<Handover>>) {
    HANDOVER.with(|h| *h.borrow_mut() = Some(place));
}

pub(crate) fn hand_over(change: impl FnOnce(&mut Handover)) {
    HANDOVER.with(|h| {
        if let Some(place) = h.borrow().as_ref() {
            change(&mut place.lock().unwrap_or_else(PoisonError::into_inner));
        }
    });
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
        Kind::Pdf => extract_pdf(path, ocr.map(|ocr| move |page| ocr.read(page))),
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

/// `read` is text recognition, when there is any.
fn extract_pdf(path: &Path, read: Option<impl Fn(RgbImage) -> Result<Vec<TextLine>>>) -> Result<Extracted> {
    let output = run(
        Command::new("pdftotext").args(["-bbox-layout", "-enc", "UTF-8", "-l", &MAX_PDF_PAGES.to_string()]).arg(path).arg("-"),
        "pdftotext is not installed (package poppler-utils)",
    )?;
    if !output.status.success() {
        bail!("cannot read PDF: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let (mut pages, sizes) = parse_bbox(&String::from_utf8_lossy(&output.stdout));
    let mut thumb = None;
    // How much of each page its pictures fill. Asked once, and only if some page has a little text.
    let mut pictures: Option<Vec<f32>> = None;
    // A page that cannot be drawn or recognised loses only itself.
    let mut lost = false;
    // The typed text of every page is known now, long before the scanned ones are recognised.
    hand_over(|h| h.so_far = Some(Extracted { pages: pages.clone(), ..Extracted::default() }));
    for (i, lines) in pages.iter_mut().enumerate() {
        if crate::ocr::cancelled() {
            bail!("reading took too long");
        }
        if i == 0 {
            thumb = render_page(path, 1, 40).and_then(|page| thumbnail(&DynamicImage::ImageRgb8(page.to_rgb8()))).ok();
            lost |= thumb.is_none();
            hand_over(|h| {
                if let Some(so_far) = &mut h.so_far {
                    so_far.thumb.clone_from(&thumb);
                }
            });
        }
        let scanned = lines.iter().map(|l| l.text.len()).sum::<usize>() < SCAN_THRESHOLD;
        if !scanned && !(little_text(lines) && pictures.get_or_insert_with(|| picture_cover(path, &sizes))[i] >= PICTURE_COVER) {
            continue;
        }
        let Some(read) = &read else {
            hand_over(|h| h.unread_scan = true);
            continue;
        };
        let found = render_page(path, i + 1, 150).and_then(|page| read(page.to_rgb8())).unwrap_or_else(|_| {
            lost = true;
            Vec::new()
        });
        if !found.is_empty() {
            if scanned {
                *lines = found;
            } else {
                add_read(lines, found);
            }
            hand_over(|h| {
                if let Some(page) = h.so_far.as_mut().and_then(|s| s.pages.get_mut(i)) {
                    page.clone_from(lines);
                }
            });
        }
    }
    let body = join(&pages);
    if lost && body.trim().is_empty() {
        bail!("cannot read PDF: no page of it can be read");
    }
    Ok(Extracted { body, pages, thumb })
}

/// Little enough text that the page may still be mostly a picture of text.
fn little_text(lines: &[TextLine]) -> bool {
    let chars: usize = lines.iter().map(|l| l.text.len()).sum();
    let cover: f32 = lines.iter().map(|l| (l.x1 - l.x0).max(0.0) * (l.y1 - l.y0).max(0.0)).sum();
    chars < SPARSE_CHARS && cover < SPARSE_COVER
}

/// The part of each page filled by pictures, given the page sizes in points. All zero if it cannot be told,
/// which leaves such pages as they are.
fn picture_cover(path: &Path, sizes: &[(f32, f32)]) -> Vec<f32> {
    let listed = run(
        Command::new("pdfimages").args(["-list", "-l", &MAX_PDF_PAGES.to_string()]).arg(path),
        "pdfimages is not installed (package poppler-utils)",
    );
    match listed {
        Ok(output) if output.status.success() => parse_images(&String::from_utf8_lossy(&output.stdout), sizes),
        _ => vec![0.0; sizes.len()],
    }
}

/// Reads the table written by `pdfimages -list`: page, number, type, width, height, ... x-ppi, y-ppi, size, ratio.
fn parse_images(list: &str, sizes: &[(f32, f32)]) -> Vec<f32> {
    // (page, is a stencil, part of the page, pixel size and bytes, which tell copies of one picture apart)
    let found: Vec<(usize, bool, f32, [&str; 3])> = list
        .lines()
        .filter_map(|line| {
            let c: Vec<&str> = line.split_whitespace().collect();
            let n = c.len();
            // Soft and hard masks only shape another picture.
            if n < 14 || !matches!(c[2], "image" | "stencil") {
                return None;
            }
            let page = c[0].parse::<usize>().ok()?.checked_sub(1)?;
            let number = |s: &str| s.parse::<f32>().ok().filter(|v| *v > 0.0);
            let (width, height) = (number(c[3])? * 72.0 / number(c[n - 4])?, number(c[4])? * 72.0 / number(c[n - 3])?);
            let (page_width, page_height) = *sizes.get(page)?;
            Some((page, c[2] == "stencil", width * height / (page_width * page_height), [c[3], c[4], c[n - 2]]))
        })
        .collect();
    // The same page-sized picture on several pages is a background or letterhead, not a scan of each of them.
    let repeated = |one: &(usize, bool, f32, [&str; 3])| {
        one.2 >= PICTURE_COVER && found.iter().any(|other| other.0 != one.0 && other.3 == one.3)
    };
    // A scan may be cut into strips, so they are added up. Black and white scans are sometimes drawn as
    // stencils, which also lie over ordinary pictures, so the two are not added to each other.
    let mut cover = vec![[0.0f32; 2]; sizes.len()];
    for one in found.iter().filter(|one| !repeated(one)) {
        cover[one.0][usize::from(one.1)] += one.2;
    }
    cover.into_iter().map(|[pictures, stencils]| pictures.max(stencils)).collect()
}

/// Adds the recognised lines to the typed ones, leaving out those that only read the typed text again.
fn add_read(lines: &mut Vec<TextLine>, found: Vec<TextLine>) {
    let typed = std::mem::take(lines);
    let mut new: Vec<TextLine> = found.into_iter().filter(|f| !typed.iter().any(|t| repeats(f, t))).collect();
    // The recognised lines keep their order; each typed one goes in above the first line below it.
    for line in typed {
        let at = new.iter().position(|n| n.y0 > line.y0).unwrap_or(new.len());
        new.insert(at, line);
    }
    *lines = new;
}

/// Whether a recognised line lies on a typed one and says the same, allowing for a few misread letters.
fn repeats(read: &TextLine, typed: &TextLine) -> bool {
    let width = read.x1.min(typed.x1) - read.x0.max(typed.x0);
    let height = read.y1.min(typed.y1) - read.y0.max(typed.y0);
    if width <= 0.0 || height < (read.y1 - read.y0).min(typed.y1 - typed.y0) * 0.5 {
        return false;
    }
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<Vec<_>>();
    let (read, typed) = (letters(&read.text), letters(&typed.text));
    if read.len() < 2 {
        return read.iter().all(|c| typed.contains(c));
    }
    let same = read.windows(2).filter(|pair| typed.windows(2).any(|other| other == *pair)).count();
    same * 10 >= (read.len() - 1) * 6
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

/// Reads the XHTML written by `pdftotext -bbox-layout`, one tag per source line. Gives each page's lines, placed as
/// fractions of the page, and its size in points.
fn parse_bbox(xml: &str) -> (Vec<Vec<TextLine>>, Vec<(f32, f32)>) {
    let mut pages: Vec<Vec<TextLine>> = Vec::new();
    let mut sizes = Vec::new();
    let (mut width, mut height) = (1.0, 1.0);
    let mut current: Option<TextLine> = None;
    for raw in xml.lines().map(str::trim) {
        if raw.starts_with("<page ") {
            width = attribute(raw, "width").unwrap_or(1.0).max(1.0);
            height = attribute(raw, "height").unwrap_or(1.0).max(1.0);
            pages.push(Vec::new());
            sizes.push((width, height));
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
    (pages, sizes)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A PDF of A4-like pages. Each has lines of typed text at the given heights, and may show a grey picture,
    /// `strips` rows of it, filling `fill` of the page height. `shared` pictures are one object used by all pages.
    fn pdf(pages: &[&[(&str, u32)]], fill: f32, strips: u32, shared: bool) -> Vec<u8> {
        let mut objects: Vec<Vec<u8>> = vec![Vec::new(), Vec::new(), b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()];
        let stream = |head: String, data: &[u8]| {
            let mut object = format!("<< {head} /Length {} >>\nstream\n", data.len()).into_bytes();
            object.extend_from_slice(data);
            object.extend_from_slice(b"\nendstream");
            object
        };
        let mut kids = String::new();
        let mut first_picture = None;
        for (number, lines) in pages.iter().enumerate() {
            let mut content = String::new();
            let mut names = String::new();
            for strip in 0..if fill > 0.0 { strips } else { 0 } {
                let id = match (shared, first_picture) {
                    (true, Some(first)) => first + strip as usize,
                    _ => {
                        let (w, h) = (612, (792.0 * fill / strips as f32) as u32);
                        // Different on each page, unless shared.
                        let grey = vec![200 + (number as u8 * 7 + strip as u8) % 50; (w * h) as usize];
                        objects.push(stream(
                            format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8"),
                            &grey,
                        ));
                        objects.len()
                    }
                };
                if strip == 0 {
                    first_picture.get_or_insert(id);
                }
                let h = 792.0 * fill / strips as f32;
                content.push_str(&format!("q 612 0 0 {h} 0 {} cm /I{strip} Do Q\n", h * strip as f32));
                names.push_str(&format!("/I{strip} {id} 0 R "));
            }
            for (text, y) in *lines {
                content.push_str(&format!("BT /F1 12 Tf 72 {y} Td ({text}) Tj ET\n"));
            }
            objects.push(stream(String::new(), content.as_bytes()));
            let content = objects.len();
            objects.push(
                format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R /Resources << /Font << /F1 3 0 R >> /XObject << {names}>> >> >>")
                    .into_bytes(),
            );
            kids.push_str(&format!("{} 0 R ", objects.len()));
        }
        objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
        objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()).into_bytes();
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n", i + 1).bytes());
            pdf.extend_from_slice(object);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF", objects.len() + 1).bytes());
        pdf
    }

    /// Reads a made PDF with a stand-in for text recognition that "sees" the given lines on every page.
    /// Returns the text and how many pages were recognised.
    fn read(pdf: &[u8], seen: &[TextLine]) -> (Extracted, usize) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        std::fs::write(&path, pdf).unwrap();
        let times = Cell::new(0);
        let found = extract_pdf(
            &path,
            Some(|_| {
                times.set(times.get() + 1);
                Ok(seen.to_vec())
            }),
        )
        .unwrap();
        (found, times.get())
    }

    fn line(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> TextLine {
        TextLine { text: text.to_owned(), x0, y0, x1, y1 }
    }

    const HEADER: &[(&str, u32)] = &[("Signed digitally Envelope ID 4F2A-9981-BC07", 760)];

    #[test]
    fn a_scan_with_a_typed_header_is_read_and_the_header_is_not_doubled() {
        // The header as recognition sees it, with two misread letters, and the scanned words under it.
        let seen = [
            line("Signed digita11y Envelope ID 4F2A-9981-BC07", 0.118, 0.028, 0.55, 0.044),
            line("Total amount due 1,240.00", 0.1, 0.4, 0.6, 0.42),
        ];
        for strips in [1, 8] {
            let (found, times) = read(&pdf(&[HEADER], 1.0, strips, false), &seen);
            assert_eq!(times, 1, "{strips} strips");
            assert_eq!(found.body, "Signed digitally Envelope ID 4F2A-9981-BC07\nTotal amount due 1,240.00", "{strips} strips");
        }
    }

    #[test]
    fn typed_pages_are_not_recognised() {
        let title: &[(&str, u32)] = &[("Annual report of the gardening club, 2025", 500)];
        // No picture, a small one, and the same background behind every slide.
        assert_eq!(read(&pdf(&[title], 0.0, 1, false), &[]).1, 0);
        assert_eq!(read(&pdf(&[title], 0.3, 1, false), &[]).1, 0);
        assert_eq!(read(&pdf(&[title, title, title], 1.0, 1, true), &[]).1, 0);
        // A full page of text over a picture.
        let long: Vec<(&str, u32)> = (0..12).map(|i| ("a fairly long line of ordinary typed text on this page", 100 + i * 40)).collect();
        assert_eq!(read(&pdf(&[&long], 1.0, 1, false), &[]).1, 0);
    }

    #[test]
    fn masks_do_not_count_and_the_same_words_elsewhere_are_kept() {
        let list = "page num type width height color comp bpc enc interp object ID x-ppi y-ppi size ratio\n\
             1 0 image 300 300 rgb 3 8 image no 7 0 72 72 10K 5%\n\
             1 1 smask 612 792 gray 1 8 image no 8 0 72 72 1K 1%\n\
             2 2 stencil 2550 3300 - 1 1 ccitt no [inline] 300 300 20K 2%\n";
        let cover = parse_images(list, &[(612.0, 792.0), (612.0, 792.0)]);
        assert!(cover[0] < 0.2 && cover[1] > 0.99, "{cover:?}");
        assert!(!repeats(&line("Total due", 0.1, 0.5, 0.3, 0.52), &line("Total due", 0.1, 0.1, 0.3, 0.12)));
        assert!(!repeats(&line("Account statement", 0.1, 0.1, 0.5, 0.12), &line("CONFIDENTIAL", 0.1, 0.1, 0.5, 0.12)));
    }
}
