//! What a naming rule's name pattern, lookup table and address ranges must be to be saved
//! (OneUptime issue #6619), as Node's `NamePattern`, `NamingLookup` and `NamingRuleMatcher`
//! (`Common/Utils/NetworkDevice/Naming`) read them: a rule that could never name a device - a
//! pattern with a typo, a table nothing reads, a range no address is in - is refused where the
//! person can see it.

use super::scan_targets;
use ou_model_hooks::js;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// `MAX_NAME_PATTERN_LENGTH`: a name pattern is stored as LongText.
pub const MAX_NAME_PATTERN_LENGTH: usize = 255;
/// `MAX_NAME_FILTER_COUNT`: the most a filter may cut a value to, or keep of its end.
pub const MAX_NAME_FILTER_COUNT: u32 = 80;
/// `MAX_NAMING_LOOKUP_ENTRIES`.
pub const MAX_NAMING_LOOKUP_ENTRIES: usize = 5000;
/// `MAX_NAMING_LOOKUP_KEY_LENGTH`.
pub const MAX_NAMING_LOOKUP_KEY_LENGTH: usize = 100;
/// `MAX_NAMING_LOOKUP_VALUE_LENGTH`.
pub const MAX_NAMING_LOOKUP_VALUE_LENGTH: usize = 80;

/// The `{lookup}` placeholder: where a rule's lookup table puts its value.
pub const LOOKUP_PLACEHOLDER: &str = "lookup";

/// `NamePlaceholder`, in the order Node's enum lists them.
const PLACEHOLDERS: &[&str] = &[
    "discoveredName",
    "ip",
    "ip.1",
    "ip.2",
    "ip.3",
    "ip.4",
    "mac",
    "vendor",
    "site",
    "site.code",
    LOOKUP_PLACEHOLDER,
];

/// `NAME_PLACEHOLDERS`, in the order the rule form offers them (the order problems list them).
const PLACEHOLDERS_OFFERED: &[&str] = &[
    "site.code",
    "site",
    "discoveredName",
    "ip.4",
    "ip",
    "mac",
    "vendor",
    LOOKUP_PLACEHOLDER,
    "ip.1",
    "ip.2",
    "ip.3",
];

/// `NAME_COUNTERS`: a counter's token and the digits it writes at least.
const COUNTERS: &[(&str, u32)] = &[("n", 1), ("nn", 2), ("nnn", 3), ("nnnn", 4)];

/// `NameFilter`.
const FILTERS: &[&str] = &["upper", "lower", "first", "last", "digits", "nospaces"];
/// The filters that take a count.
const FILTERS_WITH_COUNT: &[&str] = &["first", "last"];

/// `NAME_PATTERN_PROBLEMS` and `NAMING_LOOKUP_PROBLEMS`: the sentences, with `{{values}}`.
mod problems {
    pub const EMPTY: &str = "Enter the name pattern devices are named by.";
    pub const TOO_LONG: &str = "The name pattern can be at most {{max}} characters long.";
    pub const CONTROL_CHARACTER: &str =
        "The name pattern can't contain line breaks or other control characters.";
    pub const UNCLOSED_BRACE: &str = "Close the \"{\" of \"{{piece}}\" with \"}\". To put a brace in the name itself, write it twice.";
    pub const STRAY_CLOSING_BRACE: &str =
        "A \"}\" closes nothing. To put a brace in the name itself, write it twice.";
    pub const EMPTY_PLACEHOLDER: &str =
        "Write a placeholder between the braces of \"{}\", such as {site.code}.";
    pub const UNKNOWN_PLACEHOLDER: &str =
        "\"{{placeholder}}\" is not a placeholder. Use one of {{placeholders}}.";
    pub const UNKNOWN_FILTER: &str =
        "\"{{filter}}\" is not a filter. Use upper, lower, first:3, last:3, digits or nospaces.";
    pub const FILTER_NEEDS_COUNT: &str =
        "\"{{filter}}\" needs how many characters to keep, such as {{example}}.";
    pub const FILTER_TAKES_NO_COUNT: &str =
        "\"{{filter}}\" takes no number. Write it as \"{{filterName}}\".";
    pub const FILTER_COUNT_OUT_OF_RANGE: &str =
        "\"{{filter}}\" keeps from 1 to {{max}} characters.";
    pub const TWO_COUNTERS: &str =
        "A name pattern can have one number, {n}, {nn}, {nnn} or {nnnn}, not more.";
    pub const COUNTER_TAKES_NO_FILTERS: &str =
        "A number takes no filters: write \"{{counter}}\" without \"|\".";

