//! Things worth copying out of a file's text: links, emails, amounts, dates and reference numbers.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

const PER_KIND: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    /// "link", "email", "amount", "date" or "reference".
    pub kind: &'static str,
    pub value: String,
}

struct Patterns {
    link: Regex,
    email: Regex,
    amount: Regex,
    date: Regex,
    reference: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        link: Regex::new(r#"(?i)\b(?:https?://|www\.)[^\s<>"')\]]+"#).unwrap(),
        email: Regex::new(r"(?i)\b[a-z0-9._%+-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b").unwrap(),
        // A currency sign or code next to a number, in either order.
        amount: Regex::new(
            r"(?i)(?:(?:₹|\$|€|£|¥|\b(?:rs\.?|inr|usd|eur|gbp))\s?\d[\d,]*(?:\.\d{1,2})?\b|\b\d[\d,]*(?:\.\d{1,2})?\s?(?:inr|usd|eur|gbp|rupees)\b)",
        )
        .unwrap(),
        date: Regex::new(
            r"(?i)\b(?:\d{4}-\d{2}-\d{2}|\d{1,2}[/.]\d{1,2}[/.]\d{2,4}|\d{1,2}(?:st|nd|rd|th)?\s(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?,?\s\d{4}|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s\d{1,2}(?:st|nd|rd|th)?,?\s\d{4})\b",
        )
        .unwrap(),
        // A label such as "order" or "tracking", then a code that has a digit in it. The label has to end there,
        // or "refund12345" would be "ref" and a code. A code written right after it starts with a digit.
        reference: Regex::new(
            r"(?i)\b(?:order|tracking|awb|invoice|booking|pnr|ref(?:erence)?|confirmation|ticket|transaction|txn)(?:(?:(?:\s*(?:id\b|no\b\.?|number\b|num\b))|\b)\s*(?:#\s*)?[:#]?\s*([a-z0-9][a-z0-9-]{5,29})|(?:id|no\.?|number|num)?([0-9][a-z0-9-]{5,29}))\b",
        )
        .unwrap(),
    })
}

/// Everything found, in the order it appears within each kind, without repeats.
pub fn find(text: &str) -> Vec<Found> {
    let p = patterns();
    let mut out = Vec::new();
    let mut add = |kind: &'static str, values: Vec<String>| {
        let mut seen = HashSet::new();
        for value in values {
            let value = value.trim_end_matches(['.', ',', ';', ':']).to_owned();
            if value.is_empty() || !seen.insert(value.to_lowercase()) {
                continue;
            }
            if seen.len() > PER_KIND {
                break;
            }
            out.push(Found { kind, value });
        }
    };
    add("link", p.link.find_iter(text).map(|m| m.as_str().to_owned()).collect());
    add("email", p.email.find_iter(text).map(|m| m.as_str().to_owned()).collect());
    add("amount", p.amount.find_iter(text).map(|m| m.as_str().trim().to_owned()).collect());
    add("date", p.date.find_iter(text).map(|m| m.as_str().to_owned()).collect());
    add(
        "reference",
        p.reference
            .captures_iter(text)
            .filter_map(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str().to_owned())
            // Plain words such as "order status" are not codes.
            .filter(|v| v.chars().any(|c| c.is_ascii_digit()))
            .collect(),
    );
    out
}
