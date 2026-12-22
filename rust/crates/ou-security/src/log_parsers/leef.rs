//! Log Event Extended Format reader (`Utils/Syslog/LeefParser.ts`).
//!
//! ```text
//! LEEF:1.0|Microsoft|MSExchange|4.0 SP1|15345|src=10.50.1.1<TAB>dst=2.10.20.20<TAB>spt=1200
//! LEEF:2.0|Lancope|StealthWatch|1.0|41|^|src=10.0.1.8^dst=10.0.0.5^sev=5
//! ```
//!
//! Five header fields, then key=value attributes split by a tab in LEEF 1.0; LEEF 2.0 names
//! its separator in a sixth field (one character, or its code in hex). A product that says
//! it separates with a tab and has none separates with spaces: its values then run to the
//! next " key=", as CEF's do. A repeated key keeps its first value.

use super::cef::{
    cap_value, find_extension_keys, is_cef_whitespace, split_header, unescape_header_field,
};
use super::js::{js_len, js_prefix, js_trim};

/// Longest message that is parsed.
pub const MAX_LEEF_INPUT_LENGTH: usize = 32768;
/// Most attributes one message may add.
pub const MAX_LEEF_ATTRIBUTES: usize = 100;
/// Longest attribute key kept.
pub const MAX_LEEF_KEY_LENGTH: usize = 256;
/// Longest value kept whole.
pub const MAX_LEEF_VALUE_LENGTH: usize = 4096;
/// How far into a line "LEEF:" is looked for.
pub const MAX_LEEF_PREFIX_LENGTH: usize = 512;

const LEEF_MARKER: &str = "LEEF:";
const TAB: &str = "\t";

/// A LEEF message, as read (`ParsedLeef`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedLeef {
    /// "1.0" or "2.0".
    pub version: String,
    /// The vendor.
    pub vendor: String,
    /// The product.
    pub product: String,
    /// The product's version.
    pub product_version: String,
    /// The event id.
    pub event_id: String,
    /// The separator the attributes are split by; `None` for one no text can hold (a lone
    /// surrogate's code).
    pub delimiter: Option<String>,
    /// The attributes, in the order they appear.
    pub attributes: Vec<(String, String)>,
}

/// `findLeefStart`: "LEEF:", a version of digits and dots and a pipe, at the start, after a
/// space or after a syslog priority, within the first 512 characters.
pub fn find_leef_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;

    while from <= MAX_LEEF_PREFIX_LENGTH {
        let at = from + text.get(from..)?.find(LEEF_MARKER)?;

        if at > MAX_LEEF_PREFIX_LENGTH {
            return None;
        }

        let is_at_word_start = at == 0 || is_cef_whitespace(bytes[at - 1]) || bytes[at - 1] == b'>';
        let version_start = at + LEEF_MARKER.len();
        let mut index = version_start;

        while index < bytes.len()
            && index - version_start <= 4
            && (bytes[index].is_ascii_digit() || bytes[index] == b'.')
        {
            index += 1;
        }

        if is_at_word_start
            && index > version_start
            && bytes.get(version_start).is_some_and(u8::is_ascii_digit)
            && bytes.get(index) == Some(&b'|')
        {
            return Some(at);
        }

        from = at + LEEF_MARKER.len();
    }

    None
}

/// `readLeefDelimiter`: one character as written, or a code in hex (`x09`, `0x5E`); anything
/// else is the default tab.
pub fn read_leef_delimiter(field: &str) -> Option<String> {
    if js_len(field) == 1 {
        return Some(field.to_owned());
    }

    let trimmed = js_trim(field);
    let hex = if let Some(rest) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        rest
    } else if let Some(rest) = trimmed
        .strip_prefix('x')
        .or_else(|| trimmed.strip_prefix('X'))
    {
        rest
    } else {
        return Some(TAB.to_owned());
    };

    if hex.is_empty() || hex.len() > 4 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Some(TAB.to_owned());
    }

    let code = u32::from_str_radix(hex, 16).unwrap_or(9);

    if code == 9 || (code >= 32 && code != 127 && code <= 0xffff) {
        // A surrogate's code is a separator no text holds.
        return char::from_u32(code).map(String::from);
    }

    Some(TAB.to_owned())
}

fn parse_delimited_attributes(text: &str, delimiter: Option<&str>) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = Vec::new();
    let mut start = 0;

    while start <= text.len() && result.len() < MAX_LEEF_ATTRIBUTES {
        let end = delimiter.and_then(|delimiter| {
            text.get(start..)
                .and_then(|rest| rest.find(delimiter))
                .map(|offset| start + offset)
        });
        let part = text.get(start..end.unwrap_or(text.len())).unwrap_or("");

        if let Some(equals) = part.find('=').filter(|equals| *equals > 0) {
            let key = js_trim(&part[..equals]);

            if !key.is_empty()
                && js_len(key) <= MAX_LEEF_KEY_LENGTH
                && key != "__proto__"
                && !result.iter().any(|(existing, _)| existing == key)
            {
                result.push((
                    key.to_owned(),
                    cap_value(js_trim(&part[equals + 1..]), MAX_LEEF_VALUE_LENGTH),
                ));
            }
        }

        match (end, delimiter) {
            (Some(end), Some(delimiter)) => start = end + delimiter.len(),
            _ => break,
        }
    }

    result
}