    pub const NOT_A_LIST: &str =
        "The lookup table must be a list of rows, each with a key and a value.";
    pub const TOO_MANY: &str = "A lookup table can have at most {{max}} rows.";
    pub const NO_KEY_KIND: &str = "Choose what the lookup table is keyed by: the last part of the IP address, the IP address, the MAC address or the discovered name.";
    pub const UNUSED_TABLE: &str =
        "Put {lookup} in the name pattern where the table's value goes, or clear the table.";
    pub const EMPTY_TABLE: &str = "The name pattern uses {lookup}: add a row to the lookup table, or take {lookup} out of the pattern.";
    pub const KEY_TOO_LONG: &str = "Row {{row}}: the key can be at most {{max}} characters long.";
    pub const EMPTY_VALUE: &str = "Row {{row}}: enter the value for {{key}}.";
    pub const VALUE_TOO_LONG: &str =
        "Row {{row}}: the value can be at most {{max}} characters long.";
    pub const ROW_CONTROL_CHARACTER: &str =
        "Row {{row}}: a key or value can't contain line breaks or other control characters.";
    pub const DUPLICATE_KEY: &str =
        "Rows {{first}} and {{row}} both have the key \"{{key}}\". Keep one of them.";
}

/// `formatNamePatternProblem` / `formatNamingLookupProblem`: the sentence, filled in.
fn format_problem(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_string(), |text, (key, value)| {
            text.replace(&format!("{{{{{key}}}}}"), value)
        })
}

/// A control character: below U+0020, or U+007F to U+009F (`hasControlCharacter`).
fn has_control_character(value: &str) -> bool {
    value
        .encode_utf16()
        .any(|unit| unit < 0x20 || (0x7f..=0x9f).contains(&unit))
}

/// What a name pattern uses, once it reads (`ParsedNamePattern`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedNamePattern {
    /// The placeholders it uses, each once, in the order they appear.
    pub placeholders: Vec<&'static str>,
    /// The counter's width, when it has one.
    pub counter_width: Option<u32>,
}

/// `parseFilter`: one filter of a placeholder, or what is wrong with it.
fn check_filter(text: &str) -> Result<(), String> {
    let piece = js::trim(text);
    let colon = piece.find(':');
    let filter_name = js::trim(colon.map_or(piece, |at| &piece[..at])).to_lowercase();
    let Some(filter) = FILTERS.iter().find(|filter| **filter == filter_name) else {
        return Err(format_problem(
            problems::UNKNOWN_FILTER,
            &[("filter", piece)],
        ));
    };
    if !FILTERS_WITH_COUNT.contains(filter) {
        if colon.is_some() {
            return Err(format_problem(
                problems::FILTER_TAKES_NO_COUNT,
                &[("filter", piece), ("filterName", filter)],
            ));
        }
        return Ok(());
    }
    let count_text = colon.map_or("", |at| &piece[at + 1..]);
    let count_digits = js::trim(count_text);
    if !(1..=3).contains(&count_digits.len()) || !count_digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format_problem(
            problems::FILTER_NEEDS_COUNT,
            &[("filter", piece), ("example", &format!("{filter}:3"))],
        ));
    }
    let count: u32 = count_digits.parse().unwrap_or(0);
    if !(1..=MAX_NAME_FILTER_COUNT).contains(&count) {
        return Err(format_problem(
            problems::FILTER_COUNT_OUT_OF_RANGE,
            &[
                ("filter", piece),
                ("max", &MAX_NAME_FILTER_COUNT.to_string()),
            ],
        ));
    }
    Ok(())
}

