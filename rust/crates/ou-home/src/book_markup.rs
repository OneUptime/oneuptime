//! A forgiving tokenizer for the XHTML and XML inside an EPUB, as Node's
//! `Utils/Books/Markup.ts` reads them.
//!
//! EPUB content documents are well-formed XHTML, but the books page treats the book as
//! untrusted input, so this never assumes well-formedness: a stray `<` becomes text, an
//! unterminated tag or comment swallows the rest of the input rather than leaking it through
//! as markup, and attribute values are decoded here so the sanitizer only ever sees plain
//! strings. Nothing here produces HTML; `book_html.rs` holds the allow-list that does.

use crate::js;
use std::collections::HashMap;

/// Maximum open element nesting depth tracked while parsing EPUB XML/XHTML trees.
const MAX_OPEN_TAG_DEPTH: usize = 256;

/// An element's attributes by lower-case name, the first of each name kept, as browsers do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes(Vec<(String, String)>);

impl Attributes {
    /// The value of the attribute `name`, if the element has it.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value.as_str())
    }

    /// The value of the attribute `name` when it has one that is not empty: JavaScript's
    /// truthy `attributes[name]`.
    pub fn non_empty(&self, name: &str) -> Option<&str> {
        self.get(name).filter(|value| !value.is_empty())
    }
}

/// A tag's names: its lower-case local name, without any namespace prefix, and its
/// lower-case qualified name (`epub:type`, `dc:title`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagName {
    pub name: String,
    pub qualified_name: String,
}

/// A piece of markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// Text, its entities resolved.
    Text(String),
    Open {
        tag: TagName,
        attributes: Attributes,
        self_closing: bool,
    },
    Close(TagName),
}

/// The named entities Node's reader resolves (`NAMED_ENTITIES`).
const NAMED_ENTITIES: [(&str, &str); 56] = [
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("shy", "\u{ad}"),
    ("copy", "\u{a9}"),
    ("reg", "\u{ae}"),
    ("trade", "\u{2122}"),
    ("deg", "\u{b0}"),
    ("plusmn", "\u{b1}"),
    ("times", "\u{d7}"),
    ("divide", "\u{f7}"),
    ("middot", "\u{b7}"),
    ("para", "\u{b6}"),
    ("sect", "\u{a7}"),
    ("laquo", "\u{ab}"),
    ("raquo", "\u{bb}"),
    ("lsquo", "\u{2018}"),
    ("rsquo", "\u{2019}"),
    ("sbquo", "\u{201a}"),
    ("ldquo", "\u{201c}"),
    ("rdquo", "\u{201d}"),
    ("bdquo", "\u{201e}"),
    ("ndash", "\u{2013}"),
    ("mdash", "\u{2014}"),
    ("hellip", "\u{2026}"),
    ("bull", "\u{2022}"),
    ("prime", "\u{2032}"),
    ("Prime", "\u{2033}"),
    ("euro", "\u{20ac}"),
    ("pound", "\u{a3}"),
    ("yen", "\u{a5}"),
    ("cent", "\u{a2}"),
    ("larr", "\u{2190}"),
    ("rarr", "\u{2192}"),
    ("uarr", "\u{2191}"),
    ("darr", "\u{2193}"),
    ("harr", "\u{2194}"),
    ("le", "\u{2264}"),
    ("ge", "\u{2265}"),
    ("ne", "\u{2260}"),
    ("asymp", "\u{2248}"),
    ("minus", "\u{2212}"),
    ("frac12", "\u{bd}"),
    ("frac14", "\u{bc}"),
    ("frac34", "\u{be}"),
    ("sup2", "\u{b2}"),
    ("sup3", "\u{b3}"),
    ("micro", "\u{b5}"),
    ("thinsp", "\u{2009}"),
    ("ensp", "\u{2002}"),
    ("emsp", "\u{2003}"),
    ("zwnj", "\u{200c}"),
    ("zwj", "\u{200d}"),
];

fn named_entity(name: &str) -> Option<&'static str> {
    NAMED_ENTITIES
        .iter()
        .find(|(entity, _)| *entity == name)
        .map(|(_, text)| *text)
}

/// The character a numeric reference names, or U+FFFD for one no text may hold: none,
/// a surrogate, past U+10FFFF, or a C0 control other than tab, newline and return.
fn referenced_char(code_point: u32) -> char {
    let control = code_point < 0x20 && !matches!(code_point, 0x09 | 0x0a | 0x0d);
    if code_point == 0 || control {
        return '\u{fffd}';
    }
    char::from_u32(code_point).unwrap_or('\u{fffd}')
}

