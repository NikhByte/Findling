//! What the search box understands: words, filters, related words and near misses.

use crate::category::Category;
use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};

#[derive(Debug, Default, PartialEq)]
pub struct Query {
    /// What must be found. A phrase typed in quotes is one entry, spaces included.
    pub words: Vec<String>,
    /// Words that must not appear (`-word`).
    pub exclude: Vec<String>,
    /// Any one word is enough (`a OR b`).
    pub any: bool,
    /// All words within this many words of each other (`near:3`).
    pub near: Option<usize>,
    pub kind: Option<&'static str>,
    pub folders: Vec<String>,
    pub category: Option<Category>,
    pub has_link: bool,
    pub has_email: bool,
    pub has_secret: bool,
    pub has_qr: bool,
    /// File size limits in bytes, and page count limits.
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub min_pages: Option<u64>,
    pub max_pages: Option<u64>,
    /// Earliest modification time (seconds, inclusive) and latest (exclusive).
    pub from: Option<i64>,
    pub until: Option<i64>,
}

fn number(text: &str, with_units: bool) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (count, unit) = text.split_at(digits);
    let count: u64 = count.parse().ok()?;
    let scale = match (with_units, unit) {
        (_, "") | (true, "b") => 1,
        (true, "kb") => 1 << 10,
        (true, "mb") => 1 << 20,
        (true, "gb") => 1 << 30,
        _ => return None,
    };
    count.checked_mul(scale)
}

/// Splits on spaces, keeping what is inside double quotes together.
fn tokens(input: &str) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    // Inside in:"...", which is a folder whose name has spaces and not a phrase.
    let mut folder = false;
    // Inside -"...", a phrase to leave out. It is handed on with a quote in front, which no other token can have.
    let mut without = false;
    for c in input.chars() {
        match c {
            '"' if quoted => {
                if std::mem::take(&mut without) {
                    current.insert(0, '"');
                }
                found.push((std::mem::take(&mut current), !folder));
                (quoted, folder) = (false, false);
            }
            '"' if current.eq_ignore_ascii_case("in:") => (quoted, folder) = (true, true),
            '"' if current == "-" => {
                current.clear();
                (quoted, without) = (true, true);
            }
            '"' => {
                if !current.is_empty() {
                    found.push((std::mem::take(&mut current), false));
                }
                quoted = true;
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    found.push((std::mem::take(&mut current), false));
                }
            }
            c => current.push(c),
        }
    }
    // A quote still open while typing counts as a phrase so far.
    // A phrase to leave out only counts once it is closed, or the list would empty while it is typed.
    if !current.is_empty() && !without {
        found.push((current, quoted && !folder));
    }
    found
}

