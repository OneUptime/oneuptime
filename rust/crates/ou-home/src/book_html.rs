//! Turns an EPUB content document into HTML that is safe to insert into oneuptime.com, as
//! Node's `Utils/Books/BookHtml.ts` does.
//!
//! The book is fetched from another origin at runtime, so its markup is untrusted: whatever
//! it contains ends up in `innerHTML` on the books page. This is therefore an allow-list, not
//! a block-list. Only structural text elements survive; every attribute is rebuilt from a
//! validated value; class names and ids are namespaced so the book can never collide with the
//! site's own CSS, scripts or anchors; and links are either rewritten to in-book targets,
//! limited to http(s)/mailto, or removed.

use crate::book_markup::{escape_html, tokenize, Attributes, Token};
use crate::js;
use std::collections::HashMap;

/// A link to a section of the book, and to a fragment inside it as the book wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalLink {
    pub section_id: String,
    pub fragment: Option<String>,
}

/// Where a link of the book goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookLink {
    Internal(InternalLink),
    External(String),
}

/// What a section is sanitized with: its id, which namespaces the ids inside it, and what
/// resolves a relative link (known to carry no scheme) to a section of the book, if any.
pub struct HtmlOptions<'a> {
    pub section_id: &'a str,
    pub resolve_relative_link: &'a dyn Fn(&str) -> Option<InternalLink>,
}

impl std::fmt::Debug for HtmlOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HtmlOptions")
            .field("section_id", &self.section_id)
            .finish_non_exhaustive()
    }
}

/// Elements whose content is removed together with the element.
const DROPPED_WITH_CONTENT: &[&str] = &[
    "applet",
    "area",
    "audio",
    "base",
    "button",
    "canvas",
    "datalist",
    "dialog",
    "embed",
    "form",
    "frame",
    "frameset",
    "head",
    "iframe",
    "img",
    "input",
    "link",
    "map",
    "math",
    "meta",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "option",
    "param",
    "picture",
    "portal",
    "script",
    "select",
    "slot",
    "source",
    "style",
    "svg",
    "template",
    "textarea",
    "title",
    "track",
    "video",
    "xmp",
    "plaintext",
];

/// HTML's void elements, which never have content, with or without a closing slash.
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// The elements kept, and the attributes of its own each may keep.
const ALLOWED_ELEMENTS: &[(&str, &[&str])] = &[
    ("a", &["href"]),
    ("abbr", &["title"]),
    ("article", &[]),
    ("aside", &[]),
    ("b", &[]),
    ("blockquote", &[]),
    ("br", &[]),
    ("caption", &[]),
    ("cite", &[]),
    ("code", &[]),
    ("dd", &[]),
    ("del", &[]),
    ("dfn", &[]),
    ("div", &[]),
    ("dl", &[]),
    ("dt", &[]),
    ("em", &[]),
    ("figcaption", &[]),
    ("figure", &[]),
    ("footer", &[]),
    ("h1", &[]),
    ("h2", &[]),
    ("h3", &[]),
    ("h4", &[]),
    ("h5", &[]),
    ("h6", &[]),
    ("header", &[]),
    ("hr", &[]),
    ("i", &[]),
    ("ins", &[]),
    ("kbd", &[]),
    ("li", &["value"]),
    ("mark", &[]),
    ("ol", &["start", "reversed"]),
    ("p", &[]),
    ("pre", &[]),
    ("q", &[]),
    ("s", &[]),
    ("samp", &[]),
    ("section", &[]),
    ("small", &[]),
    ("span", &[]),
    ("strong", &[]),
    ("sub", &[]),
    ("sup", &[]),
    ("table", &[]),
    ("tbody", &[]),
    ("td", &["colspan", "rowspan"]),
    ("tfoot", &[]),
    ("th", &["colspan", "rowspan", "scope"]),
    ("thead", &[]),
    ("tr", &[]),
    ("u", &[]),
    ("ul", &[]),
    ("var", &[]),
];

const MAX_DEPTH: usize = 48;
const MAX_CLASSES: usize = 8;

fn allowed_attributes(name: &str) -> Option<&'static [&'static str]> {
    ALLOWED_ELEMENTS
        .iter()
        .find(|(element, _)| *element == name)
        .map(|(_, attributes)| *attributes)
}

/// `text` is one ASCII letter, then at most `rest` of the characters `more` takes.
fn letter_then(text: &str, rest: usize, more: fn(u8) -> bool) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.len() <= 1 + rest
        && text.bytes().skip(1).all(more)
}

