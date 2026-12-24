//! A pattern rule over the JSON text of a list or a map, which stays JSON (Node's
//! `Utils/Telemetry/ScrubJsonText.ts`, #8923).
//!
//! Telemetry stores many texts that are JSON: a log body sent as a map, a JSON log line, an AI
//! call's messages. A pattern rule reads such a text as it reads: each string's escapes read as
//! the characters they stand for, its keys, quotes and punctuation in place. So it finds what
//! follows a line break, and an address whose `@` is written `\u0040`. A person may have written a
//! pattern of their own against the stored text, so that one reads the text as it is written too.
//!
//! A match is replaced inside the values it covers, and only there: the part of each string it
//! covers, a key's too, and each number, `true`, `false` or `null` it touches, which becomes a
//! string of what the rule left of it. All else stays as it was written, so the text stays JSON
//! with the same lists and maps. A match never splits a character: where it would start or end
//! inside an escape, it does so after it.
//!
//! A string that is itself the JSON text of a list or a map is read the same way,
//! [`MAX_JSON_TEXTS_INSIDE_STRINGS`] deep. Every structural character of JSON is ASCII, so
//! positions are bytes.

use crate::otlp_codec::is_whole_number;
use crate::scrub_json_keys::{
    is_json_list_or_map, is_json_space, scalar_end, skip_space, string_end,
    MAX_JSON_TEXTS_INSIDE_STRINGS,
};
use ou_data_classifier::text_readings::{merge_ranges, TextRange};
use std::borrow::Cow;
use std::collections::HashMap;

/// A pattern rule as it reads one value.
pub(crate) struct PatternRule<'r> {
    /// Where the rule finds what it hides in a text, left to right.
    find: &'r dyn Fn(&str) -> Vec<TextRange>,
    /// What the rule leaves of a match.
    hide: &'r mut dyn FnMut(&str) -> String,
    /// Whether it reads a JSON text as it is written too, as a Custom Regex rule does.
    reads_as_written: bool,
    /// How many pieces it hid.
    hidden: u64,
}

impl<'r> PatternRule<'r> {
    pub(crate) fn new(
        find: &'r dyn Fn(&str) -> Vec<TextRange>,
        hide: &'r mut dyn FnMut(&str) -> String,
        reads_as_written: bool,
    ) -> Self {
        Self {
            find,
            hide,
            reads_as_written,
            hidden: 0,
        }
    }

    /// How many pieces the rule hid so far.
    pub(crate) fn hidden(&self) -> u64 {
        self.hidden
    }

    fn hide(&mut self, matched: &str) -> String {
        self.hidden += 1;
        (self.hide)(matched)
    }
}

/// What a rule leaves of one text a record stores (`scrubText`): the JSON text of a list or a map
/// stays JSON, any other text has each match replaced. None when the rule hides nothing in it.
pub(crate) fn scrub_text(text: &str, rule: &mut PatternRule<'_>) -> Option<String> {
    let has_escape = text.contains('\\');
    if has_escape && is_json_list_or_map(text) {
        return scrub_json_text(text, rule, 0, None);
    }
    let found = (rule.find)(text);
    if found.is_empty() {
        return None;
    }
    if !has_escape && is_json_list_or_map(text) {
        return scrub_json_text(text, rule, 0, Some(found));
    }
    Some(hide_matches(text, &found, rule))
}

/// What a rule leaves of a list or a map that was sent as one and is stored as the JSON text
/// `stored`: its shape and its keys stay, and each of its texts is read as [`scrub_text`] reads
/// one. `found` is what the rule finds in the whole JSON text, by the keys and the words around a
/// value: it is hidden in the texts and the numbers that hold it (`placeRangesOnStrings`,
/// `placeRangesOnNumbers`). A number nothing was found on stays the number it is.
pub(crate) fn scrub_list_or_map(
    stored: &str,
    found: &[TextRange],
    rule: &mut PatternRule<'_>,
) -> Option<String> {
    if !is_json_list_or_map(stored) {
        return scrub_text(stored, rule);
    }
    let reading = JsonTextReading::new(stored);
    let (in_texts, in_numbers) = place_on_values(&reading, found);
    let find_alone = rule.find;
    // By the text's words, as Node placed them: the same text twice is hidden twice.
    let find = |text: &str| {
        let mut ranges = find_alone(text);
        if let Some(placed) = in_texts.get(text) {
            ranges.extend(placed);
            ranges = merge_ranges(ranges);
        }
        ranges
    };
    let mut rule_of_texts = PatternRule::new(&find, &mut *rule.hide, rule.reads_as_written);
    let mut written = JsonRewrite::of(stored);
    for value in &reading.values {
        let text = reading.text_of(value);
        let left = if !value.is_string {
            in_numbers
                .get(text)
                .map(|ranges| hide_matches(text, ranges, &mut rule_of_texts))
        } else if reading.is_key(value) {
            None
        } else {
            scrub_text(text, &mut rule_of_texts)
        };
        if let Some(left) = left.filter(|left| left != text) {
            written.replace(value, &json_string_text(&left));
        }
    }
    let hidden = rule_of_texts.hidden;
    rule.hidden += hidden;
    written.finished()
}

