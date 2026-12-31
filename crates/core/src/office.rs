//! Text from Word, Excel, PowerPoint, OpenDocument and EPUB files. All of them are zip files of XML.

use std::io::Read;
use std::path::Path;

use anyhow::{bail, Context, Result};
use zip::ZipArchive;

pub const EXTENSIONS: &[&str] = &["docx", "xlsx", "pptx", "odt", "ods", "odp", "epub"];
/// One part of a document is never read past this size, whatever the file claims.
const MAX_PART: u64 = 64 * 1024 * 1024;
/// All parts together are unpacked no further than this, or a small crafted file could fill memory.
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
/// A whole document's text is cut here, like a plain text file.
const MAX_TEXT: usize = 5 * 1024 * 1024;

pub fn is_office(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn read(path: &Path) -> Result<String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let mut zip = ZipArchive::new(std::fs::File::open(path)?).context("not a readable document")?;
    let mut names: Vec<String> = zip.file_names().filter_map(Result::ok).map(|n| n.into_owned()).collect();
    names.sort_by_key(|n| natural(n));
    let mut out = String::new();
    let mut budget = Budget { left: MAX_UNPACKED, read: 0, lost: 0 };
    let mut part = |zip: &mut ZipArchive<std::fs::File>, name: &str, rules: &Rules, out: &mut String| {
        if let Some(xml) = budget.xml_of(zip, name, out.len()) {
            text_of(&xml, rules, out);
        }
    };
    match ext.as_str() {
        "docx" => {
            for name in names.iter().filter(|n| {
                n.starts_with("word/") && ["document", "header", "footer", "footnotes", "endnotes"].iter().any(|p| n.starts_with(&format!("word/{p}"))) && n.ends_with(".xml")
            }) {
                part(&mut zip, name, &Rules { only: Some(&["w:t"]), breaks: &["w:p"], spaces: &["w:tab"], gaps: &[], lines: &["w:br"] }, &mut out);
            }
        }
        "xlsx" => {
            // A cell holds only the number of its text in this list, so the list is read first.
            let mut strings = Strings::default();
            if names.iter().any(|n| n == "xl/sharedStrings.xml") {
                if let Some(xml) = budget.xml_of(&mut zip, "xl/sharedStrings.xml", 0) {
                    strings.read(&xml);
                }
            }
            for name in names.iter().filter(|n| n.starts_with("xl/worksheets/") && n.ends_with(".xml")) {
                if let Some(xml) = budget.xml_of(&mut zip, name, out.len()) {
                    cells_of(&xml, &mut strings, &mut out);
                }
            }
            // What no cell points at is still in the file.
            for i in 0..strings.ends.len() {
                if !strings.used[i] && out.len() < MAX_TEXT {
                    out.push_str(strings.get(i));
                    out.push('\n');
                }
            }
        }
        "pptx" => {
            for name in names.iter().filter(|n| {
                (n.starts_with("ppt/slides/slide") || n.starts_with("ppt/notesSlides/notesSlide")) && n.ends_with(".xml")
            }) {
                part(&mut zip, name, &Rules { only: Some(&["a:t"]), breaks: &["a:p"], spaces: &[], gaps: &[], lines: &["a:br"] }, &mut out);
            }
        }
        "odt" | "ods" | "odp" => {
            part(
                &mut zip,
                "content.xml",
                &Rules { only: None, breaks: &["text:p", "text:h", "table:table-row"], spaces: &["text:s", "text:tab"], gaps: &[], lines: &["text:line-break"] },
                &mut out,
            );
        }
        "epub" => {
            for name in names.iter().filter(|n| [".xhtml", ".html", ".htm"].iter().any(|e| n.to_ascii_lowercase().ends_with(e))) {
                part(
                    &mut zip,
                    name,
                    &Rules { only: None, breaks: &["p", "div", "h1", "h2", "h3", "h4", "li", "tr"], spaces: &[], gaps: &[], lines: &["br"] },
                    &mut out,
                );
            }
        }
        _ => bail!("not a document type"),
    }
    if crate::ocr::cancelled() {
        bail!("reading took too long");
    }
    // One damaged part loses only itself, but a document with nothing readable is unreadable.
    if budget.read == 0 && budget.lost > 0 {
        bail!("not a readable document");
    }
    out.truncate(floor(&out, MAX_TEXT));
    Ok(out)
}

