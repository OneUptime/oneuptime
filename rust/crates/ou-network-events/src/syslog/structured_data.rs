//! RFC 5424 structured data read into its parameters, each with where its value sits in the
//! text (`readSyslogStructuredData` of Node's `SyslogMessageParser`), and a value written back
//! as RFC 5424 writes it (`escapeSyslogStructuredDataValue`). A copy of the structured data is
//! put together again from them once scrub rules have changed some of its values
//! (`SyslogRawCopies`, #9039).
//!
//! Structured data is one element after another: `[`, an SD-ID, `name="value"` parameters each
//! after white space, `]`. In a value, `"`, `\` and `]` are written `\"`, `\\` and `\]`, and a
//! backslash before any other character is a backslash (RFC 5424 6.3.3). Devices get it wrong,
//! and a text is read as well as it can be (#9039, #9076):
//!
//! - A `]` inside a quoted value does not end its element, escaped or not.
//! - White space before `]`, an unquoted value (`name=value`), and two parameters written
//!   without a space between them (`a="1"b="2"`) are read as parameters.
//! - An element that does not read with its escapes (a Windows path that ends in a backslash,
//!   `path="C:\"`) is read as written, a value ending at the next quote.
//! - An element that reads neither way ends where its brackets close, and the well-formed
//!   parameters inside it are recovered in one forward pass.
//! - Elements may have spaces between them.
//!
//! Each element is read in a bounded number of forward passes, so this takes time in line with
//! the text. Offsets are byte offsets into the text.

use std::ops::Range;

/// One parameter as the text wrote it: its element's SD-ID and its own name as written, its
/// value with the escapes read, and where that value sits in the text, escapes and all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredDataParam {
    /// The element's SD-ID.
    pub sd_id: String,
    /// The parameter's name.
    pub name: String,
    /// The value, its escapes read.
    pub value: String,
    /// Where the value sits, between its quotes when it has them.
    pub value_span: Range<usize>,
    /// Written `name=value`, without quotes (#9076): a copy put together again quotes what
    /// takes its place.
    pub is_unquoted: bool,
}

/// What [`read_structured_data`] read: the parameters, and where the last element's `]` is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StructuredDataReading {
    /// Every parameter read, element after element.
    pub params: Vec<StructuredDataParam>,
    /// Where the last element's `]` is, or `None` when an element never closes: then all of
    /// the text is the structured data.
    pub close: Option<usize>,
}

/// One element read: its SD-ID, its parameters, and where its `]` is.
struct Element {
    params: Vec<StructuredDataParam>,
    close: usize,
}

/// The text as its characters, each with its byte offset.
struct Text<'a> {
    text: &'a str,
    chars: Vec<(usize, char)>,
}

impl<'a> Text<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            chars: text.char_indices().collect(),
        }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    /// The character at position `i`, when there is one.
    fn at(&self, i: usize) -> Option<char> {
        self.chars.get(i).map(|(_, c)| *c)
    }

    fn is(&self, i: usize, wanted: char) -> bool {
        self.at(i) == Some(wanted)
    }

    fn is_white(&self, i: usize) -> bool {
        self.at(i).is_some_and(is_js_whitespace)
    }

    /// The byte offset of position `i` (the end of the text past its last character).
    fn byte(&self, i: usize) -> usize {
        self.chars
            .get(i)
            .map_or(self.text.len(), |(offset, _)| *offset)
    }

    /// The text from position `from` up to position `to`.
    fn slice(&self, from: usize, to: usize) -> &'a str {
        let (start, end) = (self.byte(from), self.byte(to.max(from)));
        self.text.get(start..end).unwrap_or_default()
    }
}