/// The reference `text` starts with, just after its `&`, as
/// `/&(#[xX][0-9a-fA-F]{1,6}|#[0-9]{1,7}|[A-Za-z][A-Za-z0-9]{1,31});/` reads one: what it
/// stands for, and its length up to and including its `;`.
fn reference_at(text: &str) -> Option<(String, usize)> {
    let run = |from: usize, pattern: fn(&u8) -> bool| {
        text.as_bytes().get(from..).map_or(0, |rest| {
            rest.iter().take_while(|byte| pattern(byte)).count()
        })
    };
    let ends_at = |at: usize| text.as_bytes().get(at) == Some(&b';');
    if text.starts_with("#x") || text.starts_with("#X") {
        let digits = run(2, u8::is_ascii_hexdigit);
        let code = u32::from_str_radix(text.get(2..2 + digits)?, 16).ok()?;
        return ((1..=6).contains(&digits) && ends_at(2 + digits))
            .then(|| (referenced_char(code).to_string(), 3 + digits));
    }
    if text.starts_with('#') {
        let digits = run(1, u8::is_ascii_digit);
        let code = text.get(1..1 + digits)?.parse::<u32>().ok()?;
        return ((1..=7).contains(&digits) && ends_at(1 + digits))
            .then(|| (referenced_char(code).to_string(), 2 + digits));
    }
    let length = 1 + run(1, u8::is_ascii_alphanumeric);
    if !text.starts_with(|c: char| c.is_ascii_alphabetic())
        || !(2..=32).contains(&length)
        || !ends_at(length)
    {
        return None;
    }
    let name = &text[..length];
    // An unknown name stays as it is written.
    let decoded = named_entity(name).map_or_else(|| format!("&{name};"), str::to_string);
    Some((decoded, length + 1))
}

/// Resolves the character references and the named entities books use; anything else that
/// looks like one stays as it is.
pub fn decode_entities(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        decoded.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        match reference_at(after) {
            Some((text, length)) => {
                decoded.push_str(&text);
                rest = &after[length..];
            }
            None => {
                decoded.push('&');
                rest = after;
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// Escapes each character that is special in HTML text or attributes.
pub fn escape_html(value: &str) -> String {
    ou_config::escape::escape_html(value)
}

/// The length of the tag name `text` starts with, `/^[A-Za-z][A-Za-z0-9_.:-]*/` read in a
/// window of 128 characters.
fn tag_name_length(text: &str) -> usize {
    if !text.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return 0;
    }
    text.bytes()
        .take(128)
        .take_while(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
        })
        .count()
}

/// The `>` that ends a tag whose attributes start at `start`, skipping over quoted values
/// so that `title="a>b"` does not end the tag early.
fn find_tag_end(source: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in source.bytes().enumerate().skip(start) {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(at),
            None => {}
        }
    }
    None
}

/// What `/[^\s"'<>/=]/` matches: a character of an attribute's name.
fn is_attribute_name_char(c: char) -> bool {
    !js::is_space(c) && !matches!(c, '"' | '\'' | '<' | '>' | '/' | '=')
}

/// The value after an attribute's name, `/\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))/`:
/// the value and where it ends.
fn attribute_value(source: &str, from: usize) -> Option<(&str, usize)> {
    let rest = source[from..].trim_start_matches(js::is_space);
    let value = rest.strip_prefix('=')?.trim_start_matches(js::is_space);
    let start = source.len() - value.len();
    if let Some(quoted) = value.strip_prefix(['"', '\'']) {
        let quote = &value[..1];
        let end = quoted.find(quote)?;
        return Some((&quoted[..end], start + 1 + end + 1));
    }
    let end = value
        .find(|c: char| js::is_space(c) || matches!(c, '"' | '\'' | '=' | '<' | '>' | '`'))
        .unwrap_or(value.len());
    (end > 0).then(|| (&value[..end], start + end))
}

