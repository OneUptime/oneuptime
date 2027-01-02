//! The values of secrets, hidden in a text however it writes them.
//!
//! A monitor's secrets are filled into its requests and its scripts, and what comes back can say
//! one of them again: an API repeats the request, a page shows its own address, a browser quotes
//! the address it could not open, a script prints what it holds. Whoever writes a value into such
//! a text escapes some of its characters and leaves the others, so the text is read rather than
//! compared with a list of what the value may look like. A value is found
//!
//! - in any case;
//! - with each character as it is or as an escape of an address, of JSON and JavaScript, or of
//!   HTML, up to two levels deep ([`crate::escapes`]);
//! - without the tabs and line breaks an address drops, and with the `/` a browser writes for a
//!   `\` in a path;
//! - as what its own escapes stand for: a server says `p@ss` of a value `p%40ss`;
//! - in base64, wherever it starts in what was encoded.
//!
//! Where two values overlap, or one overlaps itself, all they cover is hidden, and all of an
//! escape or nothing of it. A text is read in time in line with its length, whoever wrote it.

use crate::escapes::{characters, escapes, read, readings, widen, written};
use crate::REDACTED;
use data_encoding::{BASE64, BASE64URL};
use memchr::memmem::Finder;
use serde_json::value::RawValue;
use std::fmt;
use std::iter;
use std::ops::Range;
use std::sync::Arc;

/// The fewest characters a value has to be hidden, without the spaces around it. Shorter ones
/// stand in any text all the time: hidden, they would cut it to pieces, and show by where they
/// stood what they are. And whoever wants to know one needs a few thousand guesses.
const SHORTEST_VALUE: usize = 4;

/// The fewest letters of base64 a value is looked for by. Fewer stand in a long text by chance.
const SHORTEST_BASE64: usize = 7;

/// How many levels of escapes a text is read through. JSON inside a JSON string has two.
const ESCAPE_LEVELS: usize = 2;

/// What stands for a value in JSON where it was no part of a string.
const REDACTED_JSON: &str = "\"[REDACTED]\"";

/// The values that are hidden, ready to look for. A copy shares what the values are looked for by.
#[derive(Clone, Default)]
pub struct HiddenSecretValues {
    /// The forms of each value.
    values: Vec<Arc<[Form]>>,
}

/// The values are never printed.
impl fmt::Debug for HiddenSecretValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HiddenSecretValues")
            .field("values", &self.values.len())
            .finish()
    }
}

/// All the values of several.
impl<'a> FromIterator<&'a Self> for HiddenSecretValues {
    fn from_iter<T: IntoIterator<Item = &'a Self>>(several: T) -> Self {
        let values = several.into_iter().flat_map(|one| &one.values);
        Self {
            values: values.cloned().collect(),
        }
    }
}

impl HiddenSecretValues {
    /// `values` in every form they are looked for in. One shorter than four characters is left
    /// out: it is not hidden.
    pub fn compile<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let values = values.into_iter().map(str::trim);
        let values = values.filter(|value| is_long_enough(value));
        Self {
            values: values.map(forms_of).collect(),
        }
    }

    /// Whether there is nothing to hide.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// `text` with `[REDACTED]` for each value that stands in it. None when none does.
    ///
    /// A text that is a JSON object or list stays one: a value that is no part of one of its
    /// strings, such as a number, becomes the string `"[REDACTED]"`. One that runs from inside a
    /// string to outside it is hidden all the same, though the text is then no JSON.
    pub fn redact_text(&self, text: &str) -> Option<String> {
        let places = self.places(text);
        if places.is_empty() {
            return None;
        }
        let marks = if is_json(text) {
            json_marks(text, places)
        } else {
            places.into_iter().map(|place| (place, REDACTED)).collect()
        };
        let mut redacted = String::with_capacity(text.len());
        let mut at = 0;
        for (place, mark) in marks {
            redacted.push_str(text.get(at..place.start).unwrap_or_default());
            redacted.push_str(mark);
            at = place.end;
        }
        redacted.push_str(text.get(at..).unwrap_or_default());
        Some(redacted)
    }

    /// Where values stand in `text`, in order and apart.
    fn places(&self, text: &str) -> Vec<Range<usize>> {
        if self.is_empty() {
            return Vec::new();
        }
        written(
            characters(text),
            &self.places_through(&fold(text), ESCAPE_LEVELS),
        )
    }

    /// Where values stand in `text`, which is folded: as it is written, and as it is read through
    /// up to `levels` of escapes.
    fn places_through(&self, text: &str, levels: usize) -> Vec<Range<usize>> {
        let mut places = Vec::new();
        for form in self.values.iter().flat_map(|forms| forms.iter()) {
            form.find_in(text, &mut places);
        }
        if levels > 0 {
            for (kinds, read) in readings(text) {
                let found = self.places_through(&read, levels - 1);
                places.extend(written(escapes(text, kinds), &found));
            }
            join(&mut places);
            widen(text, &mut places);
        }
        join(&mut places);
        places
    }
}

