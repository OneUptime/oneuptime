//! Text as the Node release reads it.

/// `value.trim()`, as JavaScript trims it (`ou_config::js::trim`).
pub fn js_trim(value: &str) -> &str {
    ou_config::js::trim(value)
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
