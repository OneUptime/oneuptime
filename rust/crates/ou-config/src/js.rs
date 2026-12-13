//! Strings as JavaScript reads them, for values the Node release reads:
//! what `String.prototype.trim` takes away, and lengths and cuts in UTF-16
//! code units, which `length` and `substring` count.

/// Whether `ch` is white space to JavaScript: what `trim` takes away, and
/// what `\s` matches in a regular expression.
pub fn is_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.substring(0, max)`, as the Node release writes it to PostgreSQL: a
/// character the cut splits in two leaves its first half, which Node writes
/// as U+FFFD.
pub fn substring(text: &str, max: usize) -> String {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            let mut cut = text[..index].to_string();
            if units < max {
                cut.push('\u{fffd}');
            }
            return cut;
        }
        units += width;
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_takes_away_what_javascript_takes_away() {
        assert_eq!(trim("\u{feff}\u{a0} value\t\u{3000}"), "value");
        // Not white space to JavaScript, though it is to Rust.
        assert_eq!(trim("\u{85}value\u{85}"), "\u{85}value\u{85}");
        assert_eq!(trim("   "), "");
        assert!(is_whitespace('\u{2005}'));
        assert!(!is_whitespace('x'));
    }

    #[test]
    fn lengths_and_cuts_count_utf16_code_units() {
        assert_eq!(utf16_len("a😀b"), 4);
        assert_eq!(substring("abc", 2), "ab");
        assert_eq!(substring("abc", 5), "abc");
        assert_eq!(substring("a😀b", 3), "a😀");
        // The cut falls inside the pair: its first half, written as U+FFFD.
        assert_eq!(substring("a😀b", 2), "a\u{fffd}");
        assert_eq!(substring("😀", 0), "");
    }
}