/// One placeholder's insides, read (`parsePlaceholder`).
enum Segment {
    Value(&'static str),
    Counter(u32),
}

fn read_placeholder(inside: &str) -> Result<Segment, String> {
    let parts: Vec<&str> = inside.split('|').collect();
    let name = js::trim(parts.first().copied().unwrap_or_default());
    if name.is_empty() {
        return Err(problems::EMPTY_PLACEHOLDER.to_string());
    }
    let lower = name.to_lowercase();
    if let Some((_, width)) = COUNTERS.iter().find(|(token, _)| *token == lower) {
        if parts.len() > 1 {
            return Err(format_problem(
                problems::COUNTER_TAKES_NO_FILTERS,
                &[("counter", &format!("{{{lower}}}"))],
            ));
        }
        return Ok(Segment::Counter(*width));
    }
    let Some(placeholder) = PLACEHOLDERS
        .iter()
        .find(|placeholder| placeholder.to_lowercase() == lower)
    else {
        let listed = PLACEHOLDERS_OFFERED
            .iter()
            .map(|placeholder| format!("{{{placeholder}}}"))
            .chain(std::iter::once("{nn}".to_string()))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format_problem(
            problems::UNKNOWN_PLACEHOLDER,
            &[
                ("placeholder", &format!("{{{name}}}")),
                ("placeholders", &listed),
            ],
        ));
    };
    for filter in &parts[1..] {
        check_filter(filter)?;
    }
    Ok(Segment::Value(placeholder))
}

/// `parseNamePattern`: what the pattern uses, or what is wrong with it, in English
/// (`formatNamePatternProblem`). Accepts any JSON: the value comes out of a request body.
pub fn parse_name_pattern(pattern: Option<&Value>) -> Result<ParsedNamePattern, String> {
    let Some(pattern) = pattern
        .and_then(Value::as_str)
        .filter(|pattern| !js::trim(pattern).is_empty())
    else {
        return Err(problems::EMPTY.to_string());
    };
    if js::length(pattern) > MAX_NAME_PATTERN_LENGTH {
        return Err(format_problem(
            problems::TOO_LONG,
            &[("max", &MAX_NAME_PATTERN_LENGTH.to_string())],
        ));
    }
    if has_control_character(pattern) {
        return Err(problems::CONTROL_CHARACTER.to_string());
    }
    let mut parsed = ParsedNamePattern::default();
    let mut at = 0;
    while at < pattern.len() {
        let rest = &pattern[at..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            at += 2;
            continue;
        }
        if rest.starts_with('}') {
            return Err(problems::STRAY_CLOSING_BRACE.to_string());
        }
        if !rest.starts_with('{') {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let close = rest[1..].find('}').map(|offset| offset + 1);
        let next_open = rest[1..].find('{').map(|offset| offset + 1);
        let unclosed = match (close, next_open) {
            (None, _) => true,
            (Some(close), Some(open)) => open < close,
            (Some(_), None) => false,
        };
        if unclosed {
            let piece = next_open.map_or(rest, |open| &rest[..open]);
            return Err(format_problem(
                problems::UNCLOSED_BRACE,
                &[("piece", piece)],
            ));
        }
        let close = close.unwrap_or(rest.len());
        match read_placeholder(&rest[1..close])? {
            Segment::Counter(width) => {
                if parsed.counter_width.is_some() {
                    return Err(problems::TWO_COUNTERS.to_string());
                }
                parsed.counter_width = Some(width);
            }
            Segment::Value(placeholder) => {
                if !parsed.placeholders.contains(&placeholder) {
                    parsed.placeholders.push(placeholder);
                }
            }
        }
        at += close + 1;
    }
    Ok(parsed)
}

/// `NamingLookupKey`: what a lookup table is keyed by, and an example key of each.
const LOOKUP_KEYS: &[(&str, &str, &str)] = &[
    (
        "lastIpOctet",
        "51",
        "Row {{row}}: \"{{key}}\" is not the last part of an IP address, such as {{example}}.",
    ),
    (
        "ipAddress",
        "10.48.145.51",
        "Row {{row}}: \"{{key}}\" is not an IP address, such as {{example}}.",
    ),
    (
        "macAddress",
        "00:05:0b:b0:7f:fc",
        "Row {{row}}: \"{{key}}\" is not a MAC address, such as {{example}}.",
    ),
    (
        "discoveredName",
        "dmb-5",
        "Row {{row}}: \"{{key}}\" is not a discovered name, such as {{example}}.",
    ),
];

/// `cleanValue`: the text without control characters or surrounding spaces.
fn clean_value(value: &str) -> String {
    let limited = js::slice(value, 500);
    let cleaned: String = limited
        .chars()
        .filter(|c| {
            let code = u32::from(*c);
            !(code < 0x20 || (0x7f..=0x9f).contains(&code))
        })
        .collect();
    js::trim(&cleaned).to_string()
}

/// `readIpv4Octets`: an IPv4 address's four numbers, each without leading zeros.
pub fn read_ipv4_octets(value: &str) -> Option<[u32; 4]> {
    let text = clean_value(value);
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u32; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        if !(1..=3).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let octet: u32 = part.parse().ok()?;
        if octet > 255 {
            return None;
        }
        *slot = octet;
    }
    Some(octets)
}

