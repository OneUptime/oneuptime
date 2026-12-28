//! HTML that the code writes, with what people and other systems wrote in it as text.

use super::plain_text::{
    decode_character_references, find_end_tag, names_at, parse_start_tag, scan_tag_end,
};
use super::{is_allowed_link_url, render_email_markdown, safe_html_escape};
use std::fmt;
use std::ops::Deref;

/// HTML of our own, put together piece by piece: the markup is written in the code, and what
/// somebody typed goes in as the text it is. HTML from anywhere else has no way in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SafeHtml(String);

impl SafeHtml {
    /// Nothing yet.
    pub const fn new() -> Self {
        Self(String::new())
    }

    /// Markup written in the code.
    pub fn lit(mut self, html: &'static str) -> Self {
        self.0.push_str(html);
        self
    }

    /// `text`, shown as it is.
    pub fn text(mut self, text: &str) -> Self {
        self.0.push_str(&safe_html_escape(text));
        self
    }

    /// `text`, shown as it is and on the lines it has.
    pub fn lines(mut self, text: &str) -> Self {
        self.0.push_str(&with_line_breaks(text));
        self
    }

    /// `text`, shown as it is and on the lines it has, separated by `line_break`.
    pub fn lines_with(mut self, text: &str, line_break: &'static str) -> Self {
        let escaped = safe_html_escape(text)
            .replace("\r\n", "\n")
            .replace(['\r', '\n'], line_break);
        self.0.push_str(&escaped);
        self
    }

    /// Sanitized email HTML rendered from `markdown`.
    pub fn markdown(mut self, markdown: &str) -> Self {
        self.0.push_str(&render_email_markdown(markdown));
        self
    }

    /// A link to `href` with `label`, both escaped.
    pub fn link(mut self, href: &str, label: &str) -> Self {
        self.0.push_str("<a href=\"");
        self.0.push_str(&safe_html_escape(href));
        self.0.push_str("\">");
        self.0.push_str(&safe_html_escape(label));
        self.0.push_str("</a>");
        self
    }

    /// Appends another [`SafeHtml`] fragment.
    pub fn push(mut self, other: &Self) -> Self {
        self.0.push_str(&other.0);
        self
    }

    /// Joins `parts` with a literal HTML `separator` written in the code.
    pub fn join(parts: &[Self], separator: &'static str) -> Self {
        let mut out = Self::new();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                out.0.push_str(separator);
            }
            out.0.push_str(&part.0);
        }
        out
    }

    /// `text` as [`Self::lines`] shows it, for a text whose writer may have put links in it. A link
    /// to a web or mail address stays one (`<a href="https://example.com">Our site</a>`), and a
    /// typed `<br>` breaks the line.
    pub fn text_with_links(mut self, text: &str) -> Self {
        let mut rest = text.trim();
        while let Some(end) = find_end_tag(rest, 0, "a") {
            let after = rest[end..].find('>').map_or(rest.len(), |at| end + at + 1);
            if let Some(link) = open_link(&rest[..end]) {
                self.0.push_str(&with_typed_breaks(&rest[..link.start]));
                self.0.push_str("<a href=\"");
                self.0.push_str(&safe_html_escape(&link.address));
                self.0.push_str("\">");
                self.0.push_str(&with_typed_breaks(link.words));
                self.0.push_str("</a>");
            } else {
                self.0.push_str(&with_typed_breaks(&rest[..after]));
            }
            rest = &rest[after..];
        }
        self.0.push_str(&with_typed_breaks(rest));
        self
    }

    /// The HTML.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The HTML, on its own.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl Deref for SafeHtml {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for SafeHtml {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SafeHtml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<&str> for SafeHtml {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<str> for SafeHtml {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<String> for SafeHtml {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl PartialEq<SafeHtml> for &str {
    fn eq(&self, other: &SafeHtml) -> bool {
        *self == other.0
    }
}

impl PartialEq<SafeHtml> for str {
    fn eq(&self, other: &SafeHtml) -> bool {
        self == other.0
    }
}

impl PartialEq<SafeHtml> for String {
    fn eq(&self, other: &SafeHtml) -> bool {
        *self == other.0
    }
}

/// A link that a text ends in the middle of: `<a href="address">words`.
struct OpenLink<'a> {
    /// Where its tag starts.
    start: usize,
    address: String,
    words: &'a str,
}

/// The link `text` ends in, when it leads to a web or mail address and has words to click on.
fn open_link(text: &str) -> Option<OpenLink<'_>> {
    let start = text
        .rmatch_indices('<')
        .map(|(at, _)| at)
        .find(|&at| names_at(text, at + 1, "a"))?;
    let words_from = scan_tag_end(text, start + 1)?;
    let href = parse_start_tag(&text[start..words_from]).href?;
    let address = decode_character_references(href.trim());
    let words = &text[words_from..];
    (is_allowed_link_url(&address) && !words.trim().is_empty()).then_some(OpenLink {
        start,
        address,
        words,
    })
}

/// `text` escaped, with a line break for each of its own.
fn with_line_breaks(text: &str) -> String {
    safe_html_escape(text)
        .replace("\r\n", "\n")
        .replace(['\r', '\n'], "<br/>")
}

/// [`with_line_breaks`], where a typed `<br>` is one too, together with the line break after it.
fn with_typed_breaks(text: &str) -> String {
    let mut lines = text.replace("\r\n", "\n");
    for typed in ["<br>", "<br/>", "<br />", "<BR>", "<BR/>", "<BR />"] {
        lines = lines
            .replace(&format!("{typed}\n"), "\n")
            .replace(typed, "\n");
    }
    with_line_breaks(&lines)
}