/// A text with every run of spaces and line ends made one space, so that a phrase is found across them.
pub fn flat(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Whether the text has the word, or the words of a phrase one after another with any spaces and line ends
/// between them. Nothing is copied, so it is cheap to ask of every file that might.
pub fn has_phrase(text: &str, phrase: &str) -> bool {
    // The plain search is much faster for a single word.
    if !phrase.contains(' ') {
        return text.contains(phrase);
    }
    let mut words = phrase.split(' ');
    let first = words.next().unwrap_or_default();
    let mut from = 0;
    while let Some(at) = text[from..].find(first).map(|at| from + at) {
        let mut rest = &text[at + first.len()..];
        let follows = words.clone().all(|word| {
            let next = rest.trim_start();
            let after = next.strip_prefix(word).filter(|_| next.len() < rest.len());
            rest = after.unwrap_or(rest);
            after.is_some()
        });
        if follows {
            return true;
        }
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// What the trigram index can be asked for: the word, or all words of a phrase that have three letters or more.
/// The index holds line ends as they are, so a file it gives for a phrase still has to be looked at.
pub fn indexable(word: &str) -> Option<String> {
    let parts: Vec<String> = word
        .split(' ')
        .filter(|p| p.chars().count() >= 3)
        // Quoting keeps punctuation and words like NOT literal.
        .map(|p| format!("\"{}\"", p.replace('"', "\"\"")))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

/// True when one occurrence of every word can be picked so that they lie within `span` words of each other.
/// A word may be a phrase or have a hyphen: it then covers several words of the text, and the distance to it is
/// counted from its nearer end.
pub fn within(lower: &str, words: &[String], span: usize) -> bool {
    // Where each word of the text starts and ends.
    let mut tokens: Vec<(usize, usize)> = Vec::new();
    for (at, c) in lower.char_indices().filter(|(_, c)| c.is_alphanumeric()) {
        match tokens.last_mut() {
            Some(token) if token.1 == at => token.1 += c.len_utf8(),
            _ => tokens.push((at, at + c.len_utf8())),
        }
    }
    // The first and last word of the text that each occurrence touches.
    let places: Vec<Vec<(usize, usize)>> = words
        .iter()
        .map(|w| {
            lower
                .match_indices(w.as_str())
                .map(|(at, found)| {
                    let last = tokens.partition_point(|t| t.0 < at + found.len()).saturating_sub(1);
                    (tokens.partition_point(|t| t.1 <= at).min(last), last)
                })
                .collect()
        })
        .collect();
    // Some occurrence ends first among those picked. With each as that one, the others are taken as early as they can be.
    places.iter().flatten().any(|&(_, end)| {
        places.iter().all(|list| list.get(list.partition_point(|p| p.1 < end)).is_some_and(|p| p.0 <= end + span))
    })
}

pub fn parse(input: &str) -> Query {
    // A NUL, which a paste can bring along, would end the search text early.
    parse_on(&input.replace('\0', " "), Local::now().date_naive())
}

fn parse_on(input: &str, today: NaiveDate) -> Query {
    let mut query = Query::default();
    for (token, quoted) in tokens(input) {
        if quoted {
            let (list, token) = match token.strip_prefix('"') {
                Some(rest) => (&mut query.exclude, rest),
                None => (&mut query.words, token.as_str()),
            };
            let phrase = token.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            if !phrase.is_empty() {
                list.push(phrase);
            }
            continue;
        }
        if token == "OR" {
            query.any = true;
            continue;
        }
        let token = token.to_lowercase();
        // A minus on its own is one still being typed.
        if token == "-" {
            continue;
        }
        if token.len() > 1 && token.starts_with('-') && !token.starts_with("--") {
            query.exclude.push(token[1..].to_owned());
            continue;
        }
        let Some((key, value)) = token.split_once(':') else {
            query.words.push(token);
            continue;
        };
        // A filter that is still being typed is ignored, so results do not vanish.
        match key {
            "type" => {
                query.kind = match value {
                    "pdf" => Some("pdf"),
                    "image" | "img" | "screenshot" => Some("image"),
                    "text" | "txt" => Some("text"),
                    _ => query.kind,
                }
            }
            "near" => query.near = value.parse().ok().filter(|n| *n > 0),
            "in" if !value.is_empty() => query.folders.push(value.to_owned()),
            "in" => {}
            "is" => query.category = Category::of(value).or(query.category),
            "has" if value == "link" => query.has_link = true,
            "has" if value == "email" => query.has_email = true,
            "has" if value == "secret" => query.has_secret = true,
            "has" if value == "qr" => query.has_qr = true,
            "size" | "pages" => {
                let (min, max) = if key == "size" { (&mut query.min_size, &mut query.max_size) } else { (&mut query.min_pages, &mut query.max_pages) };
                // `>` and `<` followed by a number; a size may end in kb, mb or gb.
                if let Some(amount) = value.get(1..).and_then(|n| number(n, key == "size")) {
                    match value.as_bytes()[0] {
                        b'>' => *min = Some(amount.saturating_add(1)),
                        b'<' => *max = Some(amount.saturating_sub(1)),
                        _ => {}
                    }
                }
            }
            "has" => {}
            "date" | "before" | "after" | "until" => {
                if let Some((start, end)) = period(value, today) {
                    if key != "before" && key != "until" {
                        query.from = Some(midnight(if key == "date" || key == "after" { start } else { end }));
                    }
                    // `until:` takes in the period it names, `before:` stops short of it.
                    if key == "date" || key == "until" {
                        query.until = Some(midnight(end));
                    } else if key == "before" {
                        query.until = Some(midnight(start));
                    }
                }
            }
            // Anything else with a colon, such as a time or a link, is ordinary text.
            _ => query.words.push(token),
        }
    }
    query
}

/// First day and the day after the last one.
fn period(value: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let day = Duration::days(1);
    match value {
        "today" => return Some((today, today + day)),
        "yesterday" => return Some((today - day, today)),
        "week" => return Some((today - Duration::days(6), today + day)),
        "month" => return month_period(today.year(), today.month()),
        _ => {}
    }
    const MONTHS: [&str; 12] = [
        "january", "february", "march", "april", "may", "june", "july", "august", "september",
        "october", "november", "december",
    ];
    if value.len() >= 3 {
        if let Some(i) = MONTHS.iter().position(|m| m.starts_with(value)) {
            let month = i as u32 + 1;
            let year = if month > today.month() { today.year() - 1 } else { today.year() };
            return month_period(year, month);
        }
    }
    let number = |s: &str, digits: usize| {
        (s.len() == digits && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    let parts: Vec<&str> = value.split('-').collect();
    let year = number(parts[0], 4)? as i32;
    match parts.as_slice() {
        [_] => Some((
            NaiveDate::from_ymd_opt(year, 1, 1)?,
            NaiveDate::from_ymd_opt(year + 1, 1, 1)?,
        )),
        [_, m] => month_period(year, number(m, 2)?),
        [_, m, d] => {
            let start = NaiveDate::from_ymd_opt(year, number(m, 2)?, number(d, 2)?)?;
            Some((start, start + day))
        }
        _ => None,
    }
}

fn month_period(year: i32, month: u32) -> Option<(NaiveDate, NaiveDate)> {
    let start = NaiveDate::from_ymd_opt(year, month, 1)?;
    Some((start, start.checked_add_months(chrono::Months::new(1))?))
}

fn midnight(date: NaiveDate) -> i64 {
    let time = date.and_time(chrono::NaiveTime::MIN);
    Local
        .from_local_datetime(&time)
        .earliest()
        .map_or_else(|| time.and_utc().timestamp(), |t| t.timestamp())
}

const RELATED: &[&[&str]] = &[
    &["invoice", "bill", "receipt"],
    &["payment", "paid", "transaction"],
    &["price", "cost", "amount", "fee", "charge"],
    &["buy", "purchase", "order"],
    &["delivery", "shipping", "shipment", "courier"],
    &["meeting", "call", "agenda"],
    &["password", "passcode", "login", "credential"],
    &["error", "failed", "failure", "exception", "crash"],
    &["delete", "remove", "uninstall"],
    &["install", "setup"],
    &["settings", "configuration", "config", "preferences"],
    &["photo", "picture", "image"],
    &["phone", "mobile", "contact"],
    &["mail", "email", "inbox"],
    &["resume", "curriculum"],
    &["salary", "wage", "payslip"],
    &["ticket", "booking", "reservation"],
    &["doctor", "medical", "hospital", "prescription"],
    &["exam", "marks", "result", "grade"],
    &["warranty", "guarantee"],
];

pub fn related(word: &str) -> Vec<String> {
    RELATED
        .iter()
        .filter(|group| group.contains(&word))
        .flat_map(|group| group.iter())
        .filter(|w| **w != word)
        .map(|w| (*w).to_owned())
        .collect()
}

pub fn contains_link(text: &str) -> bool {
    text.split_whitespace().any(|w| {
        let w = w.to_lowercase();
        w.contains("http://") || w.contains("https://") || w.starts_with("www.")
    })
}

/// A guess, not a guarantee: well-known key shapes, private key headers, and
/// "password = value" style lines.
pub fn contains_secret(text: &str) -> bool {
    if text.contains("PRIVATE KEY-----") {
        return true;
    }
    let long = |w: &str, min: usize| w.len() >= min && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || "\"'`,;()[]{}<>=:".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    let known = words.iter().any(|w| {
        (w.starts_with("sk-") && long(w, 24))
            || (["ghp_", "gho_", "ghs_", "glpat-"].iter().any(|p| w.starts_with(p)) && long(w, 20))
            || (w.starts_with("github_pat_") && long(w, 30))
            || (w.starts_with("AKIA") && w.len() == 20 && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
            || (w.starts_with("AIza") && long(w, 35))
            || ((w.starts_with("xoxb-") || w.starts_with("xoxp-")) && w.len() >= 20)
    });
    if known {
        return true;
    }
    // A label such as "password", then a value without spaces.
    text.lines().any(|line| {
        let lower = line.to_lowercase();
        ["password", "passwd", "secret", "api_key", "apikey", "token"].iter().any(|label| {
            lower.match_indices(label).any(|(at, _)| {
                // Cut from the lowercase copy: a letter such as "İ" changes length there, so places do not carry over.
                let rest = lower[at + label.len()..].trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
                let rest = rest.trim_start();
                rest.starts_with(['=', ':']) && {
                    let value = rest[1..].trim().trim_matches(['"', '\'']);
                    value.len() >= 6 && !value.contains(' ')
                }
            })
        })
    })
}

pub fn contains_email(text: &str) -> bool {
    text.split_whitespace().any(|w| {
        w.split_once('@').is_some_and(|(name, rest)| {
            let host = rest.split(|c: char| !(c.is_alphanumeric() || is_mark(c) || ".-".contains(c))).next().unwrap_or_default();
            // It has to end in two letters or more, or a package such as react@19.0.1 would count.
            !name.is_empty()
                && host.trim_end_matches(['.', '-']).rsplit_once('.').is_some_and(|(domain, end)| {
                    !domain.is_empty() && end.chars().count() >= 2 && end.chars().all(|c| c.is_alphabetic() || is_mark(c))
                })
        })
    })
}

/// Vowel signs and the like, which scripts such as Hindi's write as characters of their own.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{0900}'..='\u{0DFF}' | '\u{0E00}'..='\u{0EFF}') && !c.is_whitespace()
}

/// The words of a text that are worth correcting a typo towards.
pub fn vocabulary(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            (4..=24).contains(&w.chars().count()) && w.chars().any(char::is_alphabetic)
        })
        .map(str::to_lowercase)
}

/// Folds characters that text recognition tends to mix up.
fn look_alike(word: &str) -> String {
    word.replace("rn", "m")
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' | 'i' | '|' => 'l',
            '5' => 's',
            '8' => 'b',
            c => c,
        })
        .collect()
}

/// One slip for ordinary words, two for long ones; a swap of neighbours counts as one.
pub fn is_near(typed: &str, found: &str) -> bool {
    if found.contains(typed) {
        return false;
    }
    if look_alike(typed) == look_alike(found) {
        return true;
    }
    let (a, b): (Vec<char>, Vec<char>) = (typed.chars().collect(), found.chars().collect());
    let allowed = if a.len() >= 9 { 2 } else { 1 };
    if a.len() < 4 || a.len().abs_diff(b.len()) > allowed {
        return false;
    }
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    rows[0] = (0..=b.len()).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + change);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()] <= allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn splits_words_from_filters() {
        let q = parse_on("Invoice type:pdf in:Docs 12:30 https://x.y date:ye", day(2026, 12, 15));
        assert_eq!(q.words, ["invoice", "12:30", "https://x.y"]);
        assert_eq!((q.kind, q.folders.as_slice()), (Some("pdf"), &["docs".to_owned()][..]));
        assert_eq!((q.from, q.until), (None, None));
    }

    #[test]
    fn a_minus_before_a_phrase_leaves_the_phrase_out() {
        let q = parse_on("report -\"Some  Phrase\" -old", day(2026, 3, 10));
        assert_eq!((q.words, q.exclude), (vec!["report".to_owned()], vec!["some phrase".to_owned(), "old".to_owned()]));
        // Half typed: nothing is searched for or left out yet.
        for typed in ["report -", "report -\"", "report -\"some ph", "report -\"\""] {
            let q = parse_on(typed, day(2026, 3, 10));
            assert_eq!((q.words, q.exclude), (vec!["report".to_owned()], Vec::<String>::new()), "{typed}");
        }
    }

    #[test]
    fn until_takes_in_the_day_it_names() {
        let today = day(2026, 3, 10);
        for (value, next) in [
            ("2026-03-05", day(2026, 3, 6)),
            ("2026-01-31", day(2026, 2, 1)),
            ("2024-02-28", day(2024, 2, 29)),
            ("2026-12-31", day(2027, 1, 1)),
            ("2026-02", day(2026, 3, 1)),
        ] {
            let q = parse_on(&format!("until:{value}"), today);
            assert_eq!((q.words.len(), q.from, q.until), (0, None, Some(midnight(next))), "{value}");
        }
        let q = parse_on("after:2026-03-05 until:2026-03-05", today);
        assert_eq!((q.from, q.until), (Some(midnight(day(2026, 3, 5))), Some(midnight(day(2026, 3, 6)))));
        // Half typed.
        assert_eq!(parse_on("until:2026-0", today), Query::default());
    }

    #[test]
    fn a_day_that_daylight_saving_starts_late_still_starts_on_time() {
        // In Chile the clocks jump from 0:00 to 1:00 on this day.
        if !crate::tests::in_zone("America/Santiago", "query::tests::a_day_that_daylight_saving_starts_late_still_starts_on_time") {
            return;
        }
        let at = |d, h| chrono::Utc.with_ymd_and_hms(2026, 9, d, h, 0, 0).unwrap().timestamp();
        assert_eq!(midnight(day(2026, 9, 5)), at(5, 4));
        assert_eq!(midnight(day(2026, 9, 6)), at(6, 4));
        assert_eq!(midnight(day(2026, 9, 7)), at(7, 3));
    }

    #[test]
    fn near_works_with_phrases_hyphens_and_many_words() {
        let close = |text: &str, words: &[&str], span| within(text, &words.iter().map(|w| w.to_string()).collect::<Vec<_>>(), span);
        assert!(close("send the e-mail today", &["e-mail", "today"], 1));
        assert!(!close("send the e-mail to me today", &["e-mail", "today"], 2));
        assert!(close("the quick brown fox", &["quick brown", "fox"], 1));
        assert!(close("fox, then quick brown", &["quick brown", "fox"], 2));
        assert!(!close("quick brown a b c fox", &["quick brown", "fox"], 3));
        // Only the second "a" is near both others: the nearest one to each, taken from the first word, is not enough.
        assert!(close("b x x a b c", &["a", "b", "c"], 2));
        assert!(close("c x x x a x b x c", &["a", "b", "c"], 4));
        assert!(!close("a x x b x x c", &["a", "b", "c"], 5));
        assert!(!close("a b", &["a", "missing"], 9));
    }

    #[test]
    fn looks_at_every_label_and_only_at_real_email_hosts() {
        for text in ["password reset. New password: hunter2x", "token expired, token=abc123def", "New password: hunter2x"] {
            assert!(contains_secret(text), "{text}");
        }
        for text in ["password reset. Choose a new password soon", "secret of the secret garden: a long story"] {
            assert!(!contains_secret(text), "{text}");
        }
        for text in ["mail a.b@ex-ample.co.uk.", "<me@example.com>", "me@example.com's inbox", "me@example.com/x", "पता me@उदाहरण.भारत"] {
            assert!(contains_email(text), "{text}");
        }
        for text in ["npm i react@19.0.1", "react@19.0.1-rc.1", "git@github:org/repo", "user@host.x", "meet @ 5.pm", "@types.node"] {
            assert!(!contains_email(text), "{text}");
        }
    }

    #[test]
    fn finds_a_phrase_across_any_spaces() {
        for text in ["a quick brown fox", "quick\r\n  brown", "aaa quick\u{a0}brown", "quick fox, quick\nbrown"] {
            assert!(has_phrase(text, "quick brown"), "{text:?}");
        }
        for text in ["quickbrown", "quick, brown", "brown quick", "quick"] {
            assert!(!has_phrase(text, "quick brown"), "{text:?}");
        }
        assert!(has_phrase("aaa b", "aa b"));
        assert!(has_phrase("éé\néé éé", "éé éé éé"));
    }

    #[test]
    fn this_month_is_the_calendar_month() {
        for (today, first, next) in [
            (day(2026, 3, 1), day(2026, 3, 1), day(2026, 4, 1)),
            (day(2024, 2, 29), day(2024, 2, 1), day(2024, 3, 1)),
            (day(2026, 12, 31), day(2026, 12, 1), day(2027, 1, 1)),
        ] {
            assert_eq!(period("month", today), Some((first, next)), "{today}");
        }
    }

    #[test]
    fn reads_periods() {
        let today = day(2026, 3, 10);
        assert_eq!(period("yesterday", today), Some((day(2026, 3, 9), today)));
        assert_eq!(period("aug", today), Some((day(2025, 8, 1), day(2025, 9, 1))));
        assert_eq!(period("2026-02", today), Some((day(2026, 2, 1), day(2026, 3, 1))));
        assert_eq!(period("2026-13", today), None);
        assert_eq!(period("20", today), None);

        let q = parse_on("after:2026-02 before:2026-03-05", today);
        assert_eq!(q.from, Some(midnight(day(2026, 2, 1))));
        assert_eq!(q.until, Some(midnight(day(2026, 3, 5))));
    }

    #[test]
    fn spots_slips_and_recognition_mistakes() {
        for (typed, found) in [("invoce", "invoice"), ("recieve", "receive"), ("order", "0rder"), ("modern", "modem")] {
            assert!(is_near(typed, found), "{typed} {found}");
        }
        for (typed, found) in [("cat", "car"), ("invoice", "invoices"), ("table", "cable car")] {
            assert!(!is_near(typed, found), "{typed} {found}");
        }
    }
}