/// The attributes written in a tag, each name lower-cased and each value decoded.
fn parse_attributes(source: &str) -> Attributes {
    let mut attributes = Attributes::default();
    let mut at = 0;
    while let Some(start) = source[at..]
        .find(is_attribute_name_char)
        .map(|rel| at + rel)
    {
        let name_end = source[start..]
            .find(|c: char| !is_attribute_name_char(c))
            .map_or(source.len(), |rel| start + rel);
        let name = source[start..name_end].to_lowercase();
        let (value, end) = attribute_value(source, name_end).unwrap_or(("", name_end));
        if attributes.get(&name).is_none() {
            attributes.0.push((name, decode_entities(value)));
        }
        at = end;
    }
    attributes
}

/// The markup's text, open tags and close tags in document order. Comments, doctypes, XML
/// declarations and processing instructions are dropped; CDATA is text.
pub fn tokenize(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut text = String::new();
    let flush = |text: &mut String, tokens: &mut Vec<Token>| {
        if !text.is_empty() {
            tokens.push(Token::Text(decode_entities(text)));
            text.clear();
        }
    };
    let mut index = 0;
    while index < source.len() {
        let Some(less_than) = source[index..].find('<').map(|rel| index + rel) else {
            text.push_str(&source[index..]);
            break;
        };
        text.push_str(&source[index..less_than]);
        let tag = &source[less_than..];
        let find_after = |from: usize, marker: &str| {
            source[from..]
                .find(marker)
                .map(|rel| from + rel + marker.len())
        };
        if tag.starts_with("<!--") {
            index = find_after(less_than + 4, "-->").unwrap_or(source.len());
            continue;
        }
        if tag.starts_with("<![CDATA[") {
            let end = find_after(less_than + 9, "]]>");
            let content_end = end.map_or(source.len(), |end| end - 3);
            // Literal text: its ampersands escaped so that decoding leaves it as it is.
            text.push_str(&source[less_than + 9..content_end].replace('&', "&amp;"));
            index = end.unwrap_or(source.len());
            continue;
        }
        let next = tag.as_bytes().get(1);
        if next == Some(&b'!') || next == Some(&b'?') {
            index = find_after(less_than + 2, ">").unwrap_or(source.len());
            continue;
        }
        let is_close = next == Some(&b'/');
        let name_start = less_than + if is_close { 2 } else { 1 };
        let name_end = name_start + tag_name_length(&source[name_start..]);
        if name_end == name_start {
            // Not a tag: the "<" is text.
            text.push('<');
            index = less_than + 1;
            continue;
        }
        // An unterminated tag drops the rest rather than letting it through as text.
        let Some(end) = find_tag_end(source, name_end) else {
            break;
        };
        flush(&mut text, &mut tokens);
        let qualified_name = source[name_start..name_end].to_ascii_lowercase();
        let tag = TagName {
            name: qualified_name
                .rsplit(':')
                .next()
                .unwrap_or_default()
                .to_string(),
            qualified_name,
        };
        if is_close {
            tokens.push(Token::Close(tag));
        } else {
            let attribute_source = &source[name_end..end];
            let unslashed = attribute_source
                .trim_end_matches(js::is_space)
                .strip_suffix('/');
            tokens.push(Token::Open {
                tag,
                attributes: parse_attributes(unslashed.unwrap_or(attribute_source)),
                self_closing: unslashed.is_some(),
            });
        }
        index = end + 1;
    }
    flush(&mut text, &mut tokens);
    tokens
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Child {
    Element(usize),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ElementData {
    tag: TagName,
    attributes: Attributes,
    children: Vec<Child>,
}

/// A document's elements, read as XML: every element needs a close tag or a self-closing
/// slash (an OPF `<meta>` has text), and a close tag that matches nothing open is ignored.
/// The elements are kept in one list, so that no depth of nesting is ever recursed into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    elements: Vec<ElementData>,
}

/// An element of a [`Document`].
#[derive(Debug, Clone, Copy)]
pub struct Element<'a> {
    document: &'a Document,
    index: usize,
}

