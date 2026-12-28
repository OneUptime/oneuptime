//! What a naming rule's name pattern, lookup table and address ranges must be to be saved
//! (OneUptime issue #6619), as Node's `NamePattern`, `NamingLookup` and `NamingRuleMatcher`
//! (`Common/Utils/NetworkDevice/Naming`) read them: a rule that could never name a device - a
//! pattern with a typo, a table nothing reads, a range no address is in - is refused where the
//! person can see it. Also what a pattern writes for a device ([`ParsedNamePattern::render`]),
//! what a lookup table says of one ([`LookupTable`]), and whether one is in an address range.

use super::scan_targets;
use crate::network_rule_matching::scan_target_contains;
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
    pub(super) const EMPTY: &str = "Enter the name pattern devices are named by.";
    pub(super) const TOO_LONG: &str = "The name pattern can be at most {{max}} characters long.";
    pub(super) const CONTROL_CHARACTER: &str =
        "The name pattern can't contain line breaks or other control characters.";
    pub(super) const UNCLOSED_BRACE: &str = "Close the \"{\" of \"{{piece}}\" with \"}\". To put a brace in the name itself, write it twice.";
    pub(super) const STRAY_CLOSING_BRACE: &str =
        "A \"}\" closes nothing. To put a brace in the name itself, write it twice.";
    pub(super) const EMPTY_PLACEHOLDER: &str =
        "Write a placeholder between the braces of \"{}\", such as {site.code}.";
    pub(super) const UNKNOWN_PLACEHOLDER: &str =
        "\"{{placeholder}}\" is not a placeholder. Use one of {{placeholders}}.";
    pub(super) const UNKNOWN_FILTER: &str =
        "\"{{filter}}\" is not a filter. Use upper, lower, first:3, last:3, digits or nospaces.";
    pub(super) const FILTER_NEEDS_COUNT: &str =
        "\"{{filter}}\" needs how many characters to keep, such as {{example}}.";
    pub(super) const FILTER_TAKES_NO_COUNT: &str =
        "\"{{filter}}\" takes no number. Write it as \"{{filterName}}\".";
    pub(super) const FILTER_COUNT_OUT_OF_RANGE: &str =
        "\"{{filter}}\" keeps from 1 to {{max}} characters.";
    pub(super) const TWO_COUNTERS: &str =
        "A name pattern can have one number, {n}, {nn}, {nnn} or {nnnn}, not more.";
    pub(super) const COUNTER_TAKES_NO_FILTERS: &str =
        "A number takes no filters: write \"{{counter}}\" without \"|\".";

    pub(super) const NOT_A_LIST: &str =
        "The lookup table must be a list of rows, each with a key and a value.";
    pub(super) const TOO_MANY: &str = "A lookup table can have at most {{max}} rows.";
    pub(super) const NO_KEY_KIND: &str = "Choose what the lookup table is keyed by: the last part of the IP address, the IP address, the MAC address or the discovered name.";
    pub(super) const UNUSED_TABLE: &str =
        "Put {lookup} in the name pattern where the table's value goes, or clear the table.";
    pub(super) const EMPTY_TABLE: &str = "The name pattern uses {lookup}: add a row to the lookup table, or take {lookup} out of the pattern.";
    pub(super) const KEY_TOO_LONG: &str =
        "Row {{row}}: the key can be at most {{max}} characters long.";
    pub(super) const EMPTY_VALUE: &str = "Row {{row}}: enter the value for {{key}}.";
    pub(super) const VALUE_TOO_LONG: &str =
        "Row {{row}}: the value can be at most {{max}} characters long.";
    pub(super) const ROW_CONTROL_CHARACTER: &str =
        "Row {{row}}: a key or value can't contain line breaks or other control characters.";
    pub(super) const DUPLICATE_KEY: &str =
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

/// One way a placeholder's value is written (`NamePatternFilterStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFilter {
    /// In capitals.
    Upper,
    /// In small letters.
    Lower,
    /// Its first characters.
    First(usize),
    /// Its last characters.
    Last(usize),
    /// Its digits alone.
    Digits,
    /// Without its spaces.
    NoSpaces,
}

