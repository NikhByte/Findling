//! Text from Word, Excel, PowerPoint, OpenDocument and EPUB files. All of them are zip files of XML.

use std::io::Read;
use std::path::Path;

use anyhow::{bail, Context, Result};
use zip::ZipArchive;

pub const EXTENSIONS: &[&str] = &["docx", "xlsx", "pptx", "odt", "ods", "odp", "epub"];
/// One part of a document is never read past this size, whatever the file claims.
const MAX_PART: u64 = 64 * 1024 * 1024;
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
    let mut part = |zip: &mut ZipArchive<std::fs::File>, name: &str, rules: &Rules| -> Result<()> {
        let mut xml = String::new();
        zip.by_name(name)?.take(MAX_PART).read_to_string(&mut xml)?;
        text_of(&xml, rules, &mut out);
        Ok(())
    };
    match ext.as_str() {
        "docx" => {
            for name in names.iter().filter(|n| {
                n.starts_with("word/") && ["document", "header", "footer", "footnotes", "endnotes"].iter().any(|p| n.starts_with(&format!("word/{p}"))) && n.ends_with(".xml")
            }) {
                part(&mut zip, name, &Rules { only: Some(&["w:t"]), breaks: &["w:p"], spaces: &["w:tab"], gaps: &[], lines: &["w:br"] })?;
            }
        }
        "xlsx" => {
            for name in names.iter().filter(|n| *n == "xl/sharedStrings.xml" || (n.starts_with("xl/worksheets/") && n.ends_with(".xml"))) {
                part(&mut zip, name, &Rules { only: Some(&["t"]), breaks: &["si", "row"], spaces: &[], gaps: &["c"], lines: &[] })?;
            }
        }
        "pptx" => {
            for name in names.iter().filter(|n| {
                (n.starts_with("ppt/slides/slide") || n.starts_with("ppt/notesSlides/notesSlide")) && n.ends_with(".xml")
            }) {
                part(&mut zip, name, &Rules { only: Some(&["a:t"]), breaks: &["a:p"], spaces: &[], gaps: &[], lines: &["a:br"] })?;
            }
        }
        "odt" | "ods" | "odp" => {
            part(
                &mut zip,
                "content.xml",
                &Rules { only: None, breaks: &["text:p", "text:h", "table:table-row"], spaces: &["text:s", "text:tab"], gaps: &[], lines: &["text:line-break"] },
            )?;
        }
        "epub" => {
            for name in names.iter().filter(|n| [".xhtml", ".html", ".htm"].iter().any(|e| n.to_ascii_lowercase().ends_with(e))) {
                part(
                    &mut zip,
                    name,
                    &Rules { only: None, breaks: &["p", "div", "h1", "h2", "h3", "h4", "li", "tr"], spaces: &[], gaps: &[], lines: &["br"] },
                )?;
            }
        }
        _ => bail!("not a document type"),
    }
    out.truncate(floor(&out, MAX_TEXT));
    Ok(out)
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
        let (before, tail) = rest.split_at(open);
        if skipping == 0 && (rules.only.is_none() || inside > 0) {
            out.push_str(&unescape(before));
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
        out.push_str(&unescape(rest));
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