impl Document {
    /// Reads `source` into its tree of elements.
    pub fn parse(source: &str) -> Self {
        let mut elements = vec![ElementData {
            tag: TagName {
                name: "#root".to_string(),
                qualified_name: "#root".to_string(),
            },
            attributes: Attributes::default(),
            children: Vec::new(),
        }];
        let mut open = vec![0];
        let mut open_counts: HashMap<String, usize> = HashMap::new();
        for token in tokenize(source) {
            let parent = open.last().copied().unwrap_or_default();
            match token {
                Token::Text(text) => elements[parent].children.push(Child::Text(text)),
                Token::Open {
                    tag,
                    attributes,
                    self_closing,
                } => {
                    let index = elements.len();
                    let qualified_name = tag.qualified_name.clone();
                    elements.push(ElementData {
                        tag,
                        attributes,
                        children: Vec::new(),
                    });
                    elements[parent].children.push(Child::Element(index));
                    if !self_closing && open.len() < MAX_OPEN_TAG_DEPTH {
                        *open_counts.entry(qualified_name).or_default() += 1;
                        open.push(index);
                    }
                }
                Token::Close(tag) => {
                    if open_counts.get(&tag.qualified_name).copied().unwrap_or(0) == 0 {
                        continue;
                    }
                    if let Some(depth) = (1..open.len()).rev().find(|&depth| {
                        elements[open[depth]].tag.qualified_name == tag.qualified_name
                    }) {
                        for &idx in &open[depth..] {
                            let name = &elements[idx].tag.qualified_name;
                            if let Some(count) = open_counts.get_mut(name) {
                                *count = count.saturating_sub(1);
                                if *count == 0 {
                                    open_counts.remove(name);
                                }
                            }
                        }
                        open.truncate(depth);
                    }
                }
            }
        }
        Self { elements }
    }

    /// The document itself, whose children are its top-level elements.
    pub fn root(&self) -> Element<'_> {
        Element {
            document: self,
            index: 0,
        }
    }
}

