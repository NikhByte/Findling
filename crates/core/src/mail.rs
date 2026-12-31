//! Text from `.eml` email files: the main headers and the readable body.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

use crate::office::unescape;

const SHOWN: &[&str] = &["from", "to", "cc", "subject", "date"];
/// Nested multipart messages deeper than this are ignored.
const MAX_DEPTH: usize = 6;

pub fn read(raw: &[u8]) -> String {
    // One letter per byte until the charset of each piece is known. All that shapes a message is plain ASCII.
    let text: String = raw.iter().map(|&b| b as char).collect();
    let (head, body) = split(&text);
    let headers = headers(head);
    let mut out = String::new();
    for name in SHOWN {
        if let Some(value) = get(&headers, name) {
            out.push_str(&format!("{}: {}\n", capital(name), decode_words(value)));
        }
    }
    out.push('\n');
    out.push_str(&body_text(&headers, body, 0).trim().replace("\r\n", "\n"));
    out.push('\n');
    out
}

fn capital(name: &str) -> String {
    name[..1].to_uppercase() + &name[1..]
}

/// Header block and body, split at the first blank line.
fn split(text: &str) -> (&str, &str) {
    let at = text.find("\r\n\r\n").map(|i| (i, 4)).into_iter().chain(text.find("\n\n").map(|i| (i, 2))).min_by_key(|(i, _)| *i);
    match at {
        Some((i, n)) => (&text[..i], &text[i + n..]),
        None => (text, ""),
    }
}

/// Header lines with continuation lines folded in; names are lowercased.
fn headers(head: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = out.last_mut() {
                value.push(' ');
                value.push_str(trim(line));
            }
        } else if let Some((name, value)) = line.split_once(':') {
            out.push((trim(name).to_lowercase(), trim(value).to_owned()));
        }
    }
    out
}

fn get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// Trims plain spaces only: the second byte of an accented letter can look like another kind of space.
fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_ascii_whitespace())
}

/// Back to the bytes of a piece of the message.
fn bytes(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u8).collect()
}

/// Bytes read as their charset says. Without one, as UTF-8, or as Windows letters when they are not that.
pub(crate) fn decode(bytes: Vec<u8>, charset: Option<&str>) -> String {
    let name = charset.unwrap_or_default().to_ascii_lowercase();
    // A language can follow the name, as in `utf-8*en`.
    let latin9 = match name.split('*').next().unwrap_or_default() {
        "iso-8859-1" | "iso_8859-1" | "latin1" | "windows-1252" | "cp1252" => false,
        "iso-8859-15" | "iso_8859-15" | "latin9" | "latin-9" => true,
        "" | "us-ascii" => match String::from_utf8(bytes) {
            Ok(text) => return text,
            Err(e) => return e.into_bytes().into_iter().map(|b| latin(b, false)).collect(),
        },
        _ => return String::from_utf8_lossy(&bytes).into_owned(),
    };
    bytes.into_iter().map(|b| latin(b, latin9)).collect()
}

/// One byte of Windows-1252, which holds all of ISO-8859-1, or of ISO-8859-15.
fn latin(byte: u8, latin9: bool) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match byte {
        0xA4 if latin9 => '€',
        0xA6 if latin9 => 'Š',
        0xA8 if latin9 => 'š',
        0xB4 if latin9 => 'Ž',
        0xB8 if latin9 => 'ž',
        0xBC if latin9 => 'Œ',
        0xBD if latin9 => 'œ',
        0xBE if latin9 => 'Ÿ',
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        _ => byte as char,
    }
}

/// The value of `key=` inside a header such as `text/plain; charset=utf-8`.
fn param(value: &str, key: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        (k.trim().eq_ignore_ascii_case(key)).then(|| v.trim().trim_matches('"').to_owned())
    })
}

