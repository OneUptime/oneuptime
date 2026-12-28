//! A Sensitive Attribute Keys rule over a JSON text: the secrets under its keys hidden, everything
//! else as it was written (Node's `Utils/Telemetry/ScrubJsonKeys.ts`, at `9d77202ce4e`).
//!
//! A Sensitive Attribute Keys rule hides every text under a key that looks secret: an attribute's
//! own key, and a key inside a JSON text a value holds (#8993) - `http.request.body` =
//! `{"password":"hunter2"}`, an AI call's messages, a Fluentd record's array field - or that a log
//! body is (#6513). Every text under a key that names a secret is hidden, and each number there
//! that the rule says is sensitive under that key ([`HiddenNumbers`]); a key inside an OTLP
//! `{key, value}` pair names its value; other numbers, `true`, `false` and `null` stay as they are.
//! A string that is itself the JSON text of a list or a map is read the same way,
//! [`MAX_JSON_TEXTS_INSIDE_STRINGS`] deep.
//!
//! A list or a map under a key that the rule names is hidden the same way, text by text
//! ([`hide_every_text`]), so that it keeps its shape and each text has the token it has alone.
//!
//! Only what is hidden changes. The text is not parsed and written again - that would change its
//! numbers, its spaces and its escapes - it is read where it is written: each hidden text replaces
//! the string it was, written as JSON writes a string, and every other character stays where it
//! was. A text with nothing to hide comes back as it was. A text that only looks like JSON -
//! `{token}`, `[password reset] for ada`, a JSON text cut short - is plain text, which this rule
//! does not read.
//!
//! Within the record's bounds: each list and map counts its values against what the rule has left
//! of [`SCRUB_MAX_NESTED_VALUES_PER_RECORD`], and is read value by value up to
//! [`SCRUB_MAX_VALUE_DEPTH`] levels deep. A part past them - or a JSON text in a string past
//! [`MAX_JSON_TEXTS_INSIDE_STRINGS`] - is read as its JSON text: hidden whole when that text names a
//! secret, or sits under a key that does, and kept as it is otherwise. It fails closed, and keeps
//! the rest of the text.
//!
//! Every structural character of JSON is ASCII, so the text is read byte by byte, as Node read it
//! code unit by code unit.

use crate::otlp_codec::is_whole_number;
use crate::unpacked::may_be_read_as_json;
use serde_json::Value;
use std::collections::HashSet;

/// How many levels inside a JSON text a rule reads value by value (`SCRUB_MAX_VALUE_DEPTH`).
pub const SCRUB_MAX_VALUE_DEPTH: usize = 32;

/// How many values of a record's lists and maps one rule reads value by value
/// (`SCRUB_MAX_NESTED_VALUES_PER_RECORD`).
pub const SCRUB_MAX_NESTED_VALUES_PER_RECORD: usize = 10_000;

/// How many JSON texts, each held in a string of the one around it, a rule reads as JSON
/// (`MAX_JSON_TEXTS_INSIDE_STRINGS`).
pub const MAX_JSON_TEXTS_INSIDE_STRINGS: usize = 4;

const QUOTE: u8 = b'"';
const BACKSLASH: u8 = b'\\';
const OPEN_MAP: u8 = b'{';
const CLOSE_MAP: u8 = b'}';
const OPEN_LIST: u8 = b'[';
const CLOSE_LIST: u8 = b']';
const COMMA: u8 = b',';
const COLON: u8 = b':';

/// What JSON reads as space: a space, a tab, a line feed, a return.
pub(crate) fn is_json_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// What ends a number, `true`, `false` or `null`.
fn ends_scalar(byte: u8) -> bool {
    matches!(
        byte,
        COMMA | CLOSE_MAP | CLOSE_LIST | COLON | QUOTE | OPEN_MAP | OPEN_LIST
    ) || is_json_space(byte)
}

pub(crate) fn skip_space(text: &[u8], mut at: usize) -> usize {
    while text.get(at).copied().is_some_and(is_json_space) {
        at += 1;
    }
    at
}