/// JavaScript's `\s`: what Node's reader takes for white space.
fn is_js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Reads structured data - the text that starts with its first `[`, the message after it or
/// not - into its parameters (`readSyslogStructuredData`). A text that does not start with `[`
/// holds none.
pub fn read_structured_data(structured_data: &str) -> StructuredDataReading {
    if !structured_data.starts_with('[') {
        return StructuredDataReading::default();
    }
    let text = Text::new(structured_data);
    let mut params = Vec::new();
    let mut open = 0usize;
    loop {
        let element = read_element(&text, open, true).or_else(|| read_element(&text, open, false));
        let close = match element {
            Some(element) => {
                params.extend(element.params);
                element.close
            }
            None => {
                let Some(close) = closing_bracket_by_depth(&text, open) else {
                    return StructuredDataReading {
                        params,
                        close: None,
                    };
                };
                if let Some(recovered) = read_element_leniently(&text, open, close) {
                    params.extend(recovered.params);
                }
                close
            }
        };
        let mut next = close + 1;
        while text.is(next, ' ') {
            next += 1;
        }
        if !text.is(next, '[') {
            return StructuredDataReading {
                params,
                close: Some(text.byte(close)),
            };
        }
        open = next;
    }
}

/// One element at the `[` at `open`: `[` SD-ID, then parameters (quoted `name="value"` or
/// unquoted `name=value`, with white space allowed before `]` and none needed after a closing
/// quote), then `]`. `None` when the element does not read cleanly to `]`.
fn read_element(text: &Text<'_>, open: usize, with_escapes: bool) -> Option<Element> {
    let mut position = open + 1;
    while position < text.len() && !text.is(position, ']') && !text.is_white(position) {
        position += 1;
    }
    if position == open + 1 {
        return None;
    }
    let sd_id = text.slice(open + 1, position).to_string();
    let mut params = Vec::new();
    let mut requires_whitespace = true;
    loop {
        if position >= text.len() {
            return None;
        }
        if text.is(position, ']') {
            return Some(Element {
                params,
                close: position,
            });
        }
        let had_whitespace = text.is_white(position);
        if requires_whitespace && !had_whitespace {
            return None;
        }
        while position < text.len() && text.is_white(position) {
            position += 1;
        }
        if position >= text.len() {
            return None;
        }
        // White space before "]" (#9076): [auth@1 user="ada" ].
        if text.is(position, ']') {
            return Some(Element {
                params,
                close: position,
            });
        }
        let name_start = position;
        while position < text.len()
            && !text.is(position, '=')
            && !text.is(position, ']')
            && !text.is(position, '"')
            && !text.is_white(position)
        {
            position += 1;
        }
        if position == name_start || !text.is(position, '=') {
            return None;
        }
        let name = text.slice(name_start, position).to_string();

        if text.is(position + 1, '"') {
            position += 2;
            let value_start = position;
            let mut value = String::new();
            let mut unread = position;
            loop {
                let character = text.at(position)?;
                if character == '"' {
                    break;
                }
                if with_escapes && character == '\\' {
                    let escaped = text.at(position + 1)?;
                    if matches!(escaped, '"' | '\\' | ']') {
                        value.push_str(text.slice(unread, position));
                        value.push(escaped);
                        unread = position + 2;
                    }
                    // Any other character after it: both are kept as they are.
                    position += 2;
                    continue;
                }
                position += 1;
            }
            value.push_str(text.slice(unread, position));
            params.push(StructuredDataParam {
                sd_id: sd_id.clone(),
                name,
                value,
                value_span: text.byte(value_start)..text.byte(position),
                is_unquoted: false,
            });
            // Past the closing quote; a parameter may follow without white space (#9076).
            position += 1;
            requires_whitespace = false;
            continue;
        }

        // An unquoted value (#9076): name=value up to white space or "]".
        position += 1;
        let value_start = position;
        while position < text.len() && !text.is(position, ']') && !text.is_white(position) {
            // A "[" in an unquoted value may open a pair the brackets' depth balances: the
            // lenient reading inside that closing bracket ends the structured data where it
            // always did.
            if text.is(position, '[') {
                return None;
            }
            position += 1;
        }
        params.push(StructuredDataParam {
            sd_id: sd_id.clone(),
            name,
            value: text.slice(value_start, position).to_string(),
            value_span: text.byte(value_start)..text.byte(position),
            is_unquoted: true,
        });
        requires_whitespace = true;
    }
}