/// Where the numbers in the JSON text of a list or a map are, and with `digits_are_numbers` the
/// texts of digits in it too.
pub(crate) fn numbers_of_json_text(json: &str, digits_are_numbers: bool) -> Vec<TextRange> {
    let reading = JsonTextReading::new(json);
    reading
        .values
        .iter()
        .filter(|value| {
            if value.is_string {
                digits_are_numbers
                    && !reading.is_key(value)
                    && is_whole_number(reading.text_of(value))
            } else {
                is_number(json, value)
            }
        })
        .map(JsonValue::text_range)
        .collect()
}

/// A text that is no JSON text with each match replaced.
fn hide_matches(text: &str, found: &[TextRange], rule: &mut PatternRule<'_>) -> String {
    let mut left = String::with_capacity(text.len());
    let mut copied_up_to = 0usize;
    for &(start, end) in found {
        if start < copied_up_to {
            continue;
        }
        left.push_str(&text[copied_up_to..start]);
        left.push_str(&rule.hide(&text[start..end]));
        copied_up_to = end;
    }
    left.push_str(&text[copied_up_to..]);
    left
}

/// One rule over a JSON text, `depth` JSON texts inside the one it was handed (`scrubJsonTextAt`).
/// `already_found`: what the rule is known to find in this text as it is written, so it is not
/// asked again. None when nothing was hidden.
fn scrub_json_text(
    json: &str,
    rule: &mut PatternRule<'_>,
    depth: usize,
    already_found: Option<Vec<TextRange>>,
) -> Option<String> {
    let has_escape = json.contains('\\');
    // With an escape a built-in pattern does not read the text as it is written: it would find
    // there what the application never wrote.
    let as_written = if !has_escape || rule.reads_as_written {
        already_found.unwrap_or_else(|| (rule.find)(json))
    } else {
        Vec::new()
    };
    if !has_escape && as_written.is_empty() {
        return None;
    }
    let reading = JsonTextReading::new(json);
    let mut found = as_written;
    if has_escape {
        let mut places = Places::new(&reading);
        for range in &mut found {
            *range = (
                places.at_a_character(range.0),
                places.at_a_character(range.1),
            );
        }
        for (start, end) in (rule.find)(&reading.readable) {
            found.push((places.as_written(start), places.as_written(end)));
        }
    }
    // A match of no text hides nothing here.
    found.retain(|(start, end)| start < end);
    hide_in_values(&reading, &merge_ranges(found), rule, depth)
}