/// Where the string that opens at `at` ends: after its closing quote.
pub(crate) fn string_end(text: &[u8], at: usize) -> usize {
    let mut from = at + 1;
    loop {
        let Some(quote) = text
            .get(from..)
            .and_then(|rest| rest.iter().position(|byte| *byte == QUOTE))
            .map(|offset| from + offset)
        else {
            return text.len();
        };
        // A quote after an odd run of backslashes is escaped.
        let backslashes = text
            .get(..quote)
            .unwrap_or_default()
            .iter()
            .rev()
            .take_while(|byte| **byte == BACKSLASH)
            .count();
        if backslashes % 2 == 0 {
            return quote + 1;
        }
        from = quote + 1;
    }
}

pub(crate) fn scalar_end(text: &[u8], at: usize) -> usize {
    let mut end = at + 1;
    while text.get(end).is_some_and(|byte| !ends_scalar(*byte)) {
        end += 1;
    }
    end.min(text.len())
}

/// The text a string token stands for: its escapes read.
fn read_string(text: &str, start: usize, end: usize) -> String {
    let written = text
        .get(start + 1..end.saturating_sub(1))
        .unwrap_or_default();
    if !written.contains('\\') {
        return written.to_string();
    }
    text.get(start..end)
        .and_then(|token| serde_json::from_str::<String>(token).ok())
        .unwrap_or_else(|| written.to_string())
}

/// Whether a text may be the JSON text of a list or a map: its first character past JSON's space
/// opens one (`mayBeJsonListOrMap`).
pub fn may_be_json_list_or_map(text: &str) -> bool {
    text.bytes()
        .find(|byte| !is_json_space(*byte))
        .is_some_and(|byte| byte == OPEN_MAP || byte == OPEN_LIST)
}

