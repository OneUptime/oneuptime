//! Emailed links that stand in for a password, read as Node reads them.

use chrono::{DateTime, Utc};

/// Whether something that stops working at `expires_at` has stopped at `now`
/// (`OneUptimeDate.hasExpired`: unless the whole second `now` falls in ends
/// before `expires_at`).
pub fn has_expired(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let end_of_now_second = now.timestamp().saturating_mul(1000).saturating_add(999);
    expires_at.timestamp_millis() <= end_of_now_second
}

/// Whether `text` is a UUID in its hyphenated form, in any case
/// (`ObjectID.isValidUUID`).
pub fn is_hyphenated_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// JavaScript's `String.prototype.trim`: Unicode white space and the byte order
/// mark, but not U+0085, which Rust's `trim` also takes.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