/// An element that did not read cleanly from `[` to `]`, read again strictly inside
/// `(open, close)` in one forward pass: every well-formed parameter before or around a slip is
/// kept, and the element still ends at `close`, so no message is cut differently.
fn read_element_leniently(text: &Text<'_>, open: usize, close: usize) -> Option<Element> {
    let mut position = open + 1;
    while position < close && !text.is_white(position) {
        position += 1;
    }
    if position == open + 1 {
        return None;
    }
    let sd_id = text.slice(open + 1, position).to_string();
    let mut params = Vec::new();
    while position < close {
        while position < close && text.is_white(position) {
            position += 1;
        }
        if position >= close {
            break;
        }
        let name_start = position;
        while position < close
            && !text.is(position, '=')
            && !text.is(position, '"')
            && !text.is_white(position)
        {
            position += 1;
        }
        if position == name_start || position >= close || !text.is(position, '=') {
            // A malformed token is skipped, up to the next white space inside the element.
            while position < close && !text.is_white(position) {
                position += 1;
            }
            continue;
        }
        let name = text.slice(name_start, position).to_string();

        if position + 1 < close && text.is(position + 1, '"') {
            position += 2;
            let value_start = position;
            let mut value = String::new();
            let mut unread = position;
            let mut closed_quote = false;
            while position < close {
                let Some(character) = text.at(position) else {
                    break;
                };
                if character == '"' {
                    closed_quote = true;
                    break;
                }
                if character == '\\' {
                    if position + 1 >= close {
                        break;
                    }
                    if let Some(escaped @ ('"' | '\\' | ']')) = text.at(position + 1) {
                        value.push_str(text.slice(unread, position));
                        value.push(escaped);
                        unread = position + 2;
                    }
                    position += 2;
                    continue;
                }
                position += 1;
            }
            if !closed_quote {
                // A quoted value never closed: the parameters already recovered are kept.
                break;
            }
            value.push_str(text.slice(unread, position));
            let value_end = position;
            position += 1;
            if position < close && !text.is_white(position) {
                let mut peek = position;
                while peek < close
                    && !text.is(peek, '=')
                    && !text.is(peek, '"')
                    && !text.is_white(peek)
                {
                    peek += 1;
                }
                if peek == position || peek >= close || !text.is(peek, '=') {
                    // Text that is no parameter glued to the quote (note="it"s"): an unescaped
                    // quote broke the value, which is skipped.
                    position = peek;
                    while position < close && !text.is_white(position) {
                        position += 1;
                    }
                    continue;
                }
            }
            params.push(StructuredDataParam {
                sd_id: sd_id.clone(),
                name,
                value,
                value_span: text.byte(value_start)..text.byte(value_end),
                is_unquoted: false,
            });
            continue;
        }

        // An unquoted value inside (open, close).
        position += 1;
        let value_start = position;
        while position < close && !text.is_white(position) {
            position += 1;
        }
        params.push(StructuredDataParam {
            sd_id: sd_id.clone(),
            name,
            value: text.slice(value_start, position).to_string(),
            value_span: text.byte(value_start)..text.byte(position),
            is_unquoted: true,
        });
    }
    Some(Element { params, close })
}