/// What may still be unpacked from a document, and how its parts fared.
struct Budget {
    left: u64,
    read: usize,
    lost: usize,
}

impl Budget {
    /// One part, unpacked. None if it cannot be read, or once there is all the text that is kept, or nothing left
    /// to unpack.
    fn xml_of(&mut self, zip: &mut ZipArchive<std::fs::File>, name: &str, kept: usize) -> Option<String> {
        if self.left == 0 || kept >= MAX_TEXT || crate::ocr::cancelled() {
            return None;
        }
        let limit = MAX_PART.min(self.left);
        let mut unpack = || -> Result<Vec<u8>> {
            let part = zip.by_name(name)?;
            // Room for all of it at once, or growing would take twice as much.
            let mut bytes = Vec::with_capacity(part.size().min(limit) as usize + 1);
            part.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        match unpack() {
            Ok(bytes) => {
                self.left -= bytes.len() as u64;
                self.read += 1;
                Some(text_in(bytes))
            }
            Err(_) => {
                self.lost += 1;
                None
            }
        }
    }
}

/// A part as text, in the encoding it declares where that is one we know. Bad bytes lose only their letter.
fn text_in(bytes: Vec<u8>) -> String {
    let wide = |pair: fn([u8; 2]) -> u16| String::from_utf16_lossy(&bytes[2..].as_chunks::<2>().0.iter().map(|c| pair(*c)).collect::<Vec<_>>());
    match bytes.get(..2) {
        Some([0xFF, 0xFE]) => return wide(u16::from_le_bytes),
        Some([0xFE, 0xFF]) => return wide(u16::from_be_bytes),
        _ => {}
    }
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => {
            let bytes = e.into_bytes();
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
            // `encoding="..."` in XML, `charset=...` in a web page.
            let declared = ["encoding=", "charset="].iter().find_map(|key| {
                let value = head.split_once(key)?.1.trim_start_matches(['"', '\'']);
                value.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_').next()
            });
            match declared {
                Some(name) => crate::mail::decode(bytes, Some(name)),
                None => String::from_utf8_lossy(&bytes).into_owned(),
            }
        }
    }
}

const MAX_STRINGS: usize = 1_000_000;

/// The texts of a workbook, one after another, and where each ends.
#[derive(Default)]
struct Strings {
    text: String,
    ends: Vec<usize>,
    used: Vec<bool>,
}

impl Strings {
    fn read(&mut self, xml: &str) {
        let rules = Rules { only: Some(&["t"]), breaks: &[], spaces: &[], gaps: &[], lines: &[] };
        // What follows the last one is only the closing of the list.
        let Some(end) = xml.rfind("</si>") else { return };
        for item in xml[..end].split("</si>") {
            // More than this could never all be shown, and the list itself would take much memory.
            if self.text.len() >= MAX_TEXT || self.ends.len() >= MAX_STRINGS {
                break;
            }
            let start = self.text.len();
            text_of(item, &rules, &mut self.text);
            if self.text.len() > start && self.text.ends_with('\n') {
                self.text.pop();
            }
            self.ends.push(self.text.len());
            self.used.push(false);
        }
    }

    fn get(&self, i: usize) -> &str {
        &self.text[if i == 0 { 0 } else { self.ends[i - 1] }..self.ends[i]]
    }
}