/// A JSON text with each match - left to right, none splitting a character - replaced inside the
/// values it covers, and each string that is a JSON text of its own read as one (`rewriteValues`).
fn hide_in_values(
    reading: &JsonTextReading<'_>,
    matches: &[TextRange],
    rule: &mut PatternRule<'_>,
    depth: usize,
) -> Option<String> {
    let mut places = Places::new(reading);
    let mut written = JsonRewrite::of(reading.json);
    let mut matches = matches;
    for (index, value) in reading.values.iter().enumerate() {
        let (text_start, text_end) = value.text_range();
        // The matches that end before this value are behind it for good.
        let behind = matches.iter().take_while(|(_, end)| *end <= text_start);
        matches = matches.get(behind.count()..).unwrap_or_default();
        let parts: Vec<TextRange> = matches
            .iter()
            .take_while(|(start, _)| *start < text_end)
            .map(|&(start, end)| (start.max(text_start), end.min(text_end)))
            .filter(|(start, end)| start < end)
            .collect();
        let parts_as_read: Vec<TextRange> = parts
            .iter()
            .map(|&(start, end)| (places.in_text(index, start), places.in_text(index, end)))
            .collect();

        let text = reading.text_of(value);
        // Only a string a match reaches into, or whose text holds an escape of its own: the text
        // around any other read every character of it.
        let may_hold_json = value.is_string
            && depth < MAX_JSON_TEXTS_INSIDE_STRINGS
            && (!parts.is_empty() || (value.has_escape && text.contains('\\')));
        if may_hold_json && is_json_list_or_map(text) {
            let left = scrub_json_text(text, rule, depth + 1, Some(parts_as_read));
            if let Some(left) = left.filter(|left| left != text) {
                written.replace(value, &json_string_text(&left));
            }
            continue;
        }
        if parts.is_empty() {
            continue;
        }
        let mut left = String::new();
        let mut copied_up_to = text_start;
        for (&(start, end), &(read_start, read_end)) in parts.iter().zip(&parts_as_read) {
            left.push_str(&reading.json[copied_up_to..start]);
            left.push_str(&json_string_text(&rule.hide(&text[read_start..read_end])));
            copied_up_to = end;
        }
        left.push_str(&reading.json[copied_up_to..text_end]);
        written.replace(value, &left);
    }
    written.finished()
}

/// What was found in the whole JSON text of a list or a map, placed on each of its texts and each
/// of its numbers that holds some of it, by what the text or the number is: ranges of it as it
/// reads. What starts or ends inside an escape is left out, and so is what is on a key.
type Placed<'r> = HashMap<&'r str, Vec<TextRange>>;

fn place_on_values<'r>(
    reading: &'r JsonTextReading<'_>,
    found: &[TextRange],
) -> (Placed<'r>, Placed<'r>) {
    let mut in_texts = Placed::new();
    let mut in_numbers = Placed::new();
    let mut places = Places::new(reading);
    for &(start, end) in found {
        let first = reading.values.partition_point(|value| value.end <= start);
        for (index, value) in reading.values.iter().enumerate().skip(first) {
            if value.start >= end {
                break;
            }
            let (text_start, text_end) = value.text_range();
            let (start, end) = (start.max(text_start), end.min(text_end));
            let placed = if value.is_string && !reading.is_key(value) {
                &mut in_texts
            } else if is_number(reading.json, value) {
                &mut in_numbers
            } else {
                continue;
            };
            if start < end
                && places.at_a_character(start) == start
                && places.at_a_character(end) == end
            {
                placed
                    .entry(reading.text_of(value))
                    .or_default()
                    .push((places.in_text(index, start), places.in_text(index, end)));
            }
        }
    }
    for ranges in in_texts.values_mut().chain(in_numbers.values_mut()) {
        *ranges = merge_ranges(std::mem::take(ranges));
    }
    (in_texts, in_numbers)
}

/// A JSON text with some of its values replaced, each by a string.
struct JsonRewrite<'t> {
    json: &'t str,
    written: String,
    /// The JSON text before this is in `written` already.
    copied_up_to: usize,
}

impl<'t> JsonRewrite<'t> {
    fn of(json: &'t str) -> Self {
        Self {
            json,
            written: String::new(),
            copied_up_to: 0,
        }
    }

    /// The value as a string: `text` is what JSON writes between its quotes.
    fn replace(&mut self, value: &JsonValue, text: &str) {
        self.written
            .push_str(&self.json[self.copied_up_to..value.start]);
        self.written.push('"');
        self.written.push_str(text);
        self.written.push('"');
        self.copied_up_to = value.end;
    }

    /// The whole text; none when no value was replaced.
    fn finished(mut self) -> Option<String> {
        if self.copied_up_to == 0 {
            return None;
        }
        self.written.push_str(&self.json[self.copied_up_to..]);
        Some(self.written)
    }
}

/// A value of a JSON text a match can cover: a string - a key or a value - or a number, `true`,
/// `false` or `null`.
struct JsonValue {
    /// Where it is in the JSON text, a string's quotes included.
    start: usize,
    end: usize,
    /// Where it is in the text as it reads.
    read_start: usize,
    read_end: usize,
    is_string: bool,
    has_escape: bool,
}

impl JsonValue {
    /// Where its characters are in the JSON text: a string's between its quotes.
    fn text_range(&self) -> TextRange {
        if self.is_string {
            (self.start + 1, self.end - 1)
        } else {
            (self.start, self.end)
        }
    }
}

