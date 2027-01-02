//! The STIX 2.1 patterns a TAXII collection's indicators are read by (Node's `StixPatternParser`):
//! the subset of the pattern language that is plain equality of an indicator's value - the shape
//! nearly every TAXII feed publishes:
//!
//! ```text
//! [ipv4-addr:value = '198.51.100.7']
//! [domain-name:value = 'evil.example' OR domain-name:value = 'evil2.example']
//! [file:hashes.'SHA-256' = 'aa...ff'] OR [url:value = 'http://evil.example/x']
//! ```
//!
//! Equality over `ipv4-addr`, `ipv6-addr`, `domain-name`, `url` and `email-addr` values and file
//! hashes (SHA-256, SHA-1, MD5), alone or joined by `OR`, in one `[...]` observation or several
//! joined by `OR`. An address range is one too (#11518), written either way STIX writes one -
//! `[ipv4-addr:value ISSUBSET '198.51.100.0/24']`, or an equality whose value is the range - and
//! kept as the range, written the one way.
//!
//! Anything else - `AND`, `FOLLOWEDBY`, qualifiers, negation, `LIKE`, `MATCHES`, `ISSUPERSET`,
//! `ISSUBSET` of anything but an address, a range too broad to match, a value longer than
//! [`MAX_VALUE_LENGTH`], any other object path - makes the whole pattern unsupported: a partly read
//! `AND` would match far more than its author meant, which for a detection feed is the dangerous
//! direction.

use super::indicator_list::MAX_VALUE_LENGTH;
use super::indicator_range::{read_indicator_range, RangeKind};
use super::indicator_types::{
    DOMAIN_NAME, EMAIL_ADDRESS, FILE_HASH_MD5, FILE_HASH_SHA1, FILE_HASH_SHA256, IPV4_ADDRESS,
    IPV6_ADDRESS, URL,
};
use crate::security_data_hooks::network_address_block::{self, AddressFamily};
use ou_security::log_parsers::js::js_len;
use std::collections::HashSet;

/// One value an indicator names (`ParsedIndicatorValue`): its type, and its value trimmed and in
/// lower case, as observables are matched.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedIndicatorValue {
    /// What it is (`ThreatIntelIndicatorType`).
    pub indicator_type: &'static str,
    /// The value, as matched.
    pub value: String,
}

/// Words whose presence outside the literals makes a pattern unsupported
/// (`UNSUPPORTED_WORDS_REGEX`, whole words, whatever their case).
const UNSUPPORTED_WORDS: [&str; 11] = [
    "AND",
    "FOLLOWEDBY",
    "WITHIN",
    "REPEATS",
    "START",
    "STOP",
    "NOT",
    "LIKE",
    "MATCHES",
    "ISSUPERSET",
    "IN",
];

/// The other word of the same regular expression (`EXISTS`).
const EXISTS: &str = "EXISTS";

/// The one word a comparison may be made with, beside `=`.
const SUBSET_OPERATOR: &str = "ISSUBSET";

/// Whether `c` is a character of a regular expression's word (`\w`).
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The words of `text` as `\b...\b` finds them: each run of word characters, with where it
/// starts and ends (in bytes).
fn words(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut start: Option<usize> = None;
    for (at, c) in text.char_indices() {
        match (start, is_word_char(c)) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                found.push((from, at, &text[from..at]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        found.push((from, text.len(), &text[from..]));
    }
    found
}

/// `maskStringLiterals`: every character inside a single-quoted literal replaced with `#`, so
/// scanning for words and brackets is not fooled by a value holding ` OR ` or `]`. The masked
/// text keeps every position; `None` for a literal never closed.
fn mask_string_literals(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut in_quote = false;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if !in_quote {
            out.push(c);
            if c == '\'' {
                in_quote = true;
            }
            continue;
        }
        if c == '\\' {
            // An escape inside the literal: both characters masked, each kept as long as it was.
            push_masked(&mut out, c);
            if let Some(next) = chars.next() {
                push_masked(&mut out, next);
            }
            continue;
        }
        if c == '\'' {
            out.push(c);
            in_quote = false;
            continue;
        }
        push_masked(&mut out, c);
    }
    (!in_quote).then_some(out)
}

/// A masked character, as many bytes long as the character it masks, so positions found in the
/// masked text address the original.
fn push_masked(out: &mut String, c: char) {
    for _ in 0..c.len_utf8() {
        out.push('#');
    }
}

/// `extractObservationExpressions`: the top-level `[...]` observations of the pattern, every
/// connector between them `OR` and nothing but white space before the first and after the last.
/// The original text of each.
fn observation_expressions<'a>(original: &'a str, masked: &str) -> Option<Vec<&'a str>> {
    let mut groups: Vec<&str> = Vec::new();
    let mut connectors: Vec<&str> = Vec::new();
    let mut depth: i32 = 0;
    let mut group_start = 0;
    let mut connector_start = 0;
    for (at, c) in masked.char_indices() {
        match c {
            '[' => {
                if depth == 0 {
                    connectors.push(&masked[connector_start..at]);
                    group_start = at + 1;
                }
                depth += 1;
            }
            ']' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
                if depth == 0 {
                    groups.push(&original[group_start..at]);
                    connector_start = at + 1;
                }
            }
            _ => {}
        }
    }
    if depth != 0 || groups.is_empty() {
        return None;
    }
    connectors.push(&masked[connector_start..]);
    let last = connectors.len() - 1;
    for (index, connector) in connectors.iter().enumerate() {
        let connector = connector.trim();
        if index == 0 || index == last {
            if !connector.is_empty() {
                return None;
            }
        } else if !connector.eq_ignore_ascii_case("OR") {
            return None;
        }
    }
    Some(groups)
}

