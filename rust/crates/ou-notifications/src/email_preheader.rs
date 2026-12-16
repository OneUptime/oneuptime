//! An email's preheader: the one line an inbox shows beside the subject before the email is
//! opened (Node's `EmailPreheaderUtil`, `Common/Utils/Email/EmailPreheaderUtil.ts`).

/// `EmailPreheaderUtil.MAX_LENGTH`: the most a preheader says, in JavaScript characters.
pub const MAX_PREHEADER_LENGTH: usize = 160;

/// `EmailPreheaderUtil.build(parts)`: the parts that say something, each once, white space
/// made single spaces, joined by `" · "`, and cut to [`MAX_PREHEADER_LENGTH`] with `…`.
pub fn build<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    build_within(parts, MAX_PREHEADER_LENGTH)
}

/// `EmailPreheaderUtil.build(parts, maxLength)`.
pub fn build_within<'a>(
    parts: impl IntoIterator<Item = Option<&'a str>>,
    max_length: usize,
) -> String {
    let mut cleaned: Vec<String> = Vec::new();
    for part in parts.into_iter().flatten() {
        let normalized = part.split(is_js_white_space).filter(|w| !w.is_empty());
        let normalized = normalized.collect::<Vec<_>>().join(" ");
        if normalized.is_empty() || normalized == "-" || cleaned.contains(&normalized) {
            continue;
        }
        cleaned.push(normalized);
    }
    let joined = cleaned.join(" · ");
    if joined.encode_utf16().count() <= max_length {
        return joined;
    }
    if max_length <= 1 {
        return utf16_prefix(&joined, max_length).to_string();
    }
    format!("{}…", utf16_prefix(&joined, max_length - 1).trim_end())
}

/// The longest start of `text` of at most `units` UTF-16 units (`String.slice(0, units)`,
/// never cutting a character in two).
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0usize;
    for (index, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

/// JavaScript's `\s`: what `part.replace(/\s+/g, " ")` reads as white space.
fn is_js_white_space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_that_say_nothing_or_repeat_are_left_out() {
        assert_eq!(
            build([
                Some("Critical"),
                None,
                Some("  Investigating\n now "),
                Some("-"),
                Some(""),
                Some("Critical"),
                Some("Acme"),
            ]),
            "Critical · Investigating now · Acme"
        );
        assert_eq!(build([None, Some("  ")]), "");
    }

    #[test]
    fn a_long_preheader_is_cut_with_an_ellipsis() {
        let long = "a".repeat(200);
        let built = build([Some(long.as_str())]);
        assert_eq!(built.encode_utf16().count(), MAX_PREHEADER_LENGTH);
        assert!(built.ends_with('…'));
        assert_eq!(build_within([Some("abc def")], 5), "abc…");
        assert_eq!(build_within([Some("abcdef")], 1), "a");
    }
}