fn parse_space_separated_attributes(text: &str) -> Vec<(String, String)> {
    let keys = find_extension_keys(text);
    let mut result: Vec<(String, String)> = Vec::new();

    for (at, (key, _, value_start)) in keys.iter().enumerate() {
        if result.len() >= MAX_LEEF_ATTRIBUTES {
            break;
        }

        let value_end = keys.get(at + 1).map_or(text.len(), |next| next.1);

        if key.len() > MAX_LEEF_KEY_LENGTH
            || key == "__proto__"
            || result.iter().any(|(existing, _)| existing == key)
        {
            continue;
        }

        result.push((
            key.clone(),
            cap_value(
                js_trim(text.get(*value_start..value_end).unwrap_or("")),
                MAX_LEEF_VALUE_LENGTH,
            ),
        ));
    }

    result
}

/// `parseLeef`: the LEEF message in a line, `None` when it holds none or its header is short.
pub fn parse_leef(text: &str) -> Option<ParsedLeef> {
    let start = find_leef_start(text)?;
    let message = js_prefix(&text[start..], MAX_LEEF_INPUT_LENGTH);
    let version_end = LEEF_MARKER.len() + message.get(LEEF_MARKER.len()..)?.find('|')?;
    let version = message.get(LEEF_MARKER.len()..version_end)?.to_owned();
    let is_version_two = version.starts_with('2');
    let field_count = if is_version_two { 5 } else { 4 };
    let (fields, attributes_start) = split_header(message, version_end + 1, field_count, false);

    if fields.len() < field_count {
        return None;
    }

    let header: Vec<String> = fields
        .iter()
        .map(|field| {
            cap_value(
                js_trim(&unescape_header_field(field)),
                MAX_LEEF_VALUE_LENGTH,
            )
        })
        .collect();
    let delimiter = if is_version_two {
        read_leef_delimiter(fields.get(4).map(String::as_str).unwrap_or(""))
    } else {
        Some(TAB.to_owned())
    };
    let attributes_text = attributes_start
        .and_then(|start| message.get(start..))
        .unwrap_or("");
    let attributes = if delimiter.as_deref() == Some(TAB) && !attributes_text.contains(TAB) {
        parse_space_separated_attributes(attributes_text)
    } else {
        parse_delimited_attributes(attributes_text, delimiter.as_deref())
    };

    Some(ParsedLeef {
        version,
        vendor: header[0].clone(),
        product: header[1].clone(),
        product_version: header[2].clone(),
        event_id: header[3].clone(),
        delimiter,
        attributes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leef_1_is_split_by_tabs_or_spaces() {
        let tabs = parse_leef(
            "<13>LEEF:1.0|Zscaler|NSSWeblog|5.7|Blocked|cat=Malicious Content\tsrc=192.0.2.15",
        );

        assert_eq!(
            tabs.map(|l| l.attributes),
            Some(vec![
                ("cat".to_owned(), "Malicious Content".to_owned()),
                ("src".to_owned(), "192.0.2.15".to_owned()),
            ])
        );

        let spaces = parse_leef("LEEF:1.0|a|b|c|d|cat=Two words src=192.0.2.15");

        assert_eq!(
            spaces.map(|l| l.attributes),
            Some(vec![
                ("cat".to_owned(), "Two words".to_owned()),
                ("src".to_owned(), "192.0.2.15".to_owned()),
            ])
        );
    }

    #[test]
    fn leef_2_names_its_separator() {
        let leef =
            parse_leef("LEEF:2.0|Lancope|StealthWatch|1.0|41|^|src=10.0.1.8^dst=10.0.0.5^sev=5");

        assert_eq!(leef.as_ref().map(|l| l.attributes.len()), Some(3));
        assert_eq!(read_leef_delimiter("x09").as_deref(), Some("\t"));
        assert_eq!(read_leef_delimiter("0x5E").as_deref(), Some("^"));
        assert_eq!(read_leef_delimiter("").as_deref(), Some("\t"));
        assert_eq!(read_leef_delimiter("xD800"), None);
    }

    #[test]
    fn a_short_header_is_no_message() {
        assert_eq!(parse_leef("LEEF:1.0|a|b|c"), None);
        assert_eq!(find_leef_start("LEEF:x|"), None);
    }
}