/// `parseObservationExpression`: the comparisons inside one `[...]`, joined by `OR`.
fn observation_values(group: &str) -> Option<Vec<ParsedIndicatorValue>> {
    let masked = mask_string_literals(group)?;
    let found = words(&masked);
    if found.iter().any(|(_, _, word)| {
        UNSUPPORTED_WORDS
            .iter()
            .chain(std::iter::once(&EXISTS))
            .any(|unsupported| word.eq_ignore_ascii_case(unsupported))
    }) {
        return None;
    }
    // Split at each OR, positions taken from the masked copy.
    let mut segments: Vec<&str> = Vec::new();
    let mut last = 0;
    for (from, to, word) in &found {
        if word.eq_ignore_ascii_case("OR") {
            segments.push(&group[last..*from]);
            last = *to;
        }
    }
    segments.push(&group[last..]);
    segments
        .into_iter()
        .map(|segment| comparison(segment.trim()))
        .collect()
}

/// `isBalancedWrap`: whether the leading `(` closes at the last character, wrapping the whole
/// text rather than two groups side by side.
fn is_balanced_wrap(input: &str) -> bool {
    let mut depth = 0;
    let last = input.len().saturating_sub(1);
    for (at, c) in input.char_indices() {
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
            if depth == 0 {
                return at == last;
            }
        }
    }
    false
}

/// One comparison of `COMPARISON_REGEX`: `object:path = 'value'`, or `object:path WORD 'value'`
/// with the word apart from both. The object type, the path, the word and the literal's inside.
fn read_comparison(text: &str) -> Option<(&str, &str, Option<&str>, &str)> {
    let colon = text.find(':')?;
    let object = &text[..colon];
    if object.is_empty()
        || !object
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return None;
    }
    let rest = &text[colon + 1..];
    let path_length = rest
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '\'' | '"' | '-')))
        .map_or(rest.len(), |(at, _)| at);
    if path_length == 0 {
        return None;
    }
    // A path may hold quotes ('SHA-256'): the regular expression backtracks to where an operator
    // and a literal follow, so a path that swallowed the literal's opening quote gives it back.
    for path_end in (1..=path_length).rev() {
        if !rest.is_char_boundary(path_end) {
            continue;
        }
        let path = &rest[..path_end];
        let after = &rest[path_end..];
        if let Some(found) = operator_and_literal(after) {
            return Some((object, path, found.0, found.1));
        }
    }
    None
}

/// What follows a path: `\s*=\s*'...'` or `\s+WORD\s+'...'`, the literal the rest of the text
/// (escapes `\\.` allowed, no other quote inside).
fn operator_and_literal(after: &str) -> Option<(Option<&str>, &str)> {
    let trimmed = after.trim_start_matches(is_regex_space);
    let (word, literal) = if let Some(rest) = trimmed.strip_prefix('=') {
        (None, rest.trim_start_matches(is_regex_space))
    } else {
        // The word must be apart from the path and from the literal.
        if trimmed.len() == after.len() {
            return None;
        }
        let word_length = trimmed
            .char_indices()
            .find(|(_, c)| !c.is_ascii_alphabetic())
            .map_or(trimmed.len(), |(at, _)| at);
        if word_length == 0 {
            return None;
        }
        let rest = &trimmed[word_length..];
        let literal = rest.trim_start_matches(is_regex_space);
        if literal.len() == rest.len() {
            return None;
        }
        (Some(&trimmed[..word_length]), literal)
    };
    let inner = literal.strip_prefix('\'')?.strip_suffix('\'')?;
    // The inside: escapes, and no quote that is not escaped.
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next()?;
            }
            '\'' => return None,
            _ => {}
        }
    }
    Some((word, inner))
}

/// `\s` of a JavaScript regular expression.
fn is_regex_space(c: char) -> bool {
    ou_security::log_parsers::js::is_js_whitespace(c)
}

