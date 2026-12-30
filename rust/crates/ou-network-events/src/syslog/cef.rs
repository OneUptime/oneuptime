//! Common Event Format reader (`Utils/Syslog/CefParser.ts`).
//!
//! ```text
//! CEF:0|Ubiquiti|UniFi Network|9.3.33|401|WiFi Client Disconnected|2|UNIFIhost=Office UDM Pro msg=x
//! ```
//!
//! Seven header fields between pipes, then the extension: key=value pairs, a value running up
//! to the next " key=". A pipe inside a header field is written `\|`, a backslash `\\`; an
//! equals sign inside a value `\=`. A repeated key keeps its first value. Every dimension is
//! bounded and the walk is one pass, as the text is whoever reaches the syslog port's.

use crate::text::{js_len, js_prefix, js_trim};

/// Longest message that is parsed.
pub const MAX_CEF_INPUT_LENGTH: usize = 32768;
/// Most extension pairs one message may add.
pub const MAX_CEF_EXTENSIONS: usize = 100;
/// Longest extension key kept.
pub const MAX_CEF_KEY_LENGTH: usize = 256;
/// Longest value kept whole.
pub const MAX_CEF_VALUE_LENGTH: usize = 4096;
/// How far into a line "CEF:" is looked for.
pub const MAX_CEF_PREFIX_LENGTH: usize = 512;

const CEF_MARKER: &str = "CEF:";
const HEADER_FIELD_COUNT: usize = 7;

/// A CEF message, as read (`ParsedCef`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedCef {
    /// The format's own version: "0" or "1".
    pub version: String,
    /// The device's vendor.
    pub device_vendor: String,
    /// The device's product.
    pub device_product: String,
    /// The product's version.
    pub device_version: String,
    /// The event class id (a signature id).
    pub device_event_class_id: String,
    /// The event's name.
    pub name: String,
    /// As sent: 0 to 10, or a word such as "High".
    pub severity: String,
    /// The extension's pairs, in the order they appear.
    pub extensions: Vec<(String, String)>,
}

pub fn is_cef_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

pub fn is_key_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.' || byte == b'-'
}

/// `findCefStart`: where a CEF message starts in a line - "CEF:", a number and a pipe, at the
/// start, after a space or after a syslog priority, within the first 512 characters.
pub fn find_cef_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;

    while from <= MAX_CEF_PREFIX_LENGTH {
        let at = from + text.get(from..)?.find(CEF_MARKER)?;

        if at > MAX_CEF_PREFIX_LENGTH {
            return None;
        }

        let is_at_word_start = at == 0 || is_cef_whitespace(bytes[at - 1]) || bytes[at - 1] == b'>';
        let first_digit = at + CEF_MARKER.len();
        let mut index = first_digit;

        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }

        if is_at_word_start
            && index > first_digit
            && index - first_digit <= 2
            && bytes.get(index) == Some(&b'|')
        {
            return Some(at);
        }

        from = at + CEF_MARKER.len();
    }

    None
}

/// A value cut to `limit` of JavaScript's characters, never through a surrogate pair.
pub fn cap_value(value: &str, limit: usize) -> String {
    if value.len() <= limit || js_len(value) <= limit {
        return value.to_owned();
    }

    js_prefix(value, limit).to_owned()
}

/// A header field as it was meant: `\|` a pipe, `\\` a backslash.
pub fn unescape_header_field(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }

    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(&next) = characters.peek() {
                if next == '|' || next == '\\' {
                    output.push(next);
                    characters.next();
                    continue;
                }
            }
        }

        output.push(character);
    }

    output
}

fn unescape_extension_value(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }

    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(&next) = characters.peek() {
                let unescaped = match next {
                    '=' | '\\' | '|' => Some(next),
                    'n' => Some('\n'),
                    'r' => Some('\r'),
                    _ => None,
                };

                if let Some(unescaped) = unescaped {
                    output.push(unescaped);
                    characters.next();
                    continue;
                }
            }
        }

        output.push(character);
    }

    output
}

/// Where each pair starts: (key, key start, value start).
pub fn find_extension_keys(extension: &str) -> Vec<(String, usize, usize)> {
    let bytes = extension.as_bytes();
    let length = bytes.len();
    let mut keys = Vec::new();
    let mut index = 0;

    while index < length {
        let is_at_word_start = index == 0 || is_cef_whitespace(bytes[index - 1]);

        if !is_at_word_start || !is_key_character(bytes[index]) {
            index += 1;
            continue;
        }

        let mut end = index;

        while end < length && is_key_character(bytes[end]) {
            end += 1;
        }

        if bytes.get(end) == Some(&b'=') {
            keys.push((extension[index..end].to_owned(), index, end + 1));
            index = end + 1;
            continue;
        }

        index = if end > index { end } else { index + 1 };
    }

    keys
}

fn parse_extensions(extension: &str) -> Vec<(String, String)> {
    let keys = find_extension_keys(extension);
    let mut result: Vec<(String, String)> = Vec::new();

    for (at, (key, _, value_start)) in keys.iter().enumerate() {
        if result.len() >= MAX_CEF_EXTENSIONS {
            break;
        }

        let value_end = keys.get(at + 1).map_or(extension.len(), |next| next.1);

        if key.len() > MAX_CEF_KEY_LENGTH || key == "__proto__" {
            continue;
        }

        if result.iter().any(|(existing, _)| existing == key) {
            continue;
        }

        let raw = js_trim(extension.get(*value_start..value_end).unwrap_or(""));

        result.push((
            key.clone(),
            cap_value(&unescape_extension_value(raw), MAX_CEF_VALUE_LENGTH),
        ));
    }

    result
}

