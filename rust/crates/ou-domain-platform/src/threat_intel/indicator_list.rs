//! A list of indicators, as the free blocklists publish them (Node's `IndicatorListParser`): one
//! a line, the first thing on the line, anything after a space, a tab, a comma or a semicolon
//! left out, and comment lines (`#`, `;`, `//`) skipped. Each value is typed by its shape - an IP
//! address (a port after it dropped), a URL, a file hash by its length, an email address or a
//! domain - and lowercased, as STIX values are. An address range is one indicator, matched by
//! every address inside it ([`super::indicator_range`]); a range too broad to match is counted
//! apart.
//!
//! A list is text somebody else wrote: it is read in one pass, and a line longer than any
//! indicator is skipped unread past that length.

use super::indicator_range::{
    indicator_type_of, is_indicator_range, read_indicator_range, RangeKind,
};
use super::indicator_types::{
    DOMAIN_NAME, EMAIL_ADDRESS, FILE_HASH_MD5, FILE_HASH_SHA1, FILE_HASH_SHA256, URL,
};
use super::stix_pattern::ParsedIndicatorValue;
use crate::security_data_hooks::network_address_block;
use crate::security_signals::entities::infer_security_entity_type;
use ou_security::log_parsers::js::{js_len, js_lower, js_prefix, js_trim};
use std::collections::HashSet;

/// No indicator is longer (`INDICATOR_LIST_MAX_VALUE_LENGTH`).
pub const MAX_VALUE_LENGTH: usize = 2048;

/// What a list held (`IndicatorListParseResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndicatorList {
    /// The indicators, each once.
    pub values: Vec<ParsedIndicatorValue>,
    /// Lines that were not empty or a comment.
    pub lines: usize,
    /// The same value again.
    pub duplicates: usize,
    /// Of the values, the address ranges.
    pub ranges: usize,
    /// Address ranges too broad to match, left out.
    pub broad_ranges: usize,
    /// Values of no type OneUptime matches (a word, a line too long).
    pub unsupported: usize,
    /// Values past the most a list keeps, left out.
    pub over_limit: usize,
}

/// What ends a line's first value (`SEPARATORS`).
const SEPARATORS: [char; 4] = [' ', '\t', ',', ';'];

/// The domain entity type (`SecurityEntityType.Domain`).
const ENTITY_DOMAIN: &str = "Domain";

fn is_hex(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_ascii_digit())
}

fn is_comment_line(line: &str) -> bool {
    line.starts_with('#') || line.starts_with(';') || line.starts_with("//")
}

/// `firstValueOf`: the line's first value, up to the first separator, without quotes around it.
fn first_value_of(line: &str) -> String {
    let end = line.find(SEPARATORS).unwrap_or(line.len());
    let mut value = &line[..end];
    if value.len() >= 2 {
        if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
            if value.ends_with(quote) {
                value = &value[1..value.len() - 1];
            }
        }
    }
    js_trim(value).to_string()
}

/// `readCanonicalSingleAddress`: one address, written the one way.
fn canonical_single_address(raw: &str) -> Option<ParsedIndicatorValue> {
    let block = network_address_block::parse(raw)?;
    network_address_block::is_single_address(&block).then(|| ParsedIndicatorValue {
        indicator_type: indicator_type_of(block.family),
        value: block.text,
    })
}

/// `classifyIndicatorValue`: the type of one value, and the value as it is matched, or `None` for
/// a value of no type OneUptime matches.
pub fn classify_indicator_value(raw: &str) -> Option<ParsedIndicatorValue> {
    let value = js_lower(js_trim(raw));
    if value.is_empty() || js_len(&value) > MAX_VALUE_LENGTH {
        return None;
    }
    let typed = |indicator_type: &'static str, value: &str| {
        Some(ParsedIndicatorValue {
            indicator_type,
            value: value.to_string(),
        })
    };
    if value.contains("://") {
        return typed(URL, &value);
    }
    // A range: every address inside it, kept as the range.
    if value.contains('/') {
        let range = read_indicator_range(&value)?;
        return (range.kind != RangeKind::TooBroad).then_some(ParsedIndicatorValue {
            indicator_type: range.indicator_type,
            value: range.value,
        });
    }
    if is_hex(&value) {
        match value.len() {
            32 => return typed(FILE_HASH_MD5, &value),
            40 => return typed(FILE_HASH_SHA1, &value),
            64 => return typed(FILE_HASH_SHA256, &value),
            _ => {}
        }
    }
    // "[2001:db8::7]:443": the address inside the brackets, without its port.
    if let Some(bracketed) = value.strip_prefix('[') {
        let close = bracketed.find(']');
        let (inner, after) = match close {
            Some(close) if close > 0 => (&bracketed[..close], &bracketed[close + 1..]),
            _ => ("", ""),
        };
        if inner.contains(':')
            && (after.is_empty() || after.strip_prefix(':').is_some_and(is_digits))
        {
            return canonical_single_address(inner);
        }
        return None;
    }
    // "203.0.113.7:443": the address (or domain), without its port.
    let without_port = match value.rfind(':') {
        Some(colon)
            if colon > 0 && value.find(':') == Some(colon) && is_digits(&value[colon + 1..]) =>
        {
            &value[..colon]
        }
        _ => value.as_str(),
    };
    if let Some(address) = canonical_single_address(without_port) {
        return Some(address);
    }
    if let Some(at) = value.find('@') {
        // A mailbox at a domain: "payroll@evil.example".
        let is_mailbox = at > 0
            && js_len(&value[..at]) <= 64
            && value.rfind('@') == Some(at)
            && infer_security_entity_type(&value[at + 1..]) == ENTITY_DOMAIN;
        return if is_mailbox {
            typed(EMAIL_ADDRESS, &value)
        } else {
            None
        };
    }
    // "evil.example", or "evil.example:8080" without its port.
    if infer_security_entity_type(without_port) == ENTITY_DOMAIN {
        return typed(DOMAIN_NAME, without_port);
    }
    None
}