/// `/^[a-z0-9][a-z0-9-]{0,63}$/`
pub fn is_valid_section_id(section_id: &str) -> bool {
    let lower_alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    section_id.bytes().next().is_some_and(lower_alphanumeric)
        && section_id.len() <= 64
        && section_id
            .bytes()
            .all(|byte| lower_alphanumeric(byte) || byte == b'-')
}

/// The id an element with `id` inside section `section_id` is given on the page; the reader
/// finds the page a link points at with the same id (`data-book-anchor`).
pub fn book_anchor_id(section_id: &str, id: &str) -> Option<String> {
    let trimmed = js::trim(id);
    // `/^[A-Za-z][A-Za-z0-9_.:-]{0,79}$/`
    let valid_id = letter_then(trimmed, 79, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
    });
    (valid_id && is_valid_section_id(section_id))
        .then(|| format!("bk-{section_id}--{}", trimmed.replace(['.', ':'], "-")))
}

/// The book's class names that are plain identifiers, at most eight, each `bk-` and
/// lower-case.
fn book_class_names(value: &str) -> String {
    let mut classes: Vec<String> = Vec::new();
    for token in value.split(js::is_space) {
        // `/^[A-Za-z][A-Za-z0-9_-]{0,39}$/`
        if letter_then(token, 39, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
        }) {
            let class_name = format!("bk-{}", token.to_ascii_lowercase());
            if !classes.contains(&class_name) {
                classes.push(class_name);
            }
        }
        if classes.len() >= MAX_CLASSES {
            break;
        }
    }
    classes.join(" ")
}

/// A link's scheme, lower-case. Browsers ignore ASCII white space and control characters
/// inside a scheme (`java\tscript:`), so they go before it is read.
fn scheme_of(href: &str) -> Option<String> {
    let compact: String = href.chars().filter(|&c| c > ' ' && c != '\u{7f}').collect();
    // `/^([a-zA-Z][a-zA-Z0-9+.-]*):/`
    let (scheme, _) = compact.split_once(':')?;
    letter_then(scheme, usize::MAX - 1, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')
    })
    .then(|| scheme.to_ascii_lowercase())
}

/// An http(s) or mailto link as the URL standard writes it; `None` for any other.
pub fn safe_external_href(href: &str) -> Option<String> {
    let scheme = scheme_of(href)?;
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
        return None;
    }
    url::Url::parse(js::trim(href))
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
        .map(String::from)
}

/// Where `href` goes: a fragment of this section, a safe external page, or a section the
/// options resolve it to.
pub fn resolve_book_link(href: &str, options: &HtmlOptions<'_>) -> Option<BookLink> {
    let trimmed = js::trim(href);
    if trimmed.is_empty() {
        return None;
    }
    if let Some(fragment) = trimmed.strip_prefix('#') {
        return Some(BookLink::Internal(InternalLink {
            section_id: options.section_id.to_string(),
            fragment: (!fragment.is_empty()).then(|| fragment.to_string()),
        }));
    }
    if scheme_of(trimmed).is_some() || trimmed.starts_with("//") {
        return safe_external_href(trimmed).map(BookLink::External);
    }
    (options.resolve_relative_link)(trimmed).map(BookLink::Internal)
}