impl NameFilter {
    /// `applyNameFilter`.
    fn apply(self, value: &str) -> String {
        match self {
            Self::Upper => value.to_uppercase(),
            Self::Lower => value.to_lowercase(),
            Self::First(count) => value.chars().take(count).collect(),
            Self::Last(count) => {
                let skipped = value.chars().count().saturating_sub(count);
                value.chars().skip(skipped).collect()
            }
            Self::Digits => value.chars().filter(char::is_ascii_digit).collect(),
            Self::NoSpaces => value.chars().filter(|c| !js::is_space(*c)).collect(),
        }
    }
}

/// One piece of a name pattern (`NamePatternSegment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameSegment {
    /// Text, as written.
    Text(String),
    /// A placeholder's value, through its filters.
    Value(&'static str, Vec<NameFilter>),
    /// The number that makes the name unique, with its least digits.
    Counter(u32),
}

/// What a name pattern uses, once it reads (`ParsedNamePattern`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedNamePattern {
    /// Its pieces, in order.
    pub segments: Vec<NameSegment>,
    /// The placeholders it uses, each once, in the order they appear.
    pub placeholders: Vec<&'static str>,
    /// The counter's width, when it has one.
    pub counter_width: Option<u32>,
}

/// What a name pattern writes of a device (`NamePatternValues`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NameValues<'a> {
    /// The name discovery found.
    pub discovered_name: Option<&'a str>,
    /// Its address.
    pub ip_address: Option<&'a str>,
    /// Its MAC.
    pub mac_address: Option<&'a str>,
    /// Who made it.
    pub vendor: Option<&'a str>,
    /// Its site's name.
    pub site_name: Option<&'a str>,
    /// Its site's code.
    pub site_code: Option<&'a str>,
    /// What the rule's lookup table says of it.
    pub lookup_value: Option<&'a str>,
}

impl NameValues<'_> {
    /// `readPlaceholderValue`: empty when the device has none.
    fn read(&self, placeholder: &str) -> String {
        let octet = |index: usize| {
            self.ip_address
                .and_then(read_ipv4_octets)
                .and_then(|octets| octets.get(index).map(u32::to_string))
                .unwrap_or_default()
        };
        let text = |value: Option<&str>| value.map(clean_value).unwrap_or_default();
        match placeholder {
            "discoveredName" => text(self.discovered_name),
            "ip" => text(self.ip_address),
            "ip.1" => octet(0),
            "ip.2" => octet(1),
            "ip.3" => octet(2),
            "ip.4" => octet(3),
            "mac" => self
                .mac_address
                .and_then(read_mac_address_digits)
                .unwrap_or_default(),
            "vendor" => text(self.vendor),
            "site" => text(self.site_name),
            "site.code" => text(self.site_code),
            LOOKUP_PLACEHOLDER => text(self.lookup_value),
            _ => String::new(),
        }
    }
}

/// A name a pattern wrote, with the place of its number left open (`NamePatternRendering`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RenderedName {
    /// The whole name, or what comes before its number.
    pub prefix: String,
    /// What comes after its number.
    pub suffix: String,
    /// Its number's least digits, when it has one.
    pub counter_width: Option<u32>,
}

impl RenderedName {
    /// The name numbered `number` (`composeName`).
    pub fn numbered(&self, number: u32) -> String {
        match self.counter_width {
            None => self.prefix.clone(),
            Some(width) => format!(
                "{}{number:0width$}{}",
                self.prefix,
                self.suffix,
                width = width as usize
            ),
        }
    }

    /// The number `name` has as a name of this pattern (`readNameCounter`).
    pub fn number_of(&self, name: &str) -> Option<u32> {
        let width = self.counter_width? as usize;
        let name = name.to_lowercase();
        let digits = name
            .strip_prefix(&self.prefix.to_lowercase())?
            .strip_suffix(&self.suffix.to_lowercase())?;
        if digits.len() < width || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number: u32 = digits.parse().ok()?;
        (number >= 1 && format!("{number:0width$}") == digits).then_some(number)
    }
}