/// Whether a text is the JSON text of a list or a map (`isJsonListOrMap`).
pub fn is_json_list_or_map(text: &str) -> bool {
    may_be_json_list_or_map(text) && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

/// Whether the string token at `start` may stand for the JSON text of a list or a map: past the
/// spaces it opens with, it opens one - or an escape comes first, which may stand for a space or a
/// bracket. Cheap, and a string it says no to is not one.
fn may_hold_json_list_or_map(text: &[u8], start: usize, end: usize) -> bool {
    let mut at = start + 1;
    while at + 1 < end && text.get(at) == Some(&b' ') {
        at += 1;
    }
    matches!(text.get(at), Some(&OPEN_MAP | &OPEN_LIST | &BACKSLASH))
}

/// The lists and maps of a JSON text, in the order they open: where each starts, where it ends
/// (after its closing bracket) and how many values it holds. Read once, in one pass and without
/// recursion; one nested deeper than a rule reads value by value is not kept.
#[derive(Debug, Default)]
struct JsonTextStructure {
    starts: Vec<usize>,
    ends: Vec<usize>,
    sizes: Vec<usize>,
}

impl JsonTextStructure {
    /// Only of a JSON text that parses: the text of a list or a map.
    fn new(text: &[u8]) -> Self {
        let mut structure = Self::default();
        // The lists and maps open around `at`: each one's number, or none for one not kept.
        let mut open: Vec<Option<usize>> = Vec::new();
        let mut at = 0usize;
        while let Some(&byte) = text.get(at) {
            if is_json_space(byte) || byte == COLON {
                at += 1;
                continue;
            }
            if byte == COMMA {
                if let Some(Some(around)) = open.last() {
                    if let Some(size) = structure.sizes.get_mut(*around) {
                        *size += 1;
                    }
                }
                at += 1;
                continue;
            }
            if byte == CLOSE_MAP || byte == CLOSE_LIST {
                if let Some(Some(closed)) = open.pop() {
                    if let Some(end) = structure.ends.get_mut(closed) {
                        *end = at + 1;
                    }
                }
                at += 1;
                continue;
            }
            // A value starts here - or a key, which starts its map's entry.
            if let Some(Some(around)) = open.last() {
                if let Some(size) = structure.sizes.get_mut(*around).filter(|size| **size == 0) {
                    *size = 1;
                }
            }
            if byte == OPEN_MAP || byte == OPEN_LIST {
                let kept = (open.len() <= SCRUB_MAX_VALUE_DEPTH).then(|| structure.keep(at));
                open.push(kept);
                at += 1;
                continue;
            }
            at = if byte == QUOTE {
                string_end(text, at)
            } else {
                scalar_end(text, at)
            };
        }
        structure
    }

    fn keep(&mut self, start: usize) -> usize {
        self.starts.push(start);
        self.ends.push(start + 1);
        self.sizes.push(0);
        self.starts.len() - 1
    }

    /// The number of the list or map that opens at `start`.
    fn at(&self, start: usize) -> usize {
        self.starts.partition_point(|&opened| opened < start)
    }

    fn end_of(&self, start: usize) -> usize {
        self.ends.get(self.at(start)).copied().unwrap_or(start + 1)
    }

    fn size_of(&self, start: usize) -> usize {
        self.sizes.get(self.at(start)).copied().unwrap_or(0)
    }
}

/// Which numbers of the value of a secret key a rule hides.
#[derive(Debug)]
pub(crate) enum HiddenNumbers {
    /// Every one.
    All,
    /// Those written as one of these.
    Written(HashSet<String>),
}

impl HiddenNumbers {
    pub(crate) fn none() -> Self {
        Self::Written(HashSet::new())
    }

    fn hold(&self, digits: &str) -> bool {
        match self {
            Self::All => true,
            Self::Written(written) => written.contains(digits),
        }
    }
}

/// Gives which numbers under a secret key a rule hides, by the key and the JSON text of its value.
type NumbersUnderKey<'r> = &'r mut dyn FnMut(&str, &str) -> HiddenNumbers;

/// A Sensitive Attribute Keys rule as it reads one record's JSON texts (`ScrubJsonKeysRule`).
pub struct JsonKeysRule<'r> {
    /// Whether a key names a secret: the rule's key pattern.
    is_sensitive_key: &'r dyn Fn(&str) -> bool,
    /// What the rule makes of a text under such a key: its scrub action.
    hide_text: &'r mut dyn FnMut(&str) -> String,
    /// Which numbers of such a key's value it hides too; none when left out.
    numbers_under: Option<NumbersUnderKey<'r>>,
    /// Whether a text of digits in the value it reads is a whole number, which a row keeps so.
    digits_are_numbers: bool,
    /// What the rule has left of its record's allowance, counted down as it reads.
    remaining: usize,
    /// How many texts it hid.
    hidden: u64,
}

impl std::fmt::Debug for JsonKeysRule<'_> {
    /// What it has left and has hidden, and nothing of what it read.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JsonKeysRule")
            .field("remaining", &self.remaining)
            .field("hidden", &self.hidden)
            .finish()
    }
}

impl<'r> JsonKeysRule<'r> {
    /// A rule with its record's whole allowance.
    pub fn new(
        is_sensitive_key: &'r dyn Fn(&str) -> bool,
        hide_text: &'r mut dyn FnMut(&str) -> String,
    ) -> Self {
        Self {
            is_sensitive_key,
            hide_text,
            numbers_under: None,
            digits_are_numbers: false,
            remaining: SCRUB_MAX_NESTED_VALUES_PER_RECORD,
            hidden: 0,
        }
    }

    /// For a value in which each text of digits is a whole number: the rule reads it as a number.
    pub(crate) fn with_digits_as_numbers(mut self, digits_are_numbers: bool) -> Self {
        self.digits_are_numbers = digits_are_numbers;
        self
    }

    /// The rule hides numbers too: those that `numbers_under` gives for a secret key and the JSON
    /// text of its value.
    pub(crate) fn with_numbers(mut self, numbers_under: NumbersUnderKey<'r>) -> Self {
        self.numbers_under = Some(numbers_under);
        self
    }