/// The JSON text of a list or a map as a pattern reads it, and where each of its values is.
struct JsonTextReading<'t> {
    json: &'t str,
    /// The JSON text with each string's escapes read.
    readable: Cow<'t, str>,
    values: Vec<JsonValue>,
}

impl<'t> JsonTextReading<'t> {
    /// Only of a text that is the JSON text of a list or a map.
    fn new(json: &'t str) -> Self {
        let bytes = json.as_bytes();
        let mut values = Vec::new();
        let mut readable = String::new();
        // The JSON text before this is in `readable` already.
        let mut copied_up_to = 0usize;
        let mut at = 0usize;
        while let Some(&byte) = bytes.get(at) {
            if is_json_space(byte) || matches!(byte, b'{' | b'}' | b'[' | b']' | b':' | b',') {
                at += 1;
                continue;
            }
            let is_string = byte == b'"';
            let start = at;
            at = if is_string {
                string_end(bytes, start)
            } else {
                scalar_end(bytes, start)
            };
            let has_escape = is_string && json[start..at].contains('\\');
            let read_start = readable.len() + (start - copied_up_to);
            if has_escape {
                readable.push_str(&json[copied_up_to..=start]);
                copied_up_to = start + 1;
                for (escape_start, escape_end, character) in escapes_of(&json[start + 1..at - 1]) {
                    readable.push_str(&json[copied_up_to..start + 1 + escape_start]);
                    readable.push(character);
                    copied_up_to = start + 1 + escape_end;
                }
                readable.push_str(&json[copied_up_to..at]);
                copied_up_to = at;
            }
            values.push(JsonValue {
                start,
                end: at,
                read_start,
                read_end: readable.len() + (at - copied_up_to),
                is_string,
                has_escape,
            });
        }
        let readable = if copied_up_to == 0 {
            Cow::Borrowed(json)
        } else {
            readable.push_str(&json[copied_up_to..]);
            Cow::Owned(readable)
        };
        Self {
            json,
            readable,
            values,
        }
    }

    /// A value's characters as they read.
    fn text_of(&self, value: &JsonValue) -> &str {
        let quote = usize::from(value.is_string);
        &self.readable[value.read_start + quote..value.read_end - quote]
    }

    /// Whether a string is a map's key: its colon follows.
    fn is_key(&self, value: &JsonValue) -> bool {
        let bytes = self.json.as_bytes();
        value.is_string && bytes.get(skip_space(bytes, value.end)) == Some(&b':')
    }
}

fn is_number(json: &str, value: &JsonValue) -> bool {
    json.as_bytes()
        .get(value.start)
        .is_some_and(|byte| *byte == b'-' || byte.is_ascii_digit())
}

/// The escapes of a string's text, left to right: where each starts and ends, and the character it
/// stands for.
fn escapes_of(written: &str) -> impl Iterator<Item = (usize, usize, char)> + '_ {
    let mut read_up_to = 0usize;
    std::iter::from_fn(move || {
        let start = read_up_to + written.get(read_up_to..)?.find('\\')?;
        let (character, length) = read_escape(written.as_bytes(), start);
        read_up_to = start + length;
        Some((start, read_up_to, character))
    })
}

/// The character the escape at `at` stands for, and how long the escape is. The two halves of a
/// surrogate pair are one character, though each is an escape; one half alone stands for none.
fn read_escape(written: &[u8], at: usize) -> (char, usize) {
    let character = match written.get(at + 1) {
        Some(b'u') => {
            let first = code_unit(written, at);
            let pair = [first, code_unit(written, at + 6)];
            let mut read = char::decode_utf16(pair.into_iter().flatten());
            return match read.next() {
                Some(Ok(character)) => (character, 6 * character.len_utf16()),
                _ => (char::REPLACEMENT_CHARACTER, 6),
            };
        }
        Some(b'b') => '\u{8}',
        Some(b'f') => '\u{c}',
        Some(b'n') => '\n',
        Some(b'r') => '\r',
        Some(b't') => '\t',
        // A quote, a backslash or a slash stands for itself.
        other => other.map_or('\\', |byte| char::from(*byte)),
    };
    (character, 2)
}