/// `readMacAddressDigits`: a MAC address's twelve hex digits, upper case, whichever way it was
/// written.
pub fn read_mac_address_digits(value: &str) -> Option<String> {
    let mut digits = String::new();
    for c in clean_value(value).chars() {
        if c.is_ascii_hexdigit() {
            digits.push(c);
        } else if !matches!(c, ':' | '-' | '.') {
            return None;
        }
    }
    (digits.len() == 12).then(|| digits.to_uppercase())
}

/// `normalizeNamingLookupKey`: a key as the table compares it, or `None` when it is not a key of
/// its kind.
fn normalize_lookup_key(kind: &str, text: &str) -> Option<String> {
    let text = js::trim(text);
    if text.is_empty() || js::length(text) > MAX_NAMING_LOOKUP_KEY_LENGTH {
        return None;
    }
    match kind {
        "lastIpOctet" => {
            let digits = text.strip_prefix('.').unwrap_or(text);
            if !(1..=3).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let octet: u32 = digits.parse().ok()?;
            (octet <= 255).then(|| octet.to_string())
        }
        "ipAddress" => {
            if let Some(octets) = read_ipv4_octets(text) {
                return Some(
                    octets
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join("."),
                );
            }
            let ipv6 = text.contains(':')
                && text
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
            ipv6.then(|| text.to_lowercase())
        }
        "macAddress" => {
            let digits = read_mac_address_digits(text)?.to_lowercase();
            Some(
                digits
                    .as_bytes()
                    .chunks(2)
                    .map(|pair| String::from_utf8_lossy(pair).into_owned())
                    .collect::<Vec<_>>()
                    .join(":"),
            )
        }
        "discoveredName" => (!has_control_character(text)).then(|| text.to_lowercase()),
        _ => None,
    }
}