    /// How many texts the rule hid so far.
    pub fn hidden(&self) -> u64 {
        self.hidden
    }

    fn hide(&mut self, text: &str) -> String {
        self.hidden += 1;
        (self.hide_text)(text)
    }

    fn numbers_under(&mut self, key: &str, json: &str) -> HiddenNumbers {
        self.numbers_under
            .as_mut()
            .map_or_else(HiddenNumbers::none, |numbers| numbers(key, json))
    }

    /// Whether a JSON text read as one text - a part past the bounds - names a secret anywhere:
    /// its words as written, or, when it holds an escape, as they read (`namesSecret`). One with
    /// an escape that is too large to be read may name one.
    fn names_secret(&self, json_text: &str) -> bool {
        if (self.is_sensitive_key)(json_text) {
            return true;
        }
        json_text.contains('\\')
            && (!may_be_read_as_json(json_text)
                || serde_json::from_str::<Value>(json_text)
                    .is_ok_and(|value| (self.is_sensitive_key)(&value.to_string())))
    }

    /// Whether a text may be the JSON text of a list or a map with a key that names a secret: a
    /// key is written as it is but for its escapes, so a text with no escape that names no secret
    /// anywhere holds no such key (`couldNameSecret`).
    fn could_name_secret(&self, text: &str) -> bool {
        may_be_json_list_or_map(text) && (text.contains('\\') || (self.is_sensitive_key)(text))
    }
}

/// One rule over one JSON text: what it hides, as replacements of the parts of the text they hide,
/// in the order of the text, none inside another (`JsonKeysReading`).
struct JsonKeysReading<'t, 'a, 'r> {
    text: &'t str,
    structure: JsonTextStructure,
    rule: &'a mut JsonKeysRule<'r>,
    /// How many JSON texts, each a string of the one around it, this one is in.
    json_depth: usize,
    replacements: Vec<(usize, usize, String)>,
}

