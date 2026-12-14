//! What Node's code gets from JavaScript when it reads text, and which this crate reads text
//! the same way with.

/// JavaScript's white space and line terminators, as `String.prototype.trim` and `\s` read
/// them.
pub(crate) fn is_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `text.trim()`.
pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_trimmed_as_javascript_trims_it() {
        assert_eq!(trim("\u{feff}\u{a0} id \u{3000}\n"), "id");
        // NEL is no white space to JavaScript.
        assert_eq!(trim("\u{85}id\u{85}"), "\u{85}id\u{85}");
        assert!(is_space('\u{2028}'));
        assert!(!is_space('x'));
    }
}