/// `unescapeLiteral`: each `\x` as `x`.
fn unescape_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) => out.push(next),
                None => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `resolveIndicatorType`: the indicator type an object and its path name.
fn indicator_type_of(object_type: &str, path: &str) -> Option<&'static str> {
    if path == "value" {
        return match object_type {
            "ipv4-addr" => Some(IPV4_ADDRESS),
            "ipv6-addr" => Some(IPV6_ADDRESS),
            "domain-name" => Some(DOMAIN_NAME),
            "url" => Some(URL),
            "email-addr" => Some(EMAIL_ADDRESS),
            _ => None,
        };
    }
    if object_type != "file" {
        return None;
    }
    // file:hashes.'SHA-256', file:hashes."SHA-1", file:hashes.MD5
    let key = path.strip_prefix("hashes.")?;
    let key = key.strip_prefix(['\'', '"']).unwrap_or(key);
    let key = key.strip_suffix(['\'', '"']).unwrap_or(key);
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    match key.to_ascii_uppercase().replace('-', "").as_str() {
        "SHA256" => Some(FILE_HASH_SHA256),
        "SHA1" => Some(FILE_HASH_SHA1),
        "MD5" => Some(FILE_HASH_MD5),
        _ => None,
    }
}

/// `parseComparison`: one comparison, its redundant parentheses forgiven.
fn comparison(text: &str) -> Option<ParsedIndicatorValue> {
    let mut unwrapped = text;
    while unwrapped.starts_with('(') && unwrapped.ends_with(')') && is_balanced_wrap(unwrapped) {
        unwrapped = unwrapped[1..unwrapped.len() - 1].trim();
    }
    let (object, path, word, raw_value) = read_comparison(unwrapped)?;
    // A word between the path and the value: ISSUBSET alone is read.
    if word.is_some_and(|word| !word.eq_ignore_ascii_case(SUBSET_OPERATOR)) {
        return None;
    }
    let indicator_type = indicator_type_of(&object.to_lowercase(), path)?;
    let value = unescape_literal(raw_value).trim().to_lowercase();
    if value.is_empty() || js_len(&value) > MAX_VALUE_LENGTH {
        return None;
    }
    let is_address = indicator_type == IPV4_ADDRESS || indicator_type == IPV6_ADDRESS;
    // ISSUBSET says an address is inside a range: of anything else, nothing OneUptime matches.
    if word.is_some() && !is_address {
        return None;
    }
    if is_address && value.contains('/') {
        let range = read_indicator_range(&value)?;
        return (range.kind != RangeKind::TooBroad).then_some(ParsedIndicatorValue {
            indicator_type: range.indicator_type,
            value: range.value,
        });
    }
    if is_address {
        if let Some(block) =
            network_address_block::parse(&value).filter(network_address_block::is_single_address)
        {
            return Some(ParsedIndicatorValue {
                indicator_type: match block.family {
                    AddressFamily::V4 => IPV4_ADDRESS,
                    AddressFamily::V6 => IPV6_ADDRESS,
                },
                value: block.text,
            });
        }
        return word.is_none().then_some(ParsedIndicatorValue {
            indicator_type,
            value,
        });
    }
    Some(ParsedIndicatorValue {
        indicator_type,
        value,
    })
}

