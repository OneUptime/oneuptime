//! Shared HTML and XML escaping helpers.
//!
//! Single-pass byte-sliced encoders that avoid extra allocations when no
//! character needs escaping.

/// Escapes the five HTML characters (`&`, `<`, `>`, `"`, `'`) with `&#39;` for
/// single quotes, suitable for HTML text and quoted attributes.
pub fn escape_html(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&text[pending..i]);
        out.push_str(replacement);
        pending = i + 1;
    }

    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
    out
}

/// Escapes `&`, `<`, `>`, and `"` (leaving `'` unchanged), matching double-quoted
/// HTML attribute escaping (`EmailSize.escapeHtmlAttribute`) and basic HTML escaping.
pub fn escape_html_basic(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        out.push_str(&text[pending..i]);
        out.push_str(replacement);
        pending = i + 1;
    }

    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
    out
}

/// Escapes the five XML predefined entities (`&`, `<`, `>`, `"`, `'` -> `&apos;`), and leaves out
/// what XML 1.0 cannot carry, escaped or not: the control characters but tab, newline and
/// carriage return, `U+FFFE` and `U+FFFF`. With one of them a parser refuses the whole document.
pub fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;

    for (i, c) in text.char_indices() {
        let replacement = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&apos;",
            '\t' | '\n' | '\r' => continue,
            '\0'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => "",
            _ => continue,
        };
        out.push_str(&text[pending..i]);
        out.push_str(replacement);
        pending = i + c.len_utf8();
    }

    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_and_xml_escaping_cover_all_special_characters() {
        assert_eq!(escape_html("plain text"), "plain text");
        assert_eq!(escape_html_basic("plain text"), "plain text");
        assert_eq!(
            escape_html(r#"<a href="x" title='y'>&</a>"#),
            "&lt;a href=&quot;x&quot; title=&#39;y&#39;&gt;&amp;&lt;/a&gt;"
        );
        assert_eq!(
            escape_html_basic(r#"<a href="x" title='y'>&</a>"#),
            "&lt;a href=&quot;x&quot; title='y'&gt;&amp;&lt;/a&gt;"
        );
        assert_eq!(
            escape_xml(r#"<tag attr="x" single='y'>a & b</tag>"#),
            "&lt;tag attr=&quot;x&quot; single=&apos;y&apos;&gt;a &amp; b&lt;/tag&gt;"
        );
        assert_eq!(escape_html("héllo 🌍"), "héllo 🌍");
        assert_eq!(escape_xml("héllo 🌍"), "héllo 🌍");
        assert_eq!(
            escape_xml("\0a\u{8}\u{b} \u{1b}[31mb\u{fffe}\u{ffff}\t\n\r]]>\u{1f}"),
            "a [31mb\t\n\r]]&gt;"
        );
    }
}
