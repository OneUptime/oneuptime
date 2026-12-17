//! What Node did with text where the events rely on it: lengths in UTF-16 code units, and
//! JavaScript's `trim`.

/// Whether JavaScript's `String.prototype.trim` removes `c`: white space and line terminators.
/// That is Unicode's White_Space with the byte order mark, which [`char::is_whitespace`]
/// leaves, and without NEL (U+0085), which JavaScript keeps.
pub fn is_js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `text.trim()`, as JavaScript trims.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `text.length` in JavaScript: UTF-16 code units.
pub fn js_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `text.slice(0, length)` in JavaScript, by UTF-16 code units, never ending inside a character
/// that takes two of them (the half JavaScript would keep is no text).
pub fn js_prefix(text: &str, length: usize) -> &str {
    let mut units = 0usize;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > length {
            return text.get(..index).unwrap_or(text);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_as_javascript_does() {
        assert_eq!(js_trim("\u{feff} \t Gi0/1 \u{a0}\n"), "Gi0/1");
        // NEL is no white space to JavaScript.
        assert_eq!(js_trim("\u{85}x\u{85}"), "\u{85}x\u{85}");
    }

    #[test]
    fn counts_and_cuts_in_utf16_code_units() {
        assert_eq!(js_len("ab"), 2);
        assert_eq!(js_len("a😀"), 3);
        assert_eq!(js_prefix("abc", 2), "ab");
        assert_eq!(js_prefix("abc", 9), "abc");
        // Two units would end inside the emoji: it is left out whole.
        assert_eq!(js_prefix("a😀b", 2), "a");
        assert_eq!(js_prefix("a😀b", 3), "a😀");
        assert_eq!(js_prefix("", 0), "");
    }
}