/// `validateNamingLookupEntries`: the rows to store - trimmed, keys as typed - or the first
/// problem, rows counted from 1.
pub fn validate_lookup_entries(
    kind: Option<&Value>,
    entries: Option<&Value>,
) -> Result<Vec<Value>, String> {
    let entries = match entries {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(problems::NOT_A_LIST.to_string()),
    };
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if entries.len() > MAX_NAMING_LOOKUP_ENTRIES {
        return Err(format_problem(
            problems::TOO_MANY,
            &[("max", &MAX_NAMING_LOOKUP_ENTRIES.to_string())],
        ));
    }
    let Some(&(kind, example, bad_key)) = kind
        .and_then(Value::as_str)
        .and_then(|kind| LOOKUP_KEYS.iter().find(|(name, _, _)| *name == kind))
    else {
        return Err(problems::NO_KEY_KIND.to_string());
    };
    let mut rows = Vec::with_capacity(entries.len());
    let mut first_row_of_key: HashMap<String, usize> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let row = (index + 1).to_string();
        let Some(record) = entry.as_object() else {
            return Err(problems::NOT_A_LIST.to_string());
        };
        let raw_key = match record.get("key") {
            Some(key @ (Value::String(_) | Value::Number(_))) => {
                js::trim(&js::to_string(key)).to_string()
            }
            _ => String::new(),
        };
        let value = record
            .get("value")
            .and_then(Value::as_str)
            .map(|value| js::trim(value).to_string())
            .unwrap_or_default();
        if has_control_character(&raw_key) || has_control_character(&value) {
            return Err(format_problem(
                problems::ROW_CONTROL_CHARACTER,
                &[("row", &row)],
            ));
        }
        if js::length(&raw_key) > MAX_NAMING_LOOKUP_KEY_LENGTH {
            return Err(format_problem(
                problems::KEY_TOO_LONG,
                &[
                    ("row", &row),
                    ("max", &MAX_NAMING_LOOKUP_KEY_LENGTH.to_string()),
                ],
            ));
        }
        let Some(key) = normalize_lookup_key(kind, &raw_key) else {
            return Err(format_problem(
                bad_key,
                &[("row", &row), ("key", &raw_key), ("example", example)],
            ));
        };
        if value.is_empty() {
            return Err(format_problem(
                problems::EMPTY_VALUE,
                &[("row", &row), ("key", &raw_key)],
            ));
        }
        if js::length(&value) > MAX_NAMING_LOOKUP_VALUE_LENGTH {
            return Err(format_problem(
                problems::VALUE_TOO_LONG,
                &[
                    ("row", &row),
                    ("max", &MAX_NAMING_LOOKUP_VALUE_LENGTH.to_string()),
                ],
            ));
        }
        if let Some(first) = first_row_of_key.get(&key) {
            return Err(format_problem(
                problems::DUPLICATE_KEY,
                &[
                    ("first", &first.to_string()),
                    ("row", &row),
                    ("key", &raw_key),
                ],
            ));
        }
        first_row_of_key.insert(key, index + 1);
        let mut stored = Map::new();
        stored.insert("key".to_string(), Value::String(raw_key));
        stored.insert("value".to_string(), Value::String(value));
        rows.push(Value::Object(stored));
    }
    Ok(rows)
}

/// The problem of a pattern that uses `{lookup}` with an empty table, or a table it never uses.
pub fn lookup_use_problem(uses_lookup: bool, rows: usize) -> Option<String> {
    match (uses_lookup, rows) {
        (true, 0) => Some(problems::EMPTY_TABLE.to_string()),
        (false, rows) if rows > 0 => Some(problems::UNUSED_TABLE.to_string()),
        _ => None,
    }
}