/// Splits a header at the pipes that are not escaped, starting at `start`: the fields, and
/// where what follows the last of `count` fields starts. With `rest_is_last`, a header one
/// pipe short ends with the rest of the line (CEF's severity with no extension).
pub fn split_header(
    message: &str,
    start: usize,
    count: usize,
    rest_is_last: bool,
) -> (Vec<String>, Option<usize>) {
    let bytes = message.as_bytes();
    let mut fields: Vec<String> = Vec::new();
    let mut field_start = start;
    let mut index = start;

    while index < bytes.len() {
        let byte = bytes[index];

        if byte == b'\\' && index + 1 < bytes.len() {
            index += 2;
            continue;
        }

        if byte == b'|' {
            fields.push(message.get(field_start..index).unwrap_or("").to_owned());
            field_start = index + 1;

            if fields.len() == count {
                return (fields, Some(index + 1));
            }
        }

        index += 1;
    }

    if rest_is_last && fields.len() + 1 == count {
        fields.push(message.get(field_start..).unwrap_or("").to_owned());
    }

    (fields, None)
}

/// `parseCef`: the CEF message in a line, `None` when it holds none or fewer than the seven
/// header fields.
pub fn parse_cef(text: &str) -> Option<ParsedCef> {
    let start = find_cef_start(text)?;
    let message = js_prefix(&text[start..], MAX_CEF_INPUT_LENGTH);
    let (fields, extension_start) =
        split_header(message, CEF_MARKER.len(), HEADER_FIELD_COUNT, true);

    if fields.len() < HEADER_FIELD_COUNT {
        return None;
    }

    let header: Vec<String> = fields
        .iter()
        .map(|field| cap_value(js_trim(&unescape_header_field(field)), MAX_CEF_VALUE_LENGTH))
        .collect();

    Some(ParsedCef {
        version: header[0].clone(),
        device_vendor: header[1].clone(),
        device_product: header[2].clone(),
        device_version: header[3].clone(),
        device_event_class_id: header[4].clone(),
        name: header[5].clone(),
        severity: header[6].clone(),
        extensions: match extension_start {
            Some(extension_start) => parse_extensions(message.get(extension_start..).unwrap_or("")),
            None => Vec::new(),
        },
    })
}

/// The syslog severity (0 emergency ... 7 debug) a CEF severity stands for, or `None` for one
/// that is no CEF severity (`cefSeverityToSyslogSeverity`): 0-3 and Low are informational, 4-6
/// and Medium a warning, 7-8 and High an error, 9-10 and Very-High critical.
pub fn cef_severity_to_syslog_severity(severity: &str) -> Option<u8> {
    let value = js_trim(severity).to_lowercase();
    let is_number = (1..=2).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit());
    if is_number {
        let level: u8 = value.parse().ok()?;
        return match level {
            0..=3 => Some(6),
            4..=6 => Some(4),
            7..=8 => Some(3),
            9..=10 => Some(2),
            _ => None,
        };
    }
    match value.as_str() {
        "low" => Some(6),
        "medium" => Some(4),
        "high" => Some(3),
        "very-high" | "very high" => Some(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_read_header_and_extension() {
        let cef = parse_cef(
            "<134>CEF:0|Ubiquiti|UniFi Network|9.3.33|401|WiFi Client Disconnected|2|UNIFIcategory=Monitoring UNIFIhost=Office UDM Pro msg=a\\=b c",
        );

        assert_eq!(
            cef.as_ref().map(|c| c.device_product.as_str()),
            Some("UniFi Network")
        );
        assert_eq!(
            cef.map(|c| c.extensions),
            Some(vec![
                ("UNIFIcategory".to_owned(), "Monitoring".to_owned()),
                ("UNIFIhost".to_owned(), "Office UDM Pro".to_owned()),
                ("msg".to_owned(), "a=b c".to_owned()),
            ])
        );
    }

    #[test]
    fn a_missing_seventh_pipe_leaves_the_severity_the_rest_of_the_line() {
        assert_eq!(
            parse_cef("CEF:0|a|b|c|d|e|High").map(|c| (c.severity, c.extensions.len())),
            Some(("High".to_owned(), 0))
        );
        assert_eq!(parse_cef("CEF:0|a|b|c|d"), None);
    }

    #[test]
    fn the_start_is_found_only_where_a_message_can_start() {
        assert_eq!(find_cef_start("CEF:0|"), Some(0));
        assert_eq!(find_cef_start("x CEF:1|"), Some(2));
        assert_eq!(find_cef_start("xCEF:0|"), None);
        assert_eq!(find_cef_start("CEF:123|"), None);
        assert_eq!(find_cef_start(&format!("{}CEF:0|", " ".repeat(600))), None);
    }

    #[test]
    fn a_repeated_key_keeps_its_first_value() {
        assert_eq!(
            parse_cef("CEF:0|a|b|c|d|e|1|k=1 k=2 __proto__=x").map(|c| c.extensions),
            Some(vec![("k".to_owned(), "1".to_owned())])
        );
    }
}