impl JsonKeysReading<'_, '_, '_> {
    /// The JSON text with each part this read hides replaced, each written as JSON writes a string.
    fn written(&self) -> String {
        let mut written = String::with_capacity(self.text.len());
        let mut copied_up_to = 0usize;
        for (start, end, hidden) in &self.replacements {
            written.push_str(self.text.get(copied_up_to..*start).unwrap_or_default());
            written.push_str(&Value::String(hidden.clone()).to_string());
            copied_up_to = *end;
        }
        written.push_str(self.text.get(copied_up_to..).unwrap_or_default());
        written
    }

    /// The value at `at`, `depth` levels inside the JSON text: read, and its end returned.
    /// `secret`: it sits under a key that names a secret, and these are the numbers hidden there.
    fn read_value(&mut self, at: usize, depth: usize, secret: Option<&HiddenNumbers>) -> usize {
        let bytes = self.text.as_bytes();
        match bytes.get(at) {
            Some(&QUOTE) => {
                let end = string_end(bytes, at);
                if let Some(numbers) = secret {
                    let text = read_string(self.text, at, end);
                    if !self.is_number(&text) || numbers.hold(&text) {
                        self.hide(at, end, &text);
                    }
                } else {
                    self.read_string_as_json_text(at, end);
                }
                end
            }
            Some(&OPEN_MAP | &OPEN_LIST) => self.read_list_or_map(at, depth, secret),
            // A number, true, false or null: kept under a secret key too, unless the rule hides
            // the number.
            first => {
                let end = scalar_end(bytes, at);
                let is_number = first.is_some_and(|byte| *byte == b'-' || byte.is_ascii_digit());
                if let Some(numbers) = secret.filter(|_| is_number) {
                    let digits = self.text.get(at..end).unwrap_or_default();
                    if numbers.hold(digits) {
                        self.hide(at, end, digits);
                    }
                }
                end
            }
        }
    }

    /// Whether a text of the value itself, not of a JSON text inside it, is a whole number.
    fn is_number(&self, text: &str) -> bool {
        self.rule.digits_are_numbers && self.json_depth == 0 && is_whole_number(text)
    }

    fn hide(&mut self, start: usize, end: usize, text: &str) {
        let hidden = self.rule.hide(text);
        self.replacements.push((start, end, hidden));
    }

    fn value_end(&self, at: usize) -> usize {
        let bytes = self.text.as_bytes();
        match bytes.get(at) {
            Some(&QUOTE) => string_end(bytes, at),
            Some(&OPEN_MAP | &OPEN_LIST) => self.structure.end_of(at),
            _ => scalar_end(bytes, at),
        }
    }

    /// Which numbers the rule hides of the value at `at`, which the secret key `key` names.
    fn numbers_under(&mut self, key: &str, at: usize) -> HiddenNumbers {
        let json = self.text.get(at..self.value_end(at)).unwrap_or_default();
        self.rule.numbers_under(key, json)
    }

    fn read_list_or_map(
        &mut self,
        at: usize,
        depth: usize,
        secret: Option<&HiddenNumbers>,
    ) -> usize {
        let bytes = self.text.as_bytes();
        let end = self.structure.end_of(at);
        let size = self.structure.size_of(at);
        if size == 0 {
            return end;
        }
        if depth >= SCRUB_MAX_VALUE_DEPTH || size > self.rule.remaining {
            // Past the bounds: read as its JSON text, as it is written here.
            let written = self.text.get(at..end).unwrap_or_default();
            if secret.is_some() || self.rule.names_secret(written) {
                self.hide(at, end, written);
            }
            return end;
        }
        self.rule.remaining -= size;
        if bytes.get(at) == Some(&OPEN_LIST) {
            let mut next = at + 1;
            for _ in 0..size {
                next = self.read_value(skip_space(bytes, next), depth + 1, secret);
                // Past the comma, or the closing bracket after the last.
                next = skip_space(bytes, next) + 1;
            }
            return end;
        }
        // A map: its keys first, so a pair's key is known before its value.
        let mut entries: Vec<(String, usize)> = Vec::with_capacity(size);
        let mut next = at + 1;
        for _ in 0..size {
            let key_start = skip_space(bytes, next);
            let key_end = string_end(bytes, key_start);
            // Past the colon.
            let value_start = skip_space(bytes, skip_space(bytes, key_end) + 1);
            entries.push((read_string(self.text, key_start, key_end), value_start));
            next = skip_space(bytes, self.value_end(value_start)) + 1;
        }
        if secret.is_some() {
            // Whatever keys it has, it is the value of the secret key it sits under.
            for (_, value_start) in entries {
                self.read_value(value_start, depth + 1, secret);
            }
            return end;
        }
        let secret_of_pair = self.secret_of_pair(&entries);
        for (key, value_start) in entries {
            let named = match &secret_of_pair {
                Some(named) if key == "value" => Some(named),
                _ => (self.rule.is_sensitive_key)(&key).then_some(&key),
            };
            let numbers = named.map(|named| self.numbers_under(named, value_start));
            self.read_value(value_start, depth + 1, numbers.as_ref());
        }
        end
    }

    /// The key that a key-value pair names a secret with, as OTLP writes one -
    /// `{"key": "db.password", "value": {...}}`: its `value` is the secret. A key written twice is
    /// read both times.
    fn secret_of_pair(&self, entries: &[(String, usize)]) -> Option<String> {
        let bytes = self.text.as_bytes();
        let mut has_value = false;
        let mut secret = None;
        for (key, value_start) in entries {
            if key == "value" {
                has_value = true;
            } else if key == "key" && bytes.get(*value_start) == Some(&QUOTE) {
                let named = read_string(self.text, *value_start, string_end(bytes, *value_start));
                if (self.rule.is_sensitive_key)(&named) {
                    secret = Some(named);
                }
            }
        }
        secret.filter(|_| has_value)
    }

    /// A string under no secret key, which may be a JSON text of its own: read as one, a level
    /// deeper, and written back when the rule hid something in it.
    fn read_string_as_json_text(&mut self, start: usize, end: usize) {
        if !may_hold_json_list_or_map(self.text.as_bytes(), start, end) {
            return;
        }
        let inside = read_string(self.text, start, end);
        if self.json_depth >= MAX_JSON_TEXTS_INSIDE_STRINGS {
            // Deeper than a rule reads as JSON: read as its JSON text, hidden whole when that text
            // names a secret.
            if is_json_list_or_map(&inside) && self.rule.names_secret(&inside) {
                self.hide(start, end, &inside);
            }
            return;
        }
        let scrubbed = hide_in_json_text(&inside, self.rule, self.json_depth + 1);
        if scrubbed != inside {
            self.replacements.push((start, end, scrubbed));
        }
    }
}