fn body_text(headers: &[(String, String)], body: &str, depth: usize) -> String {
    let kind = get(headers, "content-type").unwrap_or("text/plain").to_lowercase();
    if kind.starts_with("multipart/") && depth < MAX_DEPTH {
        let Some(boundary) = get(headers, "content-type").and_then(|v| param(v, "boundary")) else { return String::new() };
        let marker = format!("--{boundary}");
        let mut plain = String::new();
        let mut html = String::new();
        for part in body.split(&marker).skip(1) {
            if part.starts_with("--") {
                break;
            }
            let (head, inner) = split(part.trim_start_matches(['\r', '\n']));
            let part_headers = headers_of(head);
            let part_kind = get(&part_headers, "content-type").unwrap_or("text/plain").to_lowercase();
            let attachment = get(&part_headers, "content-disposition").is_some_and(|d| d.to_lowercase().starts_with("attachment"));
            if attachment {
                continue;
            }
            let text = body_text(&part_headers, inner, depth + 1);
            if part_kind.starts_with("text/html") {
                html.push_str(&text);
            } else if !text.trim().is_empty() {
                plain.push_str(&text);
                plain.push('\n');
            }
        }
        return if plain.trim().is_empty() { html } else { plain };
    }
    if !kind.starts_with("text/") {
        return String::new();
    }
    let encoded = match get(headers, "content-transfer-encoding").map(str::to_lowercase).as_deref() {
        Some("base64") => {
            let compact: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            STANDARD.decode(bytes(&compact)).unwrap_or_default()
        }
        Some("quoted-printable") => quoted_printable(&bytes(body)),
        _ => bytes(body),
    };
    let decoded = decode(encoded, get(headers, "content-type").and_then(|v| param(v, "charset")).as_deref());
    if kind.starts_with("text/html") {
        let mut out = String::new();
        strip_tags(&decoded, &mut out);
        out
    } else {
        decoded
    }
}

fn headers_of(head: &str) -> Vec<(String, String)> {
    headers(head)
}

fn strip_tags(html: &str, out: &mut String) {
    let mut text = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let tail = &rest[open..];
        if tail.starts_with("<!--") {
            rest = tail.find("-->").map_or("", |end| &tail[end + 3..]);
            continue;
        }
        if !tail[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c)) {
            // A lone "less than" sign, not a tag.
            text.push('<');
            rest = &tail[1..];
            continue;
        }
        let Some(close) = tail.find('>') else {
            rest = "";
            break;
        };
        let name = tail[1..close].split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        rest = &tail[close + 1..];
        text.push(' ');
        // What is inside these is not for reading, and a script may hold "<" itself.
        if let Some(end) = ["</style", "</script"].into_iter().find(|end| end[2..].eq_ignore_ascii_case(name)) {
            let at = rest.as_bytes().windows(end.len()).position(|w| w.eq_ignore_ascii_case(end.as_bytes()));
            rest = at.map_or("", |at| &rest[at..]);
        }
    }
    text.push_str(rest);
    out.push_str(&unescape(&text));
}

fn quoted_printable(raw: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'=' {
            if raw.get(i + 1) == Some(&b'\n') {
                i += 2;
                continue;
            }
            if raw.get(i + 1) == Some(&b'\r') && raw.get(i + 2) == Some(&b'\n') {
                i += 3;
                continue;
            }
            let digit = |at: usize| raw.get(at).and_then(|b| char::from(*b).to_digit(16));
            if let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) {
                bytes.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    bytes
}

/// `=?utf-8?B?...?=` and `=?utf-8?Q?...?=` words in a header.
fn decode_words(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("=?") {
        out.push_str(&decode(bytes(&rest[..start]), None));
        let tail = &rest[start + 2..];
        let parts: Vec<&str> = tail.splitn(4, '?').collect();
        let decoded = match parts.as_slice() {
            [charset, enc, data, after] if after.starts_with('=') => {
                let encoded = match enc.to_ascii_lowercase().as_str() {
                    "b" => STANDARD.decode(bytes(data)).ok(),
                    "q" => Some(quoted_printable(&bytes(&data.replace('_', " ")))),
                    _ => None,
                };
                encoded.map(|b| (decode(b, Some(charset)), start + 2 + charset.len() + 1 + enc.len() + 1 + data.len() + 2))
            }
            _ => None,
        };
        match decoded {
            Some((text, used)) => {
                out.push_str(&text);
                rest = &rest[used..];
                // Whitespace between two encoded words is dropped.
                if rest.trim_start().starts_with("=?") {
                    rest = rest.trim_start();
                }
            }
            None => {
                out.push_str("=?");
                rest = &rest[start + 2..];
            }
        }
    }
    out.push_str(&decode(bytes(rest), None));
    out
}
