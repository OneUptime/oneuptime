//! Text read the way Node reads it, for answers that must match the Node services.

/// JavaScript's `\s`, and what `String.prototype.trim` takes off: Unicode's spaces
/// and line breaks and the byte-order mark, but not U+0085, which Rust's
/// `char::is_whitespace` counts.
pub(crate) fn is_javascript_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_javascript_space)
}

/// `ObjectID.isValidUUID` (`Types/ObjectID.ts`): the hyphenated form only, hex
/// digits in any case. `Uuid::parse_str` also takes the simple, braced and URN
/// forms, which Node refuses.
pub(crate) fn is_hyphenated_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