/// One rule over a text a record stores, `json_depth` JSON texts inside the one it was handed: the
/// JSON text of a list or a map read key by key, anything else kept (`hideInJsonText`).
fn hide_in_json_text(text: &str, rule: &mut JsonKeysRule<'_>, json_depth: usize) -> String {
    if !rule.could_name_secret(text) || !is_json_list_or_map(text) {
        return text.to_string();
    }
    let structure = JsonTextStructure::new(text.as_bytes());
    // The list or map the text is: the first one in it.
    let (Some(&first), Some(&size)) = (structure.starts.first(), structure.sizes.first()) else {
        return text.to_string();
    };
    if size == 0 {
        return text.to_string();
    }
    if size > rule.remaining {
        // Past what the record has left: read as one text, hidden whole when it names a secret.
        return if rule.names_secret(text) {
            rule.hide(text)
        } else {
            text.to_string()
        };
    }
    let mut reading = JsonKeysReading {
        text,
        structure,
        rule,
        json_depth,
        replacements: Vec::new(),
    };
    reading.read_value(first, 0, None);
    reading.written()
}

/// A Sensitive Attribute Keys rule over one text a record stores that no secret key names - an
/// attribute's value, a text inside a list or a map value, a log body (`hideUnderSensitiveKeys`):
/// when it is the JSON text of a list or a map, the texts under each key inside it that names a
/// secret are hidden, and the JSON texts its strings hold are read the same way. Any other text is
/// kept: this rule reads no free text. The text comes back as it was when nothing was hidden.
pub fn hide_under_sensitive_keys(text: &str, rule: &mut JsonKeysRule<'_>) -> String {
    hide_in_json_text(text, rule, 0)
}

