//! What a file is: a real screenshot, a camera photo, a receipt. Typed as `is:receipt`, and shown on the home screen.

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Screenshot,
    Camera,
    WhatsApp,
    Download,
    Document,
    Receipt,
    Ticket,
}

const RECEIPT_NAMES: &[&str] = &["receipt", "invoice", "gstin", "bill"];
const RECEIPT_SIGNS: &[&str] = &["total", "subtotal", "paid", "payment", "amount", "qty", "tax", "gst"];
/// Said by little else than a receipt, an invoice or a payment.
const RECEIPT_PHRASES: &[&str] = &[
    "payment successful", "paid successfully", "payment received", "payment receipt", "fee receipt", "transaction id",
    "transaction successful", "upi transaction", "upi ref", "invoice no", "invoice number", "invoice date", "tax invoice",
    "receipt no", "receipt number", "receipt date", "bill no", "bill number", "amount paid", "total paid", "grand total",
    "order total", "money sent", "debited from",
];
const TICKET_NAMES: &[&str] = &["pnr", "ticket", "e-ticket", "boarding pass", "booking id", "booking ref", "booking reference", "irctc"];
const TICKET_SIGNS: &[&str] = &[
    "seat", "coach", "berth", "gate", "departure", "departs", "arrival", "passenger", "passengers", "platform", "train no",
    "flight", "show time", "screen", "boarding", "fare", "admit",
];

impl Category {
    pub fn of(name: &str) -> Option<Self> {
        Some(match name {
            "screenshot" | "screenshots" => Self::Screenshot,
            "camera" => Self::Camera,
            "whatsapp" => Self::WhatsApp,
            "download" | "downloads" => Self::Download,
            "document" | "documents" => Self::Document,
            "receipt" | "receipts" | "bill" | "bills" => Self::Receipt,
            "ticket" | "tickets" => Self::Ticket,
            _ => return None,
        })
    }

    /// What the database can tell. For receipts and tickets it only narrows down which texts `fits` has to look at.
    pub(crate) fn clause(self) -> &'static str {
        match self {
            // The word is in the file's own name or it lies in the folder for them. A folder is not enough otherwise.
            Self::Screenshot => {
                "(files.kind = 'image' AND (files.path LIKE '%/screenshots/%'
                  OR (files.path LIKE '%screenshot%' AND files.path NOT LIKE '%screenshot%/%')))"
            }
            Self::Camera => "(files.kind = 'image' AND files.path LIKE '%/dcim/camera/%')",
            // Screenshots of WhatsApp have it in their name too, so only its folders and its own names for files count.
            Self::WhatsApp => {
                "(files.path LIKE '%whatsapp%/%' OR files.path LIKE '%/whatsapp image%' OR files.path LIKE '%/img-%-wa%')"
            }
            Self::Download => "(files.path LIKE '%/download/%' OR files.path LIKE '%/downloads/%')",
            Self::Document => "files.kind IN ('pdf', 'text')",
            Self::Receipt => {
                "(files.kind IN ('image', 'pdf') AND files.id IN (SELECT rowid FROM texts WHERE texts MATCH
                  'receipt OR invoice OR gstin OR bill OR payment OR paid OR transaction OR total OR upi OR money OR debited'))"
            }
            Self::Ticket => {
                "(files.kind IN ('image', 'pdf') AND files.id IN (SELECT rowid FROM texts WHERE texts MATCH
                  'pnr OR ticket OR boarding OR booking OR irctc'))"
            }
        }
    }

    /// Whether the text has to be looked at as well.
    pub(crate) fn needs_text(self) -> bool {
        matches!(self, Self::Receipt | Self::Ticket)
    }

    /// One word such as "order" or "ticket" is in all kinds of files, so several signs have to come together.
    pub(crate) fn fits(self, body: &str) -> bool {
        if !self.needs_text() {
            return true;
        }
        // The first line of the stored text is the file name.
        let text = body.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let count = |words: &[&str]| words.iter().filter(|w| whole(&text, w)).count();
        if self == Self::Ticket {
            return count(TICKET_NAMES) > 0 && count(TICKET_SIGNS) >= 2;
        }
        let phrases = count(RECEIPT_PHRASES);
        phrases >= 2 || (phrases > 0 || (count(RECEIPT_NAMES) > 0 && count(RECEIPT_SIGNS) >= 2)) && amount().is_match(&text)
    }
}

fn amount() -> &'static Regex {
    static AMOUNT: OnceLock<Regex> = OnceLock::new();
    AMOUNT.get_or_init(|| Regex::new(r"(?:₹|\$|€|£|\b(?:rs\.?|inr|usd))\s?\d|\b\d[\d,]*\.\d{2}\b").unwrap())
}

/// Whether `word` is in `text` as a word of its own, not as a part of a longer one.
fn whole(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        !text[..at].ends_with(char::is_alphanumeric) && !text[at + word.len()..].starts_with(char::is_alphanumeric)
    })
}