/// The UTF-16 code unit a `\uXXXX` at `at` stands for.
fn code_unit(written: &[u8], at: usize) -> Option<u16> {
    let digits = written.get(at..at + 6)?.strip_prefix(b"\\u")?;
    u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// A text as JSON writes it between the quotes of a string.
fn json_string_text(text: &str) -> Cow<'_, str> {
    if !text
        .bytes()
        .any(|byte| byte < 0x20 || byte == b'"' || byte == b'\\')
    {
        return Cow::Borrowed(text);
    }
    let written = serde_json::Value::from(text).to_string();
    Cow::Owned(written[1..written.len() - 1].to_string())
}

/// An escape of a string: where it is in the string's text as written, and as it reads.
struct Escape {
    written: TextRange,
    read: TextRange,
}

/// Where the positions of a JSON text and those of the text as it reads are in each other.
struct Places<'r, 't> {
    reading: &'r JsonTextReading<'t>,
    /// The string whose escapes were last asked for, and they: positions come left to right.
    last: Option<(usize, Vec<Escape>)>,
}

impl<'r, 't> Places<'r, 't> {
    fn new(reading: &'r JsonTextReading<'t>) -> Self {
        Self {
            reading,
            last: None,
        }
    }

    fn escapes_of(&mut self, index: usize) -> &[Escape] {
        if self.last.as_ref().is_none_or(|(last, _)| *last != index) {
            let escapes = self
                .reading
                .values
                .get(index)
                .filter(|value| value.has_escape)
                .map(|value| {
                    let (start, end) = value.text_range();
                    // How many bytes the text written is longer than the text read.
                    let mut longer = 0usize;
                    escapes_of(&self.reading.json[start..end])
                        .map(|(start, end, character)| {
                            let read = (start - longer, start - longer + character.len_utf8());
                            longer = end - read.1;
                            Escape {
                                written: (start, end),
                                read,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.last = Some((index, escapes));
        }
        self.last.as_ref().map_or(&[], |(_, escapes)| escapes)
    }

    /// Where a position of the text as it reads is in the JSON text (`toWritten`).
    fn as_written(&mut self, position: usize) -> usize {
        let values = &self.reading.values;
        let after = values.partition_point(|value| value.read_start <= position);
        // Before the first value both texts are the same.
        let Some((index, value)) = after
            .checked_sub(1)
            .and_then(|index| Some((index, values.get(index)?)))
        else {
            return position;
        };
        // What follows a value is written as it reads, its closing quote too.
        if position + 1 >= value.read_end {
            return value.end + position - value.read_end;
        }
        let text_start = value.start + 1;
        let Some(offset) = position.checked_sub(value.read_start + 1) else {
            return value.start;
        };
        let escapes = self.escapes_of(index);
        let passed = escapes.partition_point(|escape| escape.read.1 <= offset);
        let past = passed.checked_sub(1).and_then(|last| escapes.get(last));
        text_start + past.map_or(offset, |escape| escape.written.1 + (offset - escape.read.1))
    }

    /// A position of the JSON text, moved on to the end of the escape it falls inside
    /// (`toCharacterStart`).
    fn at_a_character(&mut self, position: usize) -> usize {
        let values = &self.reading.values;
        let after = values.partition_point(|value| value.start < position);
        let Some((index, value)) = after
            .checked_sub(1)
            .and_then(|index| Some((index, values.get(index)?)))
        else {
            return position;
        };
        let text_start = value.start + 1;
        if !value.has_escape || position <= text_start || position >= value.end {
            return position;
        }
        let escapes = self.escapes_of(index);
        let passed = escapes.partition_point(|escape| text_start + escape.written.1 <= position);
        match escapes.get(passed) {
            Some(escape) if text_start + escape.written.0 < position => {
                text_start + escape.written.1
            }
            _ => position,
        }
    }

    /// Where a position of the JSON text, at a character of the value `index`, is in the value's
    /// text as it reads (`toOffsetInText`).
    fn in_text(&mut self, index: usize, position: usize) -> usize {
        let text_start = self
            .reading
            .values
            .get(index)
            .map_or(0, |value| value.text_range().0);
        let offset = position - text_start;
        let escapes = self.escapes_of(index);
        let passed = escapes.partition_point(|escape| escape.written.1 <= offset);
        let past = passed.checked_sub(1).and_then(|last| escapes.get(last));
        past.map_or(offset, |escape| escape.read.1 + (offset - escape.written.1))
    }
}
