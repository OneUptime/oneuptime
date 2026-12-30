//! UTF-16 code-unit indexing helpers matching ECMAScript `String` semantics.

/// Length of `s` in UTF-16 code units (`s.length` in JavaScript).
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Converts a UTF-16 code-unit index into the corresponding UTF-8 byte offset
/// in `s` (clamped to `s.len()`). If `unit_index` falls in the middle of a
/// surrogate pair, returns the byte offset of the character containing it.
pub fn utf16_to_byte_floor(s: &str, unit_index: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > unit_index {
            return byte_idx;
        }
        units += len;
    }
    s.len()
}

/// Slices `s` by UTF-16 code-unit range `[start, end)`. Whole surrogate pairs
/// remain intact; a surrogate split at either boundary becomes U+FFFD.
pub fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    char::decode_utf16(units[start..end].iter().copied())
        .map(|r| r.unwrap_or('\u{fffd}'))
        .collect()
}
