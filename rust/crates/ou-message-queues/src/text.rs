//! Texts as JavaScript reads them, for what a span or a person names a queue with.

/// JavaScript's white space (`String.prototype.trim`).
fn is_js_space(character: char) -> bool {
    ou_config::js::is_whitespace(character)
}

/// `String.prototype.trim`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `text.trim().toLowerCase()` (`canonicalizeEntityValue`).
pub fn canonical(text: &str) -> String {
    trim(text).to_lowercase()
}

/// `String.prototype.trimEnd`.
pub fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// `truncateToLength`: at most `max_length` UTF-16 units, without the high surrogate a cut
/// can leave alone at the end.
pub fn truncate_to_length(value: &str, max_length: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    if units.len() <= max_length {
        return value.to_string();
    }
    let mut clipped = &units[..max_length];
    if let Some(last) = clipped.last() {
        if (0xd800..=0xdbff).contains(last) {
            clipped = &clipped[..clipped.len() - 1];
        }
    }
    String::from_utf16_lossy(clipped)
}

/// JavaScript's `Number(text)`: a decimal (white space around it allowed, none at all read as
/// 0), `Infinity`, or a `0x`, `0o` or `0b` integer; `None` for what it reads as `NaN`.
pub fn js_number(text: &str) -> Option<f64> {
    let text = trim(text);
    if text.is_empty() {
        return Some(0.0);
    }
    let radix = |prefixes: [&str; 2], radix: u32| {
        prefixes
            .iter()
            .find_map(|prefix| text.strip_prefix(prefix))
            .map(|digits| {
                u128::from_str_radix(digits, radix)
                    .ok()
                    .filter(|_| !digits.starts_with(['+', '-']))
                    .map(|value| value as f64)
            })
    };
    if let Some(value) = radix(["0x", "0X"], 16)
        .or_else(|| radix(["0o", "0O"], 8))
        .or_else(|| radix(["0b", "0B"], 2))
    {
        return value;
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned == "Infinity" {
        return Some(if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if !unsigned
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
    {
        return None;
    }
    text.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_counts_utf16_units_and_never_leaves_half_a_character() {
        assert_eq!(truncate_to_length("orders", 100), "orders");
        assert_eq!(truncate_to_length("abcdef", 3), "abc");
        assert_eq!(truncate_to_length("ab\u{1F600}c", 3), "ab");
        assert_eq!(truncate_to_length("ab\u{1F600}c", 4), "ab\u{1F600}");
    }

    #[test]
    fn numbers_read_as_javascript_reads_them() {
        assert_eq!(js_number(""), Some(0.0));
        assert_eq!(js_number(" 12 "), Some(12.0));
        assert_eq!(js_number("1e1"), Some(10.0));
        assert_eq!(js_number("0x10"), Some(16.0));
        assert_eq!(js_number("-0x10"), None);
        assert_eq!(js_number("2.5"), Some(2.5));
        assert_eq!(js_number("5."), Some(5.0));
        assert_eq!(js_number("abc"), None);
        assert_eq!(js_number("inf"), None);
        assert_eq!(js_number("-Infinity"), Some(f64::NEG_INFINITY));
    }

    #[test]
    fn white_space_is_what_javascript_trims() {
        assert_eq!(trim("\u{feff} Orders\u{2028}"), "Orders");
        assert_eq!(trim("\u{85}x\u{85}"), "\u{85}x\u{85}");
        assert_eq!(canonical("  Orders-EU "), "orders-eu");
        assert_eq!(trim_end("a \u{feff}"), "a");
        assert_eq!(truncate_to_length("a😀b", 2), "a");
        assert_eq!(truncate_to_length("abc", 0), "");
    }
}
