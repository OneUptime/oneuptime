//! A regular expression that somebody wrote, as ClickHouse is asked it.

use std::borrow::Cow;

/// `pattern` as `match()` and `extract()` are asked it.
///
/// Before it runs a pattern, ClickHouse searches for a text that every match has. It takes a wrong
/// one from brackets that begin with `]`, and where a repeat follows a quote or a character of
/// several bytes (`caf\u{e9}?`), and then finds too little. It takes none if there is an
/// alternative, even one that nothing matches. That one stands in front: so a pattern with a
/// mistake in it stays one, and is refused.
pub fn pattern_for_clickhouse(pattern: &str) -> Cow<'_, str> {
    let is_misread = ["[]", "[^]", "\\Q"]
        .iter()
        .any(|part| pattern.contains(part));
    if pattern.is_ascii() && !is_misread {
        return Cow::Borrowed(pattern);
    }
    Cow::Owned(format!("[^\\s\\S]|{pattern}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickhouse_is_asked_in_a_form_it_does_not_misread() {
        for (pattern, asked) in [
            (r#"{"level":"error""#, r#"{"level":"error""#),
            (r"[\w-.]+", r"[\w-.]+"),
            ("caf\u{e9}?", "[^\\s\\S]|caf\u{e9}?"),
            ("[]a]x", r"[^\s\S]|[]a]x"),
            ("[^]a]x", r"[^\s\S]|[^]a]x"),
            (r"\Qa.b\E?", r"[^\s\S]|\Qa.b\E?"),
        ] {
            assert_eq!(pattern_for_clickhouse(pattern), asked);
        }
    }
}
