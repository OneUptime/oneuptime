//! Texts as JavaScript reads them, for what a span or a person names a queue with.

/// JavaScript's white space (`String.prototype.trim`).
fn is_js_space(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{85}')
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_space_is_what_javascript_trims() {
        assert_eq!(trim("\u{feff} Orders\u{2028}"), "Orders");
        assert_eq!(trim("\u{85}x\u{85}"), "\u{85}x\u{85}");
        assert_eq!(canonical("  Orders-EU "), "orders-eu");
        assert_eq!(trim_end("a \u{feff}"), "a");
    }
}
