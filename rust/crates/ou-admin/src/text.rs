//! Text as the Node release reads it.

/// Whether JavaScript's `String.prototype.trim` takes `c` off the ends of a
/// string: its white space and line terminators. Rust's own white space has
/// U+0085 too, and not U+FEFF, which JavaScript's has.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `value.trim()`, as JavaScript trims it.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}

/// A domain as Node keeps one it reads: trimmed and in lower case
/// (`value.toString().trim().toLocaleLowerCase()`), or `""` for none.
pub fn domain_of(value: Option<&str>) -> String {
    value
        .map(|text| js_trim(text).to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_what_javascript_trims_and_nothing_else() {
        assert_eq!(js_trim("\u{feff} \t a b \u{3000}\n"), "a b");
        assert_eq!(js_trim("\u{85}a\u{85}"), "\u{85}a\u{85}");
        assert_eq!(domain_of(Some(" Shared.Acme.com ")), "shared.acme.com");
        assert_eq!(domain_of(None), "");
    }
}