impl<'a> Element<'a> {
    fn data(&self) -> &'a ElementData {
        &self.document.elements[self.index]
    }

    /// Its lower-case local name.
    pub fn name(&self) -> &'a str {
        &self.data().tag.name
    }

    /// Its lower-case qualified name.
    pub fn qualified_name(&self) -> &'a str {
        &self.data().tag.qualified_name
    }

    pub fn attributes(&self) -> &'a Attributes {
        &self.data().attributes
    }

    fn element(&self, index: usize) -> Element<'a> {
        Element {
            document: self.document,
            index,
        }
    }

    /// Its child elements named `name`, in order.
    pub fn child_elements(&self, name: &'a str) -> impl Iterator<Item = Element<'a>> + 'a {
        let element = *self;
        self.data()
            .children
            .iter()
            .filter_map(move |child| match child {
                Child::Element(index) if element.element(*index).name() == name => {
                    Some(element.element(*index))
                }
                _ => None,
            })
    }

    /// Every element under it that `predicate` takes, at any depth, in document order.
    pub fn find_elements(&self, predicate: impl Fn(&Element<'a>) -> bool) -> Vec<Element<'a>> {
        let mut found = Vec::new();
        let mut pending: Vec<std::slice::Iter<'a, Child>> = vec![self.data().children.iter()];
        while let Some(children) = pending.last_mut() {
            match children.next() {
                Some(Child::Element(index)) => {
                    let element = self.element(*index);
                    if predicate(&element) {
                        found.push(element);
                    }
                    pending.push(element.data().children.iter());
                }
                Some(Child::Text(_)) => {}
                None => {
                    pending.pop();
                }
            }
        }
        found
    }

    /// The first element under it that `predicate` takes.
    pub fn find_first(&self, predicate: impl Fn(&Element<'a>) -> bool) -> Option<Element<'a>> {
        self.find_elements(predicate).into_iter().next()
    }

    /// All the text under it, in order.
    pub fn text_content(&self) -> String {
        let mut text = String::new();
        let mut pending: Vec<std::slice::Iter<'a, Child>> = vec![self.data().children.iter()];
        while let Some(children) = pending.last_mut() {
            match children.next() {
                Some(Child::Element(index)) => {
                    pending.push(self.element(*index).data().children.iter());
                }
                Some(Child::Text(piece)) => text.push_str(piece),
                None => {
                    pending.pop();
                }
            }
        }
        text
    }
}

/// `value` with each run of white space one space, and none at either end.
pub fn normalize_whitespace(value: &str) -> String {
    value
        .split(js::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Node's answers to each case: Markup.ts, BookHtml.ts, Zip.ts and Epub.ts run on them.
    pub(crate) fn node_answers() -> Result<Value, serde_json::Error> {
        serde_json::from_str(include_str!("../fixtures/books/node-markup-and-html.json"))
    }

    /// The cases of `function`, each `[input..., Node's answer]`.
    pub(crate) fn cases(answers: &Value, function: &str) -> Result<Vec<Vec<Value>>, String> {
        answers[function]
            .as_array()
            .filter(|cases| !cases.is_empty())
            .map(|cases| {
                cases
                    .iter()
                    .filter_map(|case| case.as_array().cloned())
                    .collect()
            })
            .ok_or(format!("no cases for {function}"))
    }

    pub(crate) fn text(value: &Value) -> &str {
        value.as_str().unwrap_or_default()
    }

    fn attributes_json(attributes: &Attributes) -> Value {
        Value::Object(
            attributes
                .0
                .iter()
                .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                .collect(),
        )
    }

    /// A token as Node's tokenizer writes one.
    fn token_json(token: &Token) -> Value {
        match token {
            Token::Text(text) => json!({ "type": "text", "text": text }),
            Token::Open {
                tag,
                attributes,
                self_closing,
            } => json!({
                "type": "open",
                "name": tag.name,
                "qualifiedName": tag.qualified_name,
                "attributes": attributes_json(attributes),
                "selfClosing": self_closing,
            }),
            Token::Close(tag) => {
                json!({ "type": "close", "name": tag.name, "qualifiedName": tag.qualified_name })
            }
        }
    }

    /// An element as Node's tree holds one.
    fn tree_json(element: Element<'_>) -> Value {
        let children: Vec<Value> = element
            .data()
            .children
            .iter()
            .map(|child| match child {
                Child::Text(text) => Value::String(text.clone()),
                Child::Element(index) => tree_json(element.element(*index)),
            })
            .collect();
        json!({
            "name": element.name(),
            "qualifiedName": element.qualified_name(),
            "attributes": attributes_json(element.attributes()),
            "children": children,
        })
    }

    #[test]
    fn text_is_decoded_and_escaped_as_node_does() -> Result<(), Box<dyn std::error::Error>> {
        let answers = node_answers()?;
        for case in cases(&answers, "decodeEntities")? {
            assert_eq!(
                decode_entities(text(&case[0])),
                text(&case[1]),
                "{}",
                case[0]
            );
        }
        for case in cases(&answers, "escapeHtml")? {
            assert_eq!(escape_html(text(&case[0])), text(&case[1]), "{}", case[0]);
        }
        for case in cases(&answers, "normalizeWhitespace")? {
            assert_eq!(
                normalize_whitespace(text(&case[0])),
                text(&case[1]),
                "{:?}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn markup_is_tokenized_as_node_tokenizes_it() -> Result<(), Box<dyn std::error::Error>> {
        let answers = node_answers()?;
        for case in cases(&answers, "tokenize")? {
            let tokens: Vec<Value> = tokenize(text(&case[0])).iter().map(token_json).collect();
            assert_eq!(Value::Array(tokens), case[1], "{}", case[0]);
        }
        Ok(())
    }

    #[test]
    fn a_document_s_tree_is_node_s() -> Result<(), Box<dyn std::error::Error>> {
        let answers = node_answers()?;
        for case in cases(&answers, "tree")? {
            let document = Document::parse(text(&case[0]));
            assert_eq!(tree_json(document.root()), case[1], "{}", case[0]);
        }

        let document = Document::parse("<a><b>1</b><x><b>2<b>3</b></b></x>t</a><b>4</b>");
        let root = document.root();
        let found: Vec<String> = root
            .find_elements(|element| element.name() == "b")
            .iter()
            .map(Element::text_content)
            .collect();
        assert_eq!(found, ["1", "23", "3", "4"]);
        assert_eq!(
            root.find_first(|element| element.name() == "x")
                .map(|x| x.text_content()),
            Some("23".to_string())
        );
        assert!(root
            .find_first(|element| element.name() == "none")
            .is_none());
        let top = root.child_elements("a").next().ok_or("no a")?;
        assert_eq!(top.child_elements("b").count(), 1);
        assert_eq!(top.text_content(), "123t");
        assert_eq!(top.attributes().get("none"), None);
        Ok(())
    }

    #[test]
    fn deeply_nested_unmatched_close_tags_parse_in_linear_time() {
        let mut hostile = String::with_capacity(200_000);
        for _ in 0..20_000 {
            hostile.push_str("<x>");
        }
        hostile.push_str("<p>ok</p>");
        for _ in 0..20_000 {
            hostile.push_str("</y>");
        }
        let start = std::time::Instant::now();
        let doc = Document::parse(&hostile);
        assert!(doc.root().text_content().contains("ok"));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "Document::parse took {:?}",
            start.elapsed()
        );
    }
}
