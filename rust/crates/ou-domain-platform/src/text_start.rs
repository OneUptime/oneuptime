//! What a text begins with, whatever the case of its letters.

/// What follows `prefix` in `text`, ASCII's letters compared in any case, as a pattern with `/i`
/// and no `u` does; none when `text` begins with something else. A text may be written in any
/// script, so it is only ever cut between two of its characters.
pub(crate) fn strip_prefix_ascii_case<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    let start = text.get(..prefix.len())?;
    start
        .eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::strip_prefix_ascii_case;

    #[test]
    fn a_prefix_is_found_in_any_case_and_a_text_in_any_script_is_never_cut_inside_a_character() {
        assert_eq!(strip_prefix_ascii_case("FILE://a", "file://"), Some("a"));
        assert_eq!(strip_prefix_ascii_case("file://", "file://"), Some(""));
        assert_eq!(
            strip_prefix_ascii_case("file://ビルド", "file://"),
            Some("ビルド")
        );
        // Each of these has a character that begins before the end of the prefix and ends after it.
        for (text, prefix) in [
            ("ビルド/a.cs", "file://"),
            ("/app/构建/a.cs", "file://"),
            ("сборка/a.cs", "file://"),
            ("ü/é/ö/a.cs", "file://"),
            ("ログイン.example", "https://"),
            ("dbname=売上 host=dw.example.com", "redshift://"),
        ] {
            assert!(!text.is_char_boundary(prefix.len()), "{text}");
            assert_eq!(strip_prefix_ascii_case(text, prefix), None, "{text}");
        }
        assert_eq!(strip_prefix_ascii_case("file:", "file://"), None);
        assert_eq!(strip_prefix_ascii_case("", "file://"), None);
    }
}