impl ParsedNamePattern {
    /// `renderNamePattern`: the name the pattern writes of a device, or the placeholder the
    /// device has no value for.
    pub fn render(&self, values: &NameValues<'_>) -> Result<RenderedName, &'static str> {
        let (mut prefix, mut suffix) = (String::new(), String::new());
        let mut is_after_counter = false;
        for segment in &self.segments {
            let piece = match segment {
                NameSegment::Counter(_) => {
                    is_after_counter = true;
                    continue;
                }
                NameSegment::Text(text) => text.clone(),
                NameSegment::Value(placeholder, filters) => {
                    let value = filters
                        .iter()
                        .fold(values.read(placeholder), |value, filter| {
                            filter.apply(&value)
                        });
                    let value = js::trim(&value);
                    if value.is_empty() {
                        return Err(*placeholder);
                    }
                    value.to_string()
                }
            };
            if is_after_counter {
                suffix.push_str(&piece);
            } else {
                prefix.push_str(&piece);
            }
        }
        Ok(match self.counter_width {
            None => RenderedName {
                prefix: js::trim(&prefix).to_string(),
                suffix: String::new(),
                counter_width: None,
            },
            width => RenderedName {
                prefix: prefix.trim_start_matches(js::is_space).to_string(),
                suffix: suffix.trim_end_matches(js::is_space).to_string(),
                counter_width: width,
            },
        })
    }
}

/// `parseFilter`: one filter of a placeholder, or what is wrong with it.
fn read_filter(text: &str) -> Result<NameFilter, String> {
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
        return Ok(match *filter {
            "upper" => NameFilter::Upper,
            "lower" => NameFilter::Lower,
            "digits" => NameFilter::Digits,
            _ => NameFilter::NoSpaces,
        });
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
    Ok(if *filter == "first" {
        NameFilter::First(count as usize)
    } else {
        NameFilter::Last(count as usize)
    })
}

/// One placeholder's insides, read (`parsePlaceholder`).
fn read_placeholder(inside: &str) -> Result<NameSegment, String> {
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
        return Ok(NameSegment::Counter(*width));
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
    let filters: Result<Vec<NameFilter>, String> = parts
        .iter()
        .skip(1)
        .map(|filter| read_filter(filter))
        .collect();
    Ok(NameSegment::Value(placeholder, filters?))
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
    let mut text = String::new();
    let mut at = 0;
    while at < pattern.len() {
        let rest = &pattern[at..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            text.push_str(&rest[..1]);
            at += 2;
            continue;
        }
        if rest.starts_with('}') {
            return Err(problems::STRAY_CLOSING_BRACE.to_string());
        }
        if !rest.starts_with('{') {
            if let Some(c) = rest.chars().next() {
                text.push(c);
            }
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
        let segment = read_placeholder(&rest[1..close])?;
        match &segment {
            NameSegment::Counter(width) => {
                if parsed.counter_width.is_some() {
                    return Err(problems::TWO_COUNTERS.to_string());
                }
                parsed.counter_width = Some(*width);
            }
            NameSegment::Value(placeholder, _) => {
                if !parsed.placeholders.contains(placeholder) {
                    parsed.placeholders.push(*placeholder);
                }
            }
            NameSegment::Text(_) => {}
        }
        if !text.is_empty() {
            parsed
                .segments
                .push(NameSegment::Text(std::mem::take(&mut text)));
        }
        parsed.segments.push(segment);
        at += close + 1;
    }
    if !text.is_empty() {
        parsed.segments.push(NameSegment::Text(text));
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

/// A rule's lookup table, as it is looked up in (`NamingLookupTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupTable {
    kind: &'static str,
    values: HashMap<String, String>,
}

impl LookupTable {
    /// `readNamingLookupTable`: the rows that read; of two with one key, the first.
    pub fn read(kind: Option<&Value>, entries: Option<&Value>) -> Option<Self> {
        let kind = kind?.as_str()?;
        let (kind, _, _) = LOOKUP_KEYS.iter().find(|(name, _, _)| *name == kind)?;
        let mut values = HashMap::new();
        for entry in entries?.as_array()?.iter().take(MAX_NAMING_LOOKUP_ENTRIES) {
            let key = match entry.get("key") {
                Some(key @ (Value::String(_) | Value::Number(_))) => {
                    normalize_lookup_key(kind, &js::to_string(key))
                }
                _ => None,
            };
            let value = entry
                .get("value")
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|value| !value.is_empty());
            if let (Some(key), Some(value)) = (key, value) {
                values.entry(key).or_insert_with(|| value.to_string());
            }
        }
        Some(Self { kind, values })
    }

    /// `lookUpNamingValue`: what the table says of a device.
    pub fn look_up(&self, of: &NameValues<'_>) -> Option<&str> {
        let key = match self.kind {
            "lastIpOctet" => read_ipv4_octets(of.ip_address?)?
                .last()
                .map(u32::to_string)?,
            "ipAddress" => normalize_lookup_key(self.kind, of.ip_address?)?,
            "macAddress" => normalize_lookup_key(self.kind, of.mac_address?)?,
            _ => normalize_lookup_key(self.kind, of.discovered_name?)?,
        };
        self.values.get(&key).map(String::as_str)
    }
}

/// The ways a MAC is written that a rule's pattern is matched against
/// (`getMacAddressSpellings`).
pub fn mac_address_spellings(value: Option<&str>) -> Vec<String> {
    let Some(digits) = value.and_then(read_mac_address_digits) else {
        return Vec::new();
    };
    let digits = digits.to_lowercase();
    let grouped = |size: usize, separator: &str| {
        digits
            .as_bytes()
            .chunks(size)
            .map(|group| String::from_utf8_lossy(group).into_owned())
            .collect::<Vec<_>>()
            .join(separator)
    };
    vec![grouped(2, ":"), grouped(2, "-"), grouped(4, "."), digits]
}

/// `addressIsInNamingRange`.
pub fn is_address_in_range(address: Option<&str>, range: &str) -> bool {
    address.is_some_and(|address| scan_target_contains(&normalize_address_range(range), address))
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
    fn a_pattern_writes_a_devices_name() {
        let values = NameValues {
            discovered_name: Some("DMB 5 front"),
            ip_address: Some("10.48.145.051"),
            mac_address: Some("0005.0bb0.7ffc"),
            vendor: Some("SICOM Systems"),
            site_name: Some("Unit 1216"),
            site_code: Some("1216"),
            lookup_value: Some("MNUPLR01"),
        };
        let name = |pattern: &str| {
            parse(pattern).map(|parsed| {
                parsed
                    .render(&values)
                    .map(|rendered| rendered.numbered(7))
                    .map_err(str::to_string)
            })
        };
        for (pattern, written) in [
            ("UN{site.code}{lookup}-{nn}", "UN1216MNUPLR01-07"),
            ("{discoveredName|nospaces|upper|first:4}-{ip.4}", "DMB5-51"),
            ("{site|digits} {{x}} {mac|last:4}", "1216 {x} 7FFC"),
            (" {n}{vendor|lower|first:5} ", "7sicom"),
        ] {
            assert_eq!(name(pattern), Ok(Ok(written.to_string())), "{pattern}");
        }
        let nothing = NameValues::default();
        assert_eq!(
            parse("{site.code}-{nn}").map(|parsed| parsed.render(&nothing)),
            Ok(Err("site.code"))
        );
    }

    #[test]
    fn a_names_number_is_read_back() {
        let rendered = parse("AP-{nn}-x")
            .map(|parsed| parsed.render(&NameValues::default()))
            .unwrap_or(Err("pattern"));
        let number = |name: &str| {
            rendered
                .as_ref()
                .ok()
                .and_then(|rendered| rendered.number_of(name))
        };
        assert_eq!(number("ap-07-X"), Some(7));
        assert_eq!(number("AP-112-x"), Some(112));
        assert_eq!(number("AP-007-x"), None);
        assert_eq!(number("AP-7-x"), None);
        assert_eq!(number("AP-00-x"), None);
        assert_eq!(number("SW-07-x"), None);
    }

    #[test]
    fn a_lookup_table_says_what_a_device_is() {
        let table = |kind: &str, rows: &[(&str, &str)]| {
            LookupTable::read(Some(&json!(kind)), Some(&rows_json(rows)))
        };
        let device = NameValues {
            ip_address: Some("10.48.145.51"),
            mac_address: Some("00:05:0B:B0:7F:FC"),
            ..NameValues::default()
        };
        let by_octet = table("lastIpOctet", &[(".51", " MNUPLR01 "), ("51", "other")]);
        assert_eq!(
            by_octet.as_ref().and_then(|table| table.look_up(&device)),
            Some("MNUPLR01")
        );
        let by_mac = table("macAddress", &[("00050bb07ffc", "POS")]);
        assert_eq!(
            by_mac.as_ref().and_then(|table| table.look_up(&device)),
            Some("POS")
        );
        assert_eq!(table("serial", &[("1", "x")]), None);
        assert_eq!(
            mac_address_spellings(device.mac_address),
            [
                "00:05:0b:b0:7f:fc",
                "00-05-0b-b0-7f-fc",
                "0005.0bb0.7ffc",
                "00050bb07ffc"
            ]
        );
        assert!(is_address_in_range(device.ip_address, "10.*.*.50-60"));
        assert!(!is_address_in_range(device.ip_address, "10.48.144.0/24"));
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

    #[test]
    fn lookup_validation_normalization_and_lookup_table_cover_all_key_kinds_and_errors() {
        // Non-array, empty array, too many entries, non-object row, control char, key/value too long, empty value
        let ip_kind = Value::String("ipAddress".into());
        let mac_kind = Value::String("macAddress".into());
        let name_kind = Value::String("discoveredName".into());
        let octet_kind = Value::String("lastIpOctet".into());

        assert!(validate_lookup_entries(Some(&ip_kind), Some(&json!("not-list"))).is_err());
        assert_eq!(
            validate_lookup_entries(Some(&ip_kind), Some(&json!([]))),
            Ok(vec![])
        );
        let too_many: Vec<Value> = (0..=MAX_NAMING_LOOKUP_ENTRIES)
            .map(|i| json!({"key": format!("k{i}"), "value": "v"}))
            .collect();
        assert!(validate_lookup_entries(Some(&name_kind), Some(&Value::Array(too_many))).is_err());
        assert!(validate_lookup_entries(Some(&name_kind), Some(&json!(["bad-row"]))).is_err());
        assert!(validate_lookup_entries(
            Some(&name_kind),
            Some(&json!([{"key": "a\x07b", "value": "v"}]))
        )
        .is_err());
        let long_key = "k".repeat(MAX_NAMING_LOOKUP_KEY_LENGTH + 1);
        assert!(validate_lookup_entries(
            Some(&name_kind),
            Some(&json!([{"key": long_key, "value": "v"}]))
        )
        .is_err());
        let long_val = "v".repeat(MAX_NAMING_LOOKUP_VALUE_LENGTH + 1);
        assert!(validate_lookup_entries(
            Some(&name_kind),
            Some(&json!([{"key": "ok", "value": long_val}]))
        )
        .is_err());
        assert!(validate_lookup_entries(
            Some(&name_kind),
            Some(&json!([{"key": "ok", "value": "   "}]))
        )
        .is_err());

        // IPv4 + IPv6 + MAC + discoveredName normalization & LookupTable::read/look_up
        let ip_rows = rows_json(&[("10.0.1.5", "CORE1"), ("2001:DB8::1", "V6HOST")]);
        assert!(validate_lookup_entries(Some(&ip_kind), Some(&ip_rows)).is_ok());
        assert!(
            validate_lookup_entries(Some(&ip_kind), Some(&rows_json(&[("not-ip", "X")]))).is_err()
        );
        let ip_tbl = LookupTable::read(Some(&ip_kind), Some(&ip_rows));
        assert_eq!(
            ip_tbl.as_ref().and_then(|t| t.look_up(&NameValues {
                ip_address: Some("10.0.1.5"),
                ..NameValues::default()
            })),
            Some("CORE1")
        );
        assert_eq!(
            ip_tbl.as_ref().and_then(|t| t.look_up(&NameValues {
                ip_address: Some("2001:db8::1"),
                ..NameValues::default()
            })),
            Some("V6HOST")
        );

        let octet_tbl = LookupTable::read(
            Some(&octet_kind),
            Some(&json!([{"key": 51, "value": "SW51"}])),
        );
        assert_eq!(
            octet_tbl.as_ref().and_then(|t| t.look_up(&NameValues {
                ip_address: Some("10.0.0.51"),
                ..NameValues::default()
            })),
            Some("SW51")
        );

        let mac_tbl = LookupTable::read(
            Some(&mac_kind),
            Some(&rows_json(&[("AA-BB-CC-DD-EE-FF", "AP1")])),
        );
        assert_eq!(
            mac_tbl.as_ref().and_then(|t| t.look_up(&NameValues {
                mac_address: Some("aabb.ccdd.eeff"),
                ..NameValues::default()
            })),
            Some("AP1")
        );

        let name_tbl = LookupTable::read(
            Some(&name_kind),
            Some(&rows_json(&[("Switch-A", "FLOOR1")])),
        );
        assert_eq!(
            name_tbl.as_ref().and_then(|t| t.look_up(&NameValues {
                discovered_name: Some("switch-a"),
                ..NameValues::default()
            })),
            Some("FLOOR1")
        );
        assert!(LookupTable::read(Some(&json!("unknownKind")), Some(&ip_rows)).is_none());
        assert!(mac_address_spellings(None).is_empty());
        assert!(mac_address_spellings(Some("invalid")).is_empty());
    }
}