/// `normalizeNamingAddressRange`: each `*` octet as `0-255`; a CIDR as written.
fn normalize_address_range(value: &str) -> String {
    let trimmed = js::trim(value);
    if trimmed.contains('/') {
        return trimmed.to_string();
    }
    trimmed
        .split('.')
        .map(|octet| {
            let octet = js::trim(octet);
            if octet == "*" {
                "0-255"
            } else {
                octet
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// `isValidNamingAddressRange`: an IP condition a naming rule can match with.
pub fn is_valid_address_range(value: &str) -> bool {
    !js::trim(value).is_empty() && scan_targets::is_valid(&normalize_address_range(value))
}

/// `getNamingAddressRangeRefusal`.
pub fn address_range_refusal(value: &str) -> String {
    format!(
        "\"{value}\" is not an IP address range a naming rule can match. Use a CIDR such as 10.48.145.0/24, or octet ranges such as 10.0-255.0-255.150-159, where * is any number (10.*.*.51)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows_json(rows: &[(&str, &str)]) -> Value {
        Value::Array(
            rows.iter()
                .map(|(key, value)| json!({ "key": key, "value": value }))
                .collect(),
        )
    }

    fn parse(pattern: &str) -> Result<ParsedNamePattern, String> {
        parse_name_pattern(Some(&Value::String(pattern.to_string())))
    }

    #[test]
    fn name_patterns_read_as_node_reads_them() {
        let parsed = parse("UN{site.code}{lookup}-{nn}").unwrap_or_default();
        assert_eq!(parsed.placeholders, vec!["site.code", "lookup"]);
        assert_eq!(parsed.counter_width, Some(2));
        assert_eq!(
            parse("HQ-{discoveredName|upper|first:3}").map(|p| p.placeholders),
            Ok(vec!["discoveredName"])
        );
        assert_eq!(parse("{{x}}").map(|p| p.placeholders), Ok(vec![]));
        assert_eq!(parse(" "), Err(problems::EMPTY.to_string()));
        assert_eq!(parse("a}b"), Err(problems::STRAY_CLOSING_BRACE.to_string()));
        assert_eq!(
            parse("UN{site.code"),
            Err("Close the \"{\" of \"{site.code\" with \"}\". To put a brace in the name itself, write it twice.".to_string())
        );
        assert_eq!(
            parse("{a{b}"),
            Err("Close the \"{\" of \"{a\" with \"}\". To put a brace in the name itself, write it twice.".to_string())
        );
        assert_eq!(
            parse("{sitecode}"),
            Err("\"{sitecode}\" is not a placeholder. Use one of {site.code}, {site}, {discoveredName}, {ip.4}, {ip}, {mac}, {vendor}, {lookup}, {ip.1}, {ip.2}, {ip.3}, {nn}.".to_string())
        );
        assert_eq!(
            parse("{vendor|first}"),
            Err("\"first\" needs how many characters to keep, such as first:3.".to_string())
        );
        assert_eq!(
            parse("{vendor|upper:2}"),
            Err("\"upper:2\" takes no number. Write it as \"upper\".".to_string())
        );
        assert_eq!(
            parse("{vendor|last:81}"),
            Err("\"last:81\" keeps from 1 to 80 characters.".to_string())
        );
        assert_eq!(parse("{n}{nn}"), Err(problems::TWO_COUNTERS.to_string()));
        assert_eq!(
            parse("{nn|upper}"),
            Err("A number takes no filters: write \"{nn}\" without \"|\".".to_string())
        );
        assert_eq!(parse("a\nb"), Err(problems::CONTROL_CHARACTER.to_string()));
    }

    #[test]
    fn lookup_tables_are_checked_and_trimmed() {
        let kind = Value::String("lastIpOctet".to_string());
        let rows = rows_json(&[(" .51 ", " MNUPLR01 "), ("151", "MNUSCR01")]);
        assert_eq!(
            validate_lookup_entries(Some(&kind), Some(&rows)),
            Ok(vec![
                json!({ "key": ".51", "value": "MNUPLR01" }),
                json!({ "key": "151", "value": "MNUSCR01" })
            ])
        );
        let duplicate = rows_json(&[("51", "A"), ("051", "B")]);
        assert_eq!(
            validate_lookup_entries(Some(&kind), Some(&duplicate)),
            Err("Rows 1 and 2 both have the key \"051\". Keep one of them.".to_string())
        );
        let bad = rows_json(&[("256", "A")]);
        assert_eq!(
            validate_lookup_entries(Some(&kind), Some(&bad)),
            Err("Row 1: \"256\" is not the last part of an IP address, such as 51.".to_string())
        );
        assert_eq!(
            validate_lookup_entries(None, Some(&rows)),
            Err(problems::NO_KEY_KIND.to_string())
        );
        let mac = Value::String("macAddress".to_string());
        assert!(
            validate_lookup_entries(Some(&mac), Some(&rows_json(&[("0005.0BB0.7FFC", "X")])))
                .is_ok()
        );
        assert_eq!(validate_lookup_entries(Some(&kind), None), Ok(vec![]));
    }

    #[test]
    fn address_ranges_take_cidrs_octet_ranges_and_stars() {
        for range in [
            "10.48.145.0/24",
            "10.0-255.0-255.150-159",
            "10.*.*.51",
            "10.0.0.1",
        ] {
            assert!(is_valid_address_range(range), "{range}");
        }
        for range in ["", "10.0.0", "10.0.0.0/40", "printer"] {
            assert!(!is_valid_address_range(range), "{range}");
        }
    }
}