/// `StixPatternParser.parse`: the values a pattern names, each once, or `None` when any part of
/// it is outside the subset read.
pub fn parse_stix_pattern(pattern: &str) -> Option<Vec<ParsedIndicatorValue>> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return None;
    }
    let masked = mask_string_literals(trimmed)?;
    let groups = observation_expressions(trimmed, &masked)?;
    let mut values = Vec::new();
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    for group in groups {
        for parsed in observation_values(group)? {
            if seen.insert((parsed.indicator_type, parsed.value.clone())) {
                values.push(parsed);
            }
        }
    }
    (!values.is_empty()).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pattern: &str) -> Option<Vec<(&'static str, String)>> {
        parse_stix_pattern(pattern).map(|values| {
            values
                .into_iter()
                .map(|value| (value.indicator_type, value.value))
                .collect()
        })
    }

    fn one(indicator_type: &'static str, value: &str) -> Option<Vec<(&'static str, String)>> {
        Some(vec![(indicator_type, value.to_string())])
    }

    #[test]
    fn equality_of_a_value_is_read() {
        assert_eq!(
            values("[ipv4-addr:value = '198.51.100.7']"),
            one(IPV4_ADDRESS, "198.51.100.7")
        );
        assert_eq!(
            values("  [domain-name:value='Evil.Example']  "),
            one(DOMAIN_NAME, "evil.example")
        );
        assert_eq!(
            values("[url:value = 'http://evil.example/a b']"),
            one(URL, "http://evil.example/a b")
        );
        assert_eq!(
            values("[email-addr:value = 'payroll@evil.example']"),
            one(EMAIL_ADDRESS, "payroll@evil.example")
        );
        assert_eq!(
            values("[ipv6-addr:value = '2001:DB8:0:0:0:0:0:7']"),
            one(IPV6_ADDRESS, "2001:db8::7")
        );
    }

    /// As in a list ([`MAX_VALUE_LENGTH`]).
    #[test]
    fn a_value_longer_than_an_indicator_is_makes_its_pattern_unsupported() {
        let url = |length: usize| format!("http://evil.example/{}", "a".repeat(length - 20));
        let longest = url(MAX_VALUE_LENGTH);
        assert_eq!(
            values(&format!("[url:value = '{longest}']")),
            one(URL, &longest)
        );
        let longer = url(MAX_VALUE_LENGTH + 1);
        assert_eq!(values(&format!("[url:value = '{longer}']")), None);
    }

    #[test]
    fn file_hashes_are_read_by_their_kind() {
        let hash = "a".repeat(64);
        assert_eq!(
            values(&format!(
                "[file:hashes.'SHA-256' = '{}']",
                hash.to_uppercase()
            )),
            one(FILE_HASH_SHA256, &hash)
        );
        assert_eq!(
            values("[file:hashes.\"SHA-1\" = 'abc']"),
            one(FILE_HASH_SHA1, "abc")
        );
        assert_eq!(
            values("[file:hashes.MD5 = 'abc']"),
            one(FILE_HASH_MD5, "abc")
        );
        assert_eq!(values("[file:hashes.'SHA-512' = 'abc']"), None);
        assert_eq!(values("[file:name = 'evil.exe']"), None);
    }

    #[test]
    fn or_joins_values_within_and_between_observations() {
        assert_eq!(
            values("[ipv4-addr:value = '198.51.100.7' OR ipv4-addr:value = '198.51.100.8'] or [domain-name:value = 'x.example']"),
            Some(vec![
                (IPV4_ADDRESS, "198.51.100.7".to_string()),
                (IPV4_ADDRESS, "198.51.100.8".to_string()),
                (DOMAIN_NAME, "x.example".to_string()),
            ])
        );
        // A value holding " OR " or "]" is one value.
        assert_eq!(
            values("[url:value = 'http://x.example/?q=a OR b]']"),
            one(URL, "http://x.example/?q=a or b]")
        );
        // The same value twice is one.
        assert_eq!(
            values("[ipv4-addr:value = '198.51.100.7'] OR [ipv4-addr:value = '198.51.100.7']"),
            one(IPV4_ADDRESS, "198.51.100.7")
        );
        // Parentheses around one comparison are forgiven.
        assert_eq!(
            values("[((ipv4-addr:value = '198.51.100.7'))]"),
            one(IPV4_ADDRESS, "198.51.100.7")
        );
    }

    #[test]
    fn ranges_are_read_either_way_stix_writes_them() {
        assert_eq!(
            values("[ipv4-addr:value ISSUBSET '198.51.100.17/24']"),
            one(IPV4_ADDRESS, "198.51.100.0/24")
        );
        assert_eq!(
            values("[ipv4-addr:value = '198.51.100.0/24']"),
            one(IPV4_ADDRESS, "198.51.100.0/24")
        );
        assert_eq!(
            values("[ipv4-addr:value = '198.51.100.9/32']"),
            one(IPV4_ADDRESS, "198.51.100.9")
        );
        // Too broad to match, or a subset of anything but an address.
        assert_eq!(values("[ipv4-addr:value ISSUBSET '10.0.0.0/4']"), None);
        assert_eq!(values("[domain-name:value ISSUBSET 'x.example']"), None);
        assert_eq!(values("[ipv4-addr:value ISSUBSET 'not-an-address']"), None);
    }

    #[test]
    fn anything_else_makes_the_pattern_unsupported() {
        for pattern in [
            "",
            "[ipv4-addr:value = '198.51.100.7' AND domain-name:value = 'x.example']",
            "[ipv4-addr:value = '198.51.100.7'] FOLLOWEDBY [ipv4-addr:value = '198.51.100.8']",
            "[ipv4-addr:value = '198.51.100.7'] WITHIN 5 SECONDS",
            "[ipv4-addr:value != '198.51.100.7']",
            "[domain-name:value LIKE '%.example']",
            "[domain-name:value MATCHES '^x']",
            "[NOT ipv4-addr:value = '198.51.100.7']",
            "[ipv4-addr:value = '198.51.100.7'",
            "[ipv4-addr:value = '198.51.100.7]",
            "ipv4-addr:value = '198.51.100.7'",
            "[x-custom:value = 'a']",
            "[ipv4-addr:value = '']",
            "[ipv4-addr:value = '198.51.100.7'] [ipv4-addr:value = '198.51.100.8']",
        ] {
            assert_eq!(values(pattern), None, "{pattern}");
        }
    }
}