/// `isTooBroadRange`: a range a list names too broad to match - left out, and not counted as
/// unsupported.
fn is_too_broad_range(value: &str) -> bool {
    let trimmed = js_lower(js_trim(value));
    js_len(&trimmed) <= MAX_VALUE_LENGTH
        && !trimmed.contains("://")
        && read_indicator_range(&trimmed).is_some_and(|range| range.kind == RangeKind::TooBroad)
}

/// `IndicatorListParser.parse`: the indicators of `text`, at most `max_values` of them.
pub fn parse_indicator_list(text: &str, max_values: usize) -> IndicatorList {
    let mut result = IndicatorList::default();
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    for raw_line in text.split('\n') {
        // Never more of a line than an indicator can be (plus room to see its end).
        let line_is_long = js_len(raw_line) > MAX_VALUE_LENGTH + 1;
        let line = js_trim(js_prefix(raw_line, MAX_VALUE_LENGTH + 1));
        if line.is_empty() || is_comment_line(line) {
            continue;
        }
        result.lines += 1;
        let value = first_value_of(line);
        let parsed = if line_is_long && js_len(&value) > MAX_VALUE_LENGTH {
            None
        } else {
            classify_indicator_value(&value)
        };
        let Some(parsed) = parsed else {
            if is_too_broad_range(&value) {
                result.broad_ranges += 1;
            } else {
                result.unsupported += 1;
            }
            continue;
        };
        let key = (parsed.indicator_type, parsed.value.clone());
        if seen.contains(&key) {
            result.duplicates += 1;
            continue;
        }
        if result.values.len() >= max_values {
            result.over_limit += 1;
            continue;
        }
        if is_indicator_range(parsed.indicator_type, &parsed.value) {
            result.ranges += 1;
        }
        seen.insert(key);
        result.values.push(parsed);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threat_intel::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};

    fn classified(raw: &str) -> Option<(&'static str, String)> {
        classify_indicator_value(raw).map(|value| (value.indicator_type, value.value))
    }

    #[test]
    fn a_value_is_typed_by_its_shape() {
        assert_eq!(
            classified(" 198.51.100.7 "),
            Some((IPV4_ADDRESS, "198.51.100.7".to_string()))
        );
        assert_eq!(
            classified("198.51.100.7:443"),
            Some((IPV4_ADDRESS, "198.51.100.7".to_string()))
        );
        assert_eq!(
            classified("[2001:DB8::7]:443"),
            Some((IPV6_ADDRESS, "2001:db8::7".to_string()))
        );
        assert_eq!(
            classified("2001:db8::7"),
            Some((IPV6_ADDRESS, "2001:db8::7".to_string()))
        );
        assert_eq!(
            classified("203.0.113.9/24"),
            Some((IPV4_ADDRESS, "203.0.113.0/24".to_string()))
        );
        assert_eq!(classified("10.0.0.0/4"), None);
        assert_eq!(
            classified("HTTPS://Evil.Example/X"),
            Some((URL, "https://evil.example/x".to_string()))
        );
        assert_eq!(
            classified(&"A".repeat(32)),
            Some((FILE_HASH_MD5, "a".repeat(32)))
        );
        assert_eq!(
            classified(&"b".repeat(40)),
            Some((FILE_HASH_SHA1, "b".repeat(40)))
        );
        assert_eq!(
            classified(&"c".repeat(64)),
            Some((FILE_HASH_SHA256, "c".repeat(64)))
        );
        assert_eq!(
            classified("Payroll@Evil.Example"),
            Some((EMAIL_ADDRESS, "payroll@evil.example".to_string()))
        );
        assert_eq!(classified("a@b@evil.example"), None);
        assert_eq!(
            classified("evil.example:8080"),
            Some((DOMAIN_NAME, "evil.example".to_string()))
        );
        assert_eq!(classified("hello"), None);
        assert_eq!(
            classified(&format!("{}.example", "x".repeat(MAX_VALUE_LENGTH))),
            None
        );
    }

    #[test]
    fn a_list_is_read_a_line_at_a_time() {
        let list = parse_indicator_list(
            "# a comment\n; another\n// and another\n\n198.51.100.7, botnet c2\n\"198.51.100.8\"\t2026-01-01\n198.51.100.7\n203.0.113.0/24\n10.0.0.0/4\nnot-a-value\nevil.example;x\n",
            10,
        );
        let values: Vec<&str> = list
            .values
            .iter()
            .map(|value| value.value.as_str())
            .collect();
        assert_eq!(
            values,
            vec![
                "198.51.100.7",
                "198.51.100.8",
                "203.0.113.0/24",
                "evil.example"
            ]
        );
        assert_eq!(
            (
                list.lines,
                list.duplicates,
                list.ranges,
                list.broad_ranges,
                list.unsupported,
                list.over_limit
            ),
            (7, 1, 1, 1, 1, 0)
        );
        let capped = parse_indicator_list("198.51.100.1\n198.51.100.2\n198.51.100.3\n", 2);
        assert_eq!((capped.values.len(), capped.over_limit), (2, 1));
        // A line longer than any indicator is not read past it.
        let long = parse_indicator_list(&format!("{}\n198.51.100.1\n", "a".repeat(5000)), 10);
        assert_eq!((long.values.len(), long.unsupported), (1, 1));
    }
}