/// The `]` that closes the element at `open`, its brackets counted.
fn closing_bracket_by_depth(text: &Text<'_>, open: usize) -> Option<usize> {
    let mut depth = 0i64;
    for i in open..text.len() {
        match text.at(i) {
            Some('[') => depth += 1,
            Some(']') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A parameter's value as RFC 5424 writes it between its quotes: `"`, `\` and `]` escaped with
/// a backslash (`escapeSyslogStructuredDataValue`).
pub fn escape_structured_data_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '"' | '\\' | ']') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each parameter: its SD-ID, name and value, and the text its span holds.
    fn read(text: &str) -> Vec<(String, String, String, String, bool)> {
        read_structured_data(text)
            .params
            .into_iter()
            .map(|param| {
                let held = text[param.value_span.clone()].to_string();
                (
                    param.sd_id,
                    param.name,
                    param.value,
                    held,
                    param.is_unquoted,
                )
            })
            .collect()
    }

    fn param(
        sd_id: &str,
        name: &str,
        value: &str,
        held: &str,
        is_unquoted: bool,
    ) -> (String, String, String, String, bool) {
        (
            sd_id.to_string(),
            name.to_string(),
            value.to_string(),
            held.to_string(),
            is_unquoted,
        )
    }

    #[test]
    fn each_parameter_is_read_with_where_its_value_sits() {
        let text = r#"[exampleSDID@32473 iut="3" eventSource="Application"][auth@1 password="s3\"cr\]t"] message"#;
        assert_eq!(
            read(text),
            [
                param("exampleSDID@32473", "iut", "3", "3", false),
                param(
                    "exampleSDID@32473",
                    "eventSource",
                    "Application",
                    "Application",
                    false
                ),
                param("auth@1", "password", r#"s3"cr]t"#, r#"s3\"cr\]t"#, false),
            ]
        );
        let reading = read_structured_data(text);
        assert_eq!(reading.close, text.find("] message"));
    }

    #[test]
    fn what_devices_get_wrong_is_read_as_well_as_it_can_be() {
        // White space before "]", an unquoted value, two parameters with no space between.
        assert_eq!(
            read(r#"[auth@1 user=ada token="t1"code="9" ]"#),
            [
                param("auth@1", "user", "ada", "ada", true),
                param("auth@1", "token", "t1", "t1", false),
                param("auth@1", "code", "9", "9", false),
            ]
        );
        // A "]" inside a quoted value does not end its element.
        assert_eq!(
            read(r#"[a@1 note="x]y"]"#),
            [param("a@1", "note", "x]y", "x]y", false)]
        );
        // A path that ends in a backslash reads as written.
        assert_eq!(
            read(r#"[win@1 path="C:\" user="bob"]"#),
            [
                param("win@1", "path", r"C:\", r"C:\", false),
                param("win@1", "user", "bob", "bob", false),
            ]
        );
        // Spaces between elements.
        assert_eq!(
            read(r#"[a@1 x="1"]  [b@1 y="2"]"#),
            [
                param("a@1", "x", "1", "1", false),
                param("b@1", "y", "2", "2", false),
            ]
        );
    }

    #[test]
    fn a_malformed_element_keeps_its_well_formed_parameters() {
        // An unescaped quote breaks one value; the others are kept.
        assert_eq!(
            read(r#"[a@1 user="ada" note="it"s" key="k1"]"#),
            [
                param("a@1", "user", "ada", "ada", false),
                param("a@1", "key", "k1", "k1", false),
            ]
        );
        // An element that never closes: everything is the structured data.
        let reading = read_structured_data(r#"[a@1 x="1"][b@1 y="2"#);
        assert_eq!(reading.close, None);
        assert_eq!(reading.params.len(), 1);
    }

    #[test]
    fn a_text_that_is_no_structured_data_holds_none() {
        assert_eq!(read_structured_data("- message"), Default::default());
        assert_eq!(read("[]"), []);
    }

    #[test]
    fn values_outside_ascii_have_their_spans_in_bytes() {
        let text = r#"[u@1 name="Zoë" city=Köln]"#;
        assert_eq!(
            read(text),
            [
                param("u@1", "name", "Zoë", "Zoë", false),
                param("u@1", "city", "Köln", "Köln", true),
            ]
        );
    }

    #[test]
    fn a_value_is_written_back_with_rfc_5424_s_escapes() {
        assert_eq!(
            escape_structured_data_value(r#"a"b\c]d"#),
            r#"a\"b\\c\]d"#
        );
        assert_eq!(escape_structured_data_value("[REDACTED]"), r"[REDACTED\]");
    }
}