/// The JSON text of a list or a map whose own key, `key`, the rule names, with every text in it
/// hidden and its shape kept. One that holds more values than a rule reads is hidden whole. None
/// for a text that is no list and no map.
pub(crate) fn hide_every_text(
    key: &str,
    json: &str,
    rule: &mut JsonKeysRule<'_>,
) -> Option<String> {
    if !is_json_list_or_map(json) {
        return None;
    }
    let structure = JsonTextStructure::new(json.as_bytes());
    let first = *structure.starts.first()?;
    if structure.size_of(first) > rule.remaining {
        return Some(rule.hide(json));
    }
    let numbers = rule.numbers_under(key, json);
    let mut reading = JsonKeysReading {
        text: json,
        structure,
        rule,
        json_depth: 0,
        replacements: Vec::new(),
    };
    reading.read_value(first, 0, Some(&numbers));
    Some(reading.written())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_secret(key: &str) -> bool {
        let lower = key.to_ascii_lowercase();
        ["password", "token", "secret"]
            .iter()
            .any(|word| lower.contains(word))
    }

    fn hidden(text: &str) -> (String, u64) {
        let mut hide = |_: &str| "[REDACTED]".to_string();
        let mut rule = JsonKeysRule::new(&is_secret, &mut hide);
        let out = hide_under_sensitive_keys(text, &mut rule);
        (out, rule.hidden())
    }

    #[test]
    fn a_text_under_a_secret_key_is_hidden_and_the_rest_kept_as_written() {
        assert_eq!(
            hidden(r#"{"user":"ada","password":"hunter2"}"#),
            (r#"{"user":"ada","password":"[REDACTED]"}"#.to_string(), 1)
        );
        // Spaces, numbers and escapes elsewhere stay as written.
        assert_eq!(
            hidden("{ \"n\": 1.50, \"big\": 12345678901234567890, \"token\" : \"a\\u0062c\" }").0,
            "{ \"n\": 1.50, \"big\": 12345678901234567890, \"token\" : \"[REDACTED]\" }"
        );
        // Every text under it, a list's and a map's; numbers, true, false and null kept.
        assert_eq!(
            hidden(r#"{"secret":{"a":"x","b":[1,"y",true,null]}}"#).0,
            r#"{"secret":{"a":"[REDACTED]","b":[1,"[REDACTED]",true,null]}}"#
        );
    }

    fn written(numbers: &[&str]) -> HiddenNumbers {
        HiddenNumbers::Written(numbers.iter().map(|digits| (*digits).to_string()).collect())
    }

    #[test]
    fn a_number_is_asked_about_with_the_secret_key_it_is_under() {
        let read = |text: &str, digits_are_numbers| {
            let mut asked = Vec::new();
            let mut hide = |text: &str| format!("<{text}>");
            let mut numbers = |key: &str, json: &str| {
                asked.push(format!("{key}={json}"));
                written(&["42"])
            };
            let mut rule = JsonKeysRule::new(&is_secret, &mut hide)
                .with_digits_as_numbers(digits_are_numbers)
                .with_numbers(&mut numbers);
            let left = hide_under_sensitive_keys(text, &mut rule);
            (left, asked)
        };
        // By each outermost secret key once, a pair's by the key it names; what is under none, or
        // elsewhere in the text, is not asked about.
        let (left, asked) = read(
            r#"{"n":42,"token":42,"uses":[{"secret":[7, 42,{"token":42}],"n":42}],
                "pair":{"key":"db.password","value":{"intValue":42}},
                "log":"{\"token\":42,\"n\":42}","tokens":true}"#,
            false,
        );
        assert_eq!(
            left,
            r#"{"n":42,"token":"<42>","uses":[{"secret":[7, "<42>",{"token":"<42>"}],"n":42}],
                "pair":{"key":"db.password","value":{"intValue":"<42>"}},
                "log":"{\"token\":\"<42>\",\"n\":42}","tokens":true}"#
        );
        assert_eq!(
            asked,
            [
                "token=42",
                r#"secret=[7, 42,{"token":42}]"#,
                r#"db.password={"intValue":42}"#,
                "token=42",
                "tokens=true",
            ]
        );
        // Digits that are whole numbers are asked about as numbers are, but for those of a JSON
        // text inside: they are texts.
        let digits = r#"[{"token":"42","n":"42"},{"token":"7"},"{\"token\":\"7\"}"]"#;
        assert_eq!(
            read(digits, true).0,
            r#"[{"token":"<42>","n":"42"},{"token":"7"},"{\"token\":\"<7>\"}"]"#
        );
        assert_eq!(
            read(digits, false).0,
            r#"[{"token":"<42>","n":"42"},{"token":"<7>"},"{\"token\":\"<7>\"}"]"#
        );
    }

    #[test]
    fn an_otlp_pair_whose_key_names_a_secret_hides_its_value() {
        assert_eq!(
            hidden(r#"[{"key":"db.password","value":{"stringValue":"pw"}},{"key":"db.user","value":"u"}]"#).0,
            r#"[{"key":"db.password","value":{"stringValue":"[REDACTED]"}},{"key":"db.user","value":"u"}]"#
        );
    }

    #[test]
    fn a_json_text_inside_a_string_is_read_too() {
        let inner = r#"{"password":"hunter2"}"#;
        let text = serde_json::json!({ "log": inner }).to_string();
        let expected = serde_json::json!({ "log": r#"{"password":"[REDACTED]"}"# }).to_string();
        assert_eq!(hidden(&text).0, expected);
    }

    #[test]
    fn what_is_no_json_text_of_a_list_or_a_map_is_kept() {
        for text in [
            "password=hunter2",
            "{token}",
            "[password reset] for ada",
            r#"{"password":"cut short"#,
            r#""password""#,
            "",
        ] {
            assert_eq!(hidden(text), (text.to_string(), 0), "{text}");
        }
    }

    #[test]
    fn a_part_past_the_bounds_is_hidden_whole_when_it_names_a_secret() {
        let deep = format!("{}{}", "[".repeat(40), "]".repeat(40));
        assert_eq!(hidden(&deep), (deep.clone(), 0));
        let deep_secret = format!("{{\"a\":{}\"token\"{}}}", "[".repeat(40), "]".repeat(40));
        let (out, count) = hidden(&deep_secret);
        assert_eq!(count, 1);
        assert!(
            out.contains("[REDACTED]") && !out.contains("token"),
            "{out}"
        );
        // One that is too large to be read for what its escapes spell may name one.
        let mut hide = |_: &str| String::new();
        let rule = JsonKeysRule::new(&is_secret, &mut hide);
        let zeros = |count| format!("[\"\\u0061\"{}]", ",0".repeat(count));
        assert!(!rule.names_secret(&zeros(1_000_000)));
        assert!(rule.names_secret(&zeros(1_100_000)));
    }

    #[test]
    fn a_list_or_a_map_whose_key_is_named_is_hidden_text_by_text() {
        let hidden = |json: &str, digits_are_numbers| {
            let mut hide = |text: &str| format!("<{text}>");
            let mut numbers = |key: &str, _: &str| written(&[key]);
            let mut rule = JsonKeysRule::new(&is_secret, &mut hide)
                .with_digits_as_numbers(digits_are_numbers)
                .with_numbers(&mut numbers);
            let left = hide_every_text("42", json, &mut rule);
            (left, rule.hidden())
        };
        let list = r#"[ "a", {"b":"c", "d":[1.50,42,true,null,"7","42"]}, "{\"e\":1}" ]"#;
        assert_eq!(
            hidden(list, false),
            (
                Some(
                    r#"[ "<a>", {"b":"<c>", "d":[1.50,"<42>",true,null,"<7>","<42>"]}, "<{\"e\":1}>" ]"#
                        .to_string()
                ),
                6
            )
        );
        // Digits that are whole numbers are hidden as numbers are.
        assert_eq!(
            hidden(r#"["7","42","x"]"#, true),
            (Some(r#"["7","<42>","<x>"]"#.to_string()), 2)
        );
        for text in ["", "a", "7", r#""a""#, r#"["a""#, "{a}"] {
            assert_eq!(hidden(text, false), (None, 0), "{text}");
        }
        // What is past the bounds is hidden whole.
        let long = format!("[1{}]", ",1".repeat(SCRUB_MAX_NESTED_VALUES_PER_RECORD));
        assert_eq!(hidden(&long, false), (Some(format!("<{long}>")), 1));
        let deep = format!("{}1{}", "[".repeat(40), "]".repeat(40));
        let (left, count) = hidden(&deep, false);
        assert_eq!(count, 1);
        assert_eq!(
            left,
            Some(format!(
                "{}\"<{}1{}>\"{}",
                "[".repeat(32),
                "[".repeat(8),
                "]".repeat(8),
                "]".repeat(32)
            ))
        );
    }

    #[test]
    fn the_structure_counts_each_list_and_map() {
        let text = br#"{"a":[1,2,3],"b":{},"c":[]}"#;
        let structure = JsonTextStructure::new(text);
        assert_eq!(structure.starts, [0, 5, 17, 24]);
        assert_eq!(structure.sizes, [3, 3, 0, 0]);
        assert_eq!(structure.ends, [27, 12, 19, 26]);
        assert_eq!(string_end(br#""a\"b" x"#, 0), 6);
        assert_eq!(scalar_end(b"123,", 0), 3);
    }
}