/// One form of a value, folded.
struct Form {
    text: Finder<'static>,
    /// What follows it in a text that repeats it on: `cab` after `abcab`. Empty for a form that
    /// does not repeat itself.
    repeat: String,
    /// What may follow it at the end of a base64 text, the longest first.
    endings: Vec<String>,
}

impl Form {
    fn of(text: &str) -> Self {
        Self {
            text: Finder::new(text).into_owned(),
            repeat: repeat_of(text).to_string(),
            endings: Vec::new(),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        self.text.needle() == other.text.needle() && self.endings == other.endings
    }

    /// Adds to `places` where the form stands in `text`.
    ///
    /// One that repeats itself overlaps itself in a text that repeats it on. Found once, it is
    /// followed over all the repeats and looked for again past them, so that no part of a text
    /// is read more than a few times.
    fn find_in(&self, text: &str, places: &mut Vec<Range<usize>>) {
        let (text, length) = (text.as_bytes(), self.text.needle().len());
        let follows = |at: usize, what: &str| {
            let rest = text.get(at..);
            !what.is_empty() && rest.is_some_and(|rest| rest.starts_with(what.as_bytes()))
        };
        let mut from = 0;
        while let Some(found) = text.get(from..).and_then(|rest| self.text.find(rest)) {
            let start = from + found;
            let mut end = start + length;
            while follows(end, &self.repeat) {
                end += self.repeat.len();
            }
            from = end - length + 1;
            let ending = self.endings.iter().find(|ending| follows(end, ending));
            places.push(start..end + ending.map_or(0, String::len));
        }
    }
}

/// The forms a value is looked for in.
fn forms_of(value: &str) -> Arc<[Form]> {
    let mut forms: Vec<Form> = Vec::new();
    for form in text_forms(value).into_iter().chain(base64_forms(value)) {
        if !forms.iter().any(|known| known.is_same(&form)) {
            forms.push(form);
        }
    }
    forms.into()
}

fn is_long_enough(text: &str) -> bool {
    text.chars().nth(SHORTEST_VALUE - 1).is_some()
}

fn fold(text: &str) -> String {
    read(text, characters(text))
}

/// `text`, and what it is read as through up to `levels` of escapes.
fn read_through(text: String, levels: usize) -> Vec<String> {
    let next = match levels {
        0 => Vec::new(),
        _ => readings(&text),
    };
    let read = next.into_iter();
    let read = read.flat_map(|(_, read)| read_through(read, levels - 1));
    iter::once(text).chain(read).collect()
}

/// `value` as a text has it: as it was typed in, and as an address has it, without its tabs and
/// line breaks and with a `/` for each `\` in the path, which ends at the first `?` or `#`.
///
/// Each is looked for with its own escapes read too. An address keeps the `%19` of a value
/// `Zq %19` and escapes the space, and the reading of `Zq%20%19` reads both.
fn text_forms(value: &str) -> Vec<Form> {
    let in_address = value.replace(['\t', '\n', '\r'], "");
    let path = in_address.find(['?', '#']).unwrap_or(in_address.len());
    let (path, rest) = in_address.split_at(path);
    let in_path = path.replace('\\', "/") + rest;
    let all_path = in_address.replace('\\', "/");
    [value, &in_address, &in_path, &all_path]
        .into_iter()
        .flat_map(|written| read_through(fold(written.trim()), ESCAPE_LEVELS))
        .filter(|form| is_long_enough(form))
        .map(|form| Form::of(&form))
        .collect()
}

/// `value` in base64, in both alphabets and wherever it starts in what was encoded: a password
/// follows `user:` in a header. A form is the letters that only the bytes of the value make, as
/// the first and the last can hold a part of what stands beside it.
fn base64_forms(value: &str) -> Vec<Form> {
    let mut forms = Vec::new();
    for before in 0..3 {
        let mut bytes = vec![0; before];
        bytes.extend_from_slice(value.as_bytes());
        let own = (8 * before).div_ceil(6)..8 * bytes.len() / 6;
        if own.len() < SHORTEST_BASE64 {
            continue;
        }
        for alphabet in [BASE64, BASE64URL] {
            let encoded = fold(&alphabet.encode(&bytes));
            let ending = encoded.get(own.end..).unwrap_or_default();
            let mut endings = vec![ending, ending.trim_end_matches('=')];
            endings.dedup();
            forms.push(Form {
                endings: endings.into_iter().map(str::to_string).collect(),
                ..Form::of(encoded.get(own.clone()).unwrap_or_default())
            });
        }
    }
    forms
}

/// What follows `text` where it is repeated on: `cab` after `abcab`. Empty when it does not
/// repeat itself. Found in one pass (Knuth, Morris and Pratt).
fn repeat_of(text: &str) -> &str {
    let bytes = text.as_bytes();
    // Up to each byte, how much of the start of the text stands at the end of it again.
    let mut again = vec![0];
    let mut length = 0;
    for byte in bytes.iter().skip(1) {
        while length > 0 && bytes.get(length) != Some(byte) {
            length = again.get(length - 1).copied().unwrap_or(0);
        }
        length += usize::from(bytes.get(length) == Some(byte));
        again.push(length);
    }
    match length {
        0 => "",
        _ => text.get(length..).unwrap_or_default(),
    }
}

/// Puts `places` in order and makes one of those that overlap or touch.
fn join(places: &mut Vec<Range<usize>>) {
    places.sort_unstable_by_key(|place| place.start);
    places.dedup_by(|place, before| {
        let joins = place.start <= before.end;
        if joins {
            before.end = before.end.max(place.end);
        }
        joins
    });
}

/// Whether `text` is a JSON object or list.
fn is_json(text: &str) -> bool {
    text.trim_start().starts_with(['{', '['])
        && serde_json::borrowed_from_str::<&RawValue>(text).is_ok()
}

/// `places` of a JSON text, each with what is written for it. One inside a string is written as in
/// any text. Any other takes all of each string, number, true, false or null it touches.
fn json_marks(json: &str, places: Vec<Range<usize>>) -> Vec<(Range<usize>, &'static str)> {
    let mut marks: Vec<(Range<usize>, &str)> = Vec::with_capacity(places.len());
    let mut values = json_values(json).peekable();
    for mut place in places {
        while values.next_if(|value| value.end <= place.start).is_some() {}
        let is_inside = values.peek().is_some_and(|value| {
            let is_string = json.as_bytes().get(value.start) == Some(&b'"');
            is_string && value.start < place.start && place.end < value.end
        });
        if is_inside {
            marks.push((place, REDACTED));
            continue;
        }
        while let Some(value) = values.next_if(|value| value.start < place.end) {
            place = place.start.min(value.start)..place.end.max(value.end);
        }
        while let Some((before, _)) = marks.pop_if(|(before, _)| before.end >= place.start) {
            place = place.start.min(before.start)..place.end.max(before.end);
        }
        marks.push((place, REDACTED_JSON));
    }
    marks
}

/// Where the names, strings, numbers, trues, falses and nulls of a JSON text stand, in order.
fn json_values(json: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let bytes = json.as_bytes();
    let is_plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"+-.".contains(byte);
    let mut at = 0;
    iter::from_fn(move || {
        let is_value = |byte: &u8| *byte == b'"' || is_plain(byte);
        let start = at + bytes.get(at..)?.iter().position(is_value)?;
        at = start + 1;
        if bytes.get(start) == Some(&b'"') {
            while let Some(byte) = bytes.get(at).filter(|byte| **byte != b'"') {
                at += if *byte == b'\\' { 2 } else { 1 };
            }
            at += 1;
        } else {
            at += bytes
                .get(at..)?
                .iter()
                .take_while(|byte| is_plain(byte))
                .count();
        }
        Some(start..at)
    })
}
