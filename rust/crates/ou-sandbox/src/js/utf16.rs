//! UTF-16 code-unit indexing helpers matching ECMAScript `String` semantics.

use std::cmp::Ordering;

/// Which of two texts comes first by their UTF-16 code units, as JavaScript orders them: as by
/// their bytes, but for the characters of two units, which come before those from U+E000 on.
pub fn utf16_cmp(a: &str, b: &str) -> Ordering {
    match a.bytes().zip(b.bytes()).find(|(a, b)| a != b) {
        None => a.len().cmp(&b.len()),
        Some((0xF0.., 0xEE | 0xEF)) => Ordering::Less,
        Some((0xEE | 0xEF, 0xF0..)) => Ordering::Greater,
        Some((a, b)) => a.cmp(&b),
    }
}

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

/// Converts a UTF-8 byte offset in `s` into its UTF-16 code-unit offset.
pub fn byte_to_utf16(s: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(s.len());
    let mut end = clamped;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].encode_utf16().count()
}

/// Returns the UTF-16 code unit at `index` (`s.charCodeAt(index)`).
pub fn code_unit_at(s: &str, index: usize) -> Option<u16> {
    s.encode_utf16().nth(index)
}

/// Returns the Unicode code point starting at UTF-16 index `index` (`s.codePointAt(index)`).
pub fn code_point_at(s: &str, index: usize) -> Option<u32> {
    let mut units = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if index == units {
            return Some(u32::from(ch));
        }
        if len == 2 && index == units + 1 {
            // Low surrogate code unit when indexed at the second half of a pair.
            let mut buf = [0u16; 2];
            ch.encode_utf16(&mut buf);
            return Some(u32::from(buf[1]));
        }
        units += len;
    }
    None
}

/// Returns the single UTF-16 code unit at `index` as a Rust `String`
/// (`s[index]` / `s.charAt(index)`). A lone surrogate half maps to U+FFFD
/// because Rust strings hold valid UTF-8.
pub fn char_string_at(s: &str, index: usize) -> Option<String> {
    let unit = code_unit_at(s, index)?;
    let ch = char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}');
    Some(ch.to_string())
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

/// Where the first character that starts at `unit_index` or later is, in bytes and in UTF-16 code
/// units.
fn first_character_from(s: &str, unit_index: usize) -> (usize, usize) {
    let mut units = 0;
    for (byte_idx, ch) in s.char_indices() {
        if units >= unit_index {
            return (byte_idx, units);
        }
        units += ch.len_utf16();
    }
    (s.len(), units)
}

/// `String.prototype.indexOf` using UTF-16 code-unit positions, in time that grows with both texts.
pub fn utf16_index_of(haystack: &str, needle: &str, from_unit: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from_unit.min(utf16_len(haystack)));
    }
    let (from, units) = first_character_from(haystack, from_unit);
    let found = haystack[from..].find(needle)?;
    Some(units + utf16_len(&haystack[from..from + found]))
}

/// `String.prototype.lastIndexOf` using UTF-16 code-unit positions, in time that grows with both
/// texts.
pub fn utf16_last_index_of(
    haystack: &str,
    needle: &str,
    from_unit: Option<usize>,
) -> Option<usize> {
    if needle.is_empty() {
        let units = utf16_len(haystack);
        return Some(from_unit.map_or(units, |from| from.min(units)));
    }
    // It starts there at the latest, and ends so much later.
    let last = from_unit.map_or(haystack.len(), |from| utf16_to_byte_floor(haystack, from));
    let end = haystack.floor_char_boundary(last.saturating_add(needle.len()));
    let found = haystack[..end].rfind(needle)?;
    Some(utf16_len(&haystack[..found]))
}

/// `String.prototype.startsWith` using UTF-16 code-unit positions.
pub fn utf16_starts_with(haystack: &str, needle: &str, from_unit: usize) -> bool {
    let (from, units) = first_character_from(haystack, from_unit);
    // No text begins between the two units of one character.
    needle.is_empty() || (units == from_unit && haystack[from..].starts_with(needle))
}

/// `String.prototype.endsWith` using UTF-16 code-unit end position.
pub fn utf16_ends_with(haystack: &str, needle: &str, end_unit: usize) -> bool {
    let (end, units) = first_character_from(haystack, end_unit);
    needle.is_empty() || (units <= end_unit && haystack[..end].ends_with(needle))
}

/// The UTF-16 code units of `s`, each as a text.
pub fn utf16_units_as_strings(s: &str) -> impl Iterator<Item = String> + '_ {
    s.encode_utf16().map(|unit| {
        char::from_u32(u32::from(unit))
            .unwrap_or('\u{fffd}')
            .to_string()
    })
}