/// `/^[A-Za-z]{2,3}(-[A-Za-z0-9]{1,8}){0,3}$/`
fn is_lang(value: &str) -> bool {
    let mut parts = value.split('-');
    let primary = parts.next().unwrap_or_default();
    let subtags: Vec<&str> = parts.collect();
    (2..=3).contains(&primary.len())
        && primary.bytes().all(|byte| byte.is_ascii_alphabetic())
        && subtags.len() <= 3
        && subtags.iter().all(|subtag| {
            (1..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// The first `units` UTF-16 code units of `value`, as JavaScript's `slice` takes them (a
/// character it would cut in half is left out).
fn utf16_prefix(value: &str, units: usize) -> &str {
    let mut taken = 0;
    for (at, c) in value.char_indices() {
        taken += c.len_utf16();
        if taken > units {
            return &value[..at];
        }
    }
    value
}

/// The element's name on the page (an `a` that goes nowhere safe is a `span`) and its
/// attributes, each rebuilt from a validated value.
fn build_attributes(
    name: &str,
    attributes: &Attributes,
    options: &HtmlOptions<'_>,
) -> (String, String) {
    let mut output: Vec<(&str, String)> = Vec::new();
    let mut output_name = name.to_string();

    if let Some(class) = attributes.non_empty("class") {
        let classes = book_class_names(class);
        if !classes.is_empty() {
            output.push(("class", classes));
        }
    }
    if let Some(id) = attributes
        .non_empty("id")
        .and_then(|id| book_anchor_id(options.section_id, id))
    {
        output.push(("id", id));
    }
    let lang = attributes
        .non_empty("lang")
        .or_else(|| attributes.non_empty("xml:lang"));
    if let Some(lang) = lang.filter(|lang| is_lang(lang)) {
        output.push(("lang", lang.to_string()));
    }

    for &attribute in allowed_attributes(name).unwrap_or_default() {
        let Some(value) = attributes.get(attribute).filter(|_| attribute != "href") else {
            continue;
        };
        let trimmed = js::trim(value);
        let integer =
            (1..=4).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit());
        if matches!(attribute, "colspan" | "rowspan" | "start" | "value") && integer {
            output.push((attribute, js::parse_int(trimmed).to_string()));
        } else if attribute == "scope" && matches!(trimmed, "row" | "col" | "rowgroup" | "colgroup")
        {
            output.push((attribute, trimmed.to_string()));
        } else if attribute == "reversed" {
            output.push((attribute, "reversed".to_string()));
        } else if attribute == "title" {
            output.push((attribute, utf16_prefix(value, 200).to_string()));
        }
    }

    if name == "a" {
        let link = attributes
            .non_empty("href")
            .and_then(|href| resolve_book_link(href, options));
        match link {
            Some(BookLink::External(href)) => {
                output.push(("href", href));
                output.push(("rel", "noopener noreferrer".to_string()));
                output.push(("target", "_blank".to_string()));
            }
            Some(BookLink::Internal(link)) if is_valid_section_id(&link.section_id) => {
                output.push(("href", format!("#read/{}", link.section_id)));
                let anchor = link
                    .fragment
                    .as_deref()
                    .and_then(|fragment| book_anchor_id(&link.section_id, fragment));
                output.push(("data-book-section", link.section_id));
                if let Some(anchor) = anchor {
                    output.push(("data-book-anchor", anchor));
                }
            }
            // A link that goes nowhere safe keeps its text and loses its behaviour.
            _ => output_name = "span".to_string(),
        }
    }

    let html = output
        .iter()
        .map(|(attribute, value)| format!(" {attribute}=\"{}\"", escape_html(value)))
        .collect();
    (output_name, html)
}

/// An element open in the source, and its name on the page: `None` when it was unwrapped.
struct OpenElement {
    source_name: String,
    output_name: Option<String>,
}

/// Maximum number of open elements tracked on the sanitizer stack (well above [`MAX_DEPTH`])
/// so deeply nested unknown tags cannot cause quadratic scans or unbounded stack growth.
const MAX_STACK_DEPTH: usize = 256;

/// The document's text and allow-listed elements, as HTML safe to put on the page.
pub fn sanitize_book_html(markup: &str, options: &HtmlOptions<'_>) -> String {
    let mut stack: Vec<OpenElement> = Vec::new();
    let mut open_counts: HashMap<String, usize> = HashMap::new();
    let mut html = String::new();
    let mut output_depth = 0;
    // While set, tokens are skipped until the element's matching close tag.
    let mut dropping: Option<(String, usize)> = None;

    for token in tokenize(markup) {
        if let Some((name, depth)) = dropping.as_mut() {
            match &token {
                Token::Open {
                    tag, self_closing, ..
                } if tag.name == *name && !self_closing => *depth += 1,
                Token::Close(tag) if tag.name == *name => {
                    *depth -= 1;
                    if *depth == 0 {
                        dropping = None;
                    }
                }
                _ => {}
            }
            continue;
        }

        match token {
            Token::Text(text) => html.push_str(&escape_html(&text)),
            Token::Open {
                tag,
                attributes,
                self_closing,
            } => {
                let void = VOID_ELEMENTS.contains(&tag.name.as_str());
                let hidden = attributes.get("hidden").is_some();
                if DROPPED_WITH_CONTENT.contains(&tag.name.as_str()) || hidden {
                    if !self_closing && !void {
                        dropping = Some((tag.name, 1));
                    }
                    continue;
                }
                let allowed = allowed_attributes(&tag.name).is_some()
                    && output_depth < MAX_DEPTH
                    && stack.len() < MAX_STACK_DEPTH;
                if tag.name == "br" || tag.name == "hr" {
                    if allowed {
                        let (_, attributes) = build_attributes(&tag.name, &attributes, options);
                        html.push_str(&format!("<{}{attributes}>", tag.name));
                    }
                    continue;
                }
                if !allowed {
                    // Unknown or too deeply nested: the content stays, the element goes.
                    if !self_closing && !void && stack.len() < MAX_STACK_DEPTH {
                        *open_counts.entry(tag.name.clone()).or_default() += 1;
                        stack.push(OpenElement {
                            source_name: tag.name,
                            output_name: None,
                        });
                    }
                    continue;
                }
                let (output_name, attributes) = build_attributes(&tag.name, &attributes, options);
                html.push_str(&format!("<{output_name}{attributes}>"));
                if self_closing {
                    html.push_str(&format!("</{output_name}>"));
                } else {
                    *open_counts.entry(tag.name.clone()).or_default() += 1;
                    stack.push(OpenElement {
                        source_name: tag.name,
                        output_name: Some(output_name),
                    });
                    output_depth += 1;
                }
            }
            // A close tag closes everything opened since its matching open tag.
            Token::Close(tag) => {
                if open_counts.get(&tag.name).copied().unwrap_or(0) == 0 {
                    continue;
                }
                let Some(at) = stack.iter().rposition(|open| open.source_name == tag.name) else {
                    continue;
                };
                for open in stack.drain(at..).rev() {
                    if let Some(count) = open_counts.get_mut(&open.source_name) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            open_counts.remove(&open.source_name);
                        }
                    }
                    if let Some(name) = open.output_name {
                        html.push_str(&format!("</{name}>"));
                        output_depth -= 1;
                    }
                }
            }
        }
    }
    for open in stack.into_iter().rev() {
        if let Some(name) = open.output_name {
            html.push_str(&format!("</{name}>"));
        }
    }
    js::trim(&html).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book_markup::tests::{cases, node_answers, text};
    use serde_json::{json, Value};

    /// The resolver Node's answers were given: `ch2.xhtml` is section ch2, `bad.xhtml` a
    /// section with an id no page may have, anything else no section.
    fn resolve(href: &str) -> Option<InternalLink> {
        if let Some(rest) = href.strip_prefix("ch2.xhtml") {
            return Some(InternalLink {
                section_id: "ch2".to_string(),
                fragment: rest
                    .split_once('#')
                    .map(|(_, fragment)| fragment.to_string()),
            });
        }
        href.starts_with("bad.xhtml").then(|| InternalLink {
            section_id: "Bad Id".to_string(),
            fragment: None,
        })
    }

    const OPTIONS: HtmlOptions<'static> = HtmlOptions {
        section_id: "s1",
        resolve_relative_link: &resolve,
    };

    /// A link as Node's resolver writes one.
    fn link_json(link: Option<BookLink>) -> Value {
        match link {
            None => Value::Null,
            Some(BookLink::External(href)) => json!({ "kind": "external", "href": href }),
            Some(BookLink::Internal(link)) => {
                let mut written = json!({ "kind": "internal", "sectionId": link.section_id });
                if let Some(fragment) = link.fragment {
                    written["fragment"] = Value::String(fragment);
                }
                written
            }
        }
    }

    #[test]
    fn a_section_is_sanitized_as_node_sanitizes_it() -> Result<(), Box<dyn std::error::Error>> {
        let answers = node_answers()?;
        for case in cases(&answers, "sanitize")? {
            assert_eq!(
                sanitize_book_html(text(&case[0]), &OPTIONS),
                text(&case[1]),
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn ids_and_links_are_checked_as_node_checks_them() -> Result<(), Box<dyn std::error::Error>> {
        let answers = node_answers()?;
        for case in cases(&answers, "isValidSectionId")? {
            assert_eq!(
                Value::Bool(is_valid_section_id(text(&case[0]))),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&answers, "bookAnchorId")? {
            let anchor = book_anchor_id(text(&case[0]), text(&case[1]));
            assert_eq!(
                anchor.map_or(Value::Null, Value::String),
                case[2],
                "{:?}",
                case
            );
        }
        for case in cases(&answers, "safeExternalHref")? {
            let href = safe_external_href(text(&case[0]));
            assert_eq!(
                href.map_or(Value::Null, Value::String),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&answers, "resolveBookLink")? {
            assert_eq!(
                link_json(resolve_book_link(text(&case[0]), &OPTIONS)),
                case[1],
                "{}",
                case[0]
            );
        }
        assert!(format!("{OPTIONS:?}").contains("s1"));
        Ok(())
    }

    #[test]
    fn deeply_nested_unmatched_close_tags_sanitize_in_linear_time() {
        let mut hostile = String::with_capacity(200_000);
        for _ in 0..20_000 {
            hostile.push_str("<x>");
        }
        hostile.push_str("<p>ok</p>");
        for _ in 0..20_000 {
            hostile.push_str("</y>");
        }
        let start = std::time::Instant::now();
        let out = sanitize_book_html(&hostile, &OPTIONS);
        assert!(out.contains("ok"));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "sanitize_book_html took {:?}",
            start.elapsed()
        );
    }
}