/// One line per row of a sheet, with what each cell shows. Formulas and style numbers are left out.
fn cells_of(xml: &str, strings: &mut Strings, out: &mut String) {
    let mut kind = "";
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        if out.len() >= MAX_TEXT {
            break;
        }
        let tail = &rest[open..];
        let Some(close) = tail.find('>') else { break };
        let tag = &tail[1..close];
        rest = &tail[close + 1..];
        let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or("");
        let value = &rest[..rest.find('<').unwrap_or(rest.len())];
        match name.trim_end_matches('/') {
            "c" => kind = tag.split_once(" t=\"").and_then(|(_, t)| t.split('"').next()).unwrap_or(""),
            // Text written into the cell itself.
            "t" if !tag.ends_with('/') => out.push_str(&unescape(capped(value))),
            "v" if !tag.ends_with('/') => match kind {
                "s" => {
                    if let Some(i) = value.trim().parse().ok().filter(|i| *i < strings.ends.len()) {
                        strings.used[i] = true;
                        out.push_str(strings.get(i));
                    }
                }
                "str" | "d" => out.push_str(&unescape(capped(value))),
                // True, false and error marks say nothing to search for.
                "b" | "e" => {}
                _ => out.push_str(&number(capped(value).trim())),
            },
            "/row" if !out.ends_with('\n') => {
                // The gap after the last cell.
                if out.ends_with(' ') {
                    out.pop();
                }
                out.push('\n');
            }
            "/c" if !out.ends_with(char::is_whitespace) => out.push(' '),
            _ => {}
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// A number as it was typed, to the 15 digits a spreadsheet keeps: 0.10000000000000001 is 0.1.
/// Dates are stored as day counts, and stay numbers.
fn number(raw: &str) -> String {
    if raw.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return raw.to_owned();
    }
    match raw.parse::<f64>() {
        // Written out in full, very large and very small ones would be long rows of zeros.
        Ok(x) if x == 0.0 || (1e-9..1e15).contains(&x.abs()) => format!("{x:.14e}").parse::<f64>().map_or_else(|_| raw.to_owned(), |x| x.to_string()),
        _ => raw.to_owned(),
    }
}

/// slide2 before slide10: the name without its digits, then the number they make.
fn natural(name: &str) -> (String, u64) {
    let digits: String = name.chars().filter(char::is_ascii_digit).collect();
    (name.chars().filter(|c| !c.is_ascii_digit()).collect(), digits.parse().unwrap_or(0))
}

fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// No single piece of text needs to be longer than all that is kept.
fn capped(text: &str) -> &str {
    &text[..floor(text, MAX_TEXT)]
}

struct Rules {
    /// Only text inside these tags counts. None means all text outside the skipped tags.
    only: Option<&'static [&'static str]>,
    /// A line break comes after these closing tags.
    breaks: &'static [&'static str],
    spaces: &'static [&'static str],
    /// A space comes after these closing tags (table cells), unless one is already there.
    gaps: &'static [&'static str],
    lines: &'static [&'static str],
}

fn text_of(xml: &str, rules: &Rules, out: &mut String) {
    let mut inside = 0usize;
    let mut skipping = 0usize;
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        if out.len() >= MAX_TEXT {
            return;
        }
        let (before, tail) = rest.split_at(open);
        if skipping == 0 && (rules.only.is_none() || inside > 0) {
            out.push_str(&unescape(capped(before)));
        }
        let Some(close) = tail.find('>') else { break };
        let tag = &tail[1..close];
        rest = &tail[close + 1..];
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let self_closing = tag.ends_with('/');
        if matches!(name, "script" | "style") && !self_closing {
            skipping = if closing { skipping.saturating_sub(1) } else { skipping + 1 };
        }
        if rules.only.is_some_and(|only| only.contains(&name)) && !self_closing {
            inside = if closing { inside.saturating_sub(1) } else { inside + 1 };
        }
        if closing && rules.breaks.contains(&name) && !out.ends_with('\n') {
            out.push('\n');
        }
        if closing && rules.gaps.contains(&name) && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        if !closing && rules.spaces.contains(&name) {
            out.push(' ');
        }
        if !closing && rules.lines.contains(&name) {
            out.push('\n');
        }
    }
    if skipping == 0 && (rules.only.is_none() || inside > 0) {
        out.push_str(&unescape(capped(rest)));
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

pub(crate) fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|end| *end <= 10).and_then(|end| {
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = entity.strip_prefix("#x").map(|h| u32::from_str_radix(h, 16)).or_else(|| entity.strip_prefix('#').map(str::parse))?;
                    char::from_u32(number.ok()?)?
                }
            };
            Some((c, end + 1))
        });
        match decoded {
            Some((c, used)) => {
                out.push(c);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}
