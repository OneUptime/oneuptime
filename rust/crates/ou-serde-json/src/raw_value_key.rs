//! The key that serde_json keeps for itself: finding it, and giving it the name of any other.

use crate::Value;
use memchr::memmem::Finder;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

/// The key under which serde_json reads a text as a document of its own.
pub const RAW_VALUE_KEY: &str = "$serde_json::private::RawValue";

/// The most bytes it is written with in JSON: each of its characters as `\u0024` is.
pub const LONGEST_RAW_VALUE_KEY: usize = 6 * RAW_VALUE_KEY.len();

/// Its opening quote and its `$`, in the two ways to write that.
static BEGINNINGS: LazyLock<[Finder<'static>; 2]> =
    LazyLock::new(|| [r#""$"#, r#""\u0024"#].map(Finder::new));

/// The name of a field whose `key` another program chose: without its `$` for [`RAW_VALUE_KEY`],
/// and `key` itself for every other.
pub fn ordinary_key(key: String) -> String {
    if key == RAW_VALUE_KEY {
        key.replacen('$', "", 1)
    } else {
        key
    }
}

/// `json` with each [`RAW_VALUE_KEY`] in it as an [`ordinary_key`].
pub fn with_ordinary_keys(json: &[u8]) -> Cow<'_, [u8]> {
    match parts_to_read(json) {
        None => Cow::Borrowed(json),
        Some(parts) => {
            let parts: Vec<&[u8]> = parts.into_iter().map(|part| &json[part]).collect();
            Cow::Owned(parts.concat())
        }
    }
}

/// Gives each [`RAW_VALUE_KEY`] in `value` the name [`ordinary_key`] has for it.
pub(crate) fn give_ordinary_keys(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(give_ordinary_keys),
        Value::Object(fields) => {
            if let Some(under_it) = fields.remove(RAW_VALUE_KEY) {
                fields.insert(ordinary_key(RAW_VALUE_KEY.to_string()), under_it);
            }
            fields.values_mut().for_each(give_ordinary_keys);
        }
        _ => {}
    }
}

/// Whether `written`, all that stands between the quotes of a string in JSON, is
/// [`RAW_VALUE_KEY`].
pub fn spells_raw_value_key(written: &[u8]) -> bool {
    after_raw_value_key(written).is_some_and(<[u8]>::is_empty)
}

/// The parts of `json` that are read: all but the `$` of each [`RAW_VALUE_KEY`]. `None` where
/// no object has that key.
pub(crate) fn parts_to_read(json: &[u8]) -> Option<Vec<Range<usize>>> {
    let mut dollars: Vec<Range<usize>> = Vec::new();
    for beginning in &*BEGINNINGS {
        let quotes = beginning.find_iter(json);
        let quotes = quotes.filter(|quote| begins_raw_value_key(json, *quote));
        dollars.extend(quotes.map(|quote| quote + 1..quote + beginning.needle().len()));
    }
    if dollars.is_empty() {
        return None;
    }
    dollars.sort_unstable_by_key(|dollar| dollar.start);
    let starts = std::iter::once(0).chain(dollars.iter().map(|dollar| dollar.end));
    let ends = dollars
        .iter()
        .map(|dollar| dollar.start)
        .chain([json.len()]);
    Some(starts.zip(ends).map(|(start, end)| start..end).collect())
}

/// Whether the quote at `quote` begins a string that is [`RAW_VALUE_KEY`] and a key.
fn begins_raw_value_key(json: &[u8], quote: usize) -> bool {
    let (before, written) = (&json[..quote], &json[quote + 1..]);
    let backslashes = before.iter().rev().take_while(|byte| **byte == b'\\');
    let is_in_a_string = backslashes.count() % 2 == 1;
    let after = after_raw_value_key(written).and_then(|rest| rest.strip_prefix(b"\""));
    !is_in_a_string && after.is_some_and(|rest| rest.trim_ascii_start().starts_with(b":"))
}

/// What follows [`RAW_VALUE_KEY`] in `written`, `None` when that does not begin with it. Each of
/// its characters is written as itself or as `\u0024` is.
fn after_raw_value_key(mut written: &[u8]) -> Option<&[u8]> {
    for character in RAW_VALUE_KEY.bytes() {
        written = match written.strip_prefix(br"\u") {
            Some(escape) => {
                let (digits, rest) = escape.split_at_checked(4)?;
                let code = u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
                (code == u32::from(character)).then_some(rest)?
            }
            None => written.strip_prefix(&[character])?,
        };
    }
    Some(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{from_slice, from_str, from_value, json};
    use std::collections::BTreeMap;
    use std::error::Error;

    /// The key with the characters that `is_escaped` names written as any character may be.
    fn spelled(is_escaped: impl Fn(usize) -> bool) -> String {
        let character = |(at, character): (usize, char)| match is_escaped(at) {
            true if at % 2 == 0 => format!("\\u{:04x}", u32::from(character)),
            true => format!("\\u{:04X}", u32::from(character)),
            false => character.to_string(),
        };
        RAW_VALUE_KEY.chars().enumerate().map(character).collect()
    }

    /// The ways to spell the key: with one character escaped, with none, all, and all but one.
    fn spellings() -> Vec<String> {
        let places = 0..RAW_VALUE_KEY.len();
        let mut spellings: Vec<String> = places.map(|one| spelled(move |at| at == one)).collect();
        spellings.extend([spelled(|_| false), spelled(|_| true), spelled(|at| at > 0)]);
        spellings
    }

    /// How many lists and objects of `value` stand inside one another.
    fn levels(value: &Value) -> usize {
        match value {
            Value::Array(items) => 1 + items.iter().map(levels).max().unwrap_or(0),
            Value::Object(fields) => 1 + fields.values().map(levels).max().unwrap_or(0),
            _ => 0,
        }
    }

    #[test]
    fn the_key_is_an_ordinary_one_however_it_is_written() -> Result<(), Box<dyn Error>> {
        let name = ordinary_key(RAW_VALUE_KEY.to_string());
        assert_eq!(name, "serde_json::private::RawValue");
        assert_eq!(ordinary_key("$ref".to_string()), "$ref");
        for spelling in spellings() {
            assert!(spelling.len() <= LONGEST_RAW_VALUE_KEY);
            assert!(spells_raw_value_key(spelling.as_bytes()), "{spelling}");
            let begins = format!(r#"{{"{spelling}":"[1,2]"}}"#);
            assert_eq!(
                serde_json_itself::from_str::<Value>(&begins)?,
                json!([1, 2]),
                "serde_json does not keep this key for itself any more"
            );
            for (json, expected) in [
                (begins, json!({ &name: "[1,2]" })),
                (
                    format!(r#"[{{"\\":1,"{spelling}" : {{"{spelling}":"[" , "a":2}} }}]"#),
                    json!([{ "\\": 1, &name: { &name: "[", "a": 2 } }]),
                ),
            ] {
                assert_eq!(from_str::<Value>(&json)?, expected, "{json}");
                assert_eq!(from_slice::<Value>(json.as_bytes())?, expected, "{json}");
                let fields: Result<BTreeMap<String, Value>, _> = from_str(&json);
                assert_eq!(fields.is_ok(), expected.is_object());
            }
        }
        Ok(())
    }

    #[test]
    fn nothing_but_the_key_is_changed() -> Result<(), Box<dyn Error>> {
        for spelling in spellings() {
            let last = spelling.strip_suffix('e').map_or(r"\u0065", |_| "e");
            for other in [
                spelling.strip_suffix(last).ok_or("no last character")?,
                &format!("{spelling}s"),
                &format!("x{spelling}"),
                &format!(r#"\"{spelling}"#),
            ] {
                assert!(!spells_raw_value_key(other.as_bytes()), "{other}");
                let json = format!(r#"{{"{other}":"{spelling}","b":["{spelling}" , 1]}}"#);
                assert_eq!(with_ordinary_keys(json.as_bytes()), json.as_bytes());
                assert_eq!(
                    from_str::<Value>(&json)?,
                    serde_json_itself::from_str::<Value>(&json)?
                );
            }
        }
        let no_json = format!(r#"{{"{RAW_VALUE_KEY}":1"#);
        assert!(from_str::<Value>(&no_json).is_err());
        assert!(from_slice::<Value>(no_json.as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn a_value_made_by_hand_is_read_as_it_is() -> Result<(), Box<dyn Error>> {
        let made = json!({ "z": [{ RAW_VALUE_KEY: { RAW_VALUE_KEY: "[1]" } }] });
        let name = ordinary_key(RAW_VALUE_KEY.to_string());
        let expected = json!({ "z": [{ &name: { &name: "[1]" } }] });
        assert_eq!(from_value::<Value>(made.clone())?, expected);
        let fields: BTreeMap<String, Value> = from_value(made)?;
        assert_eq!(fields.get("z"), expected.get("z"));
        Ok(())
    }

    /// serde_json reads no more than 127 levels, and counts them anew in the text under its key.
    #[test]
    fn a_text_nests_no_deeper_through_the_key() -> Result<(), Box<dyn Error>> {
        let nested = |inside: &str| format!("{}{inside}{}", "[".repeat(100), "]".repeat(100));
        let json = nested(&json!({ RAW_VALUE_KEY: nested("") }).to_string());
        assert_eq!(levels(&serde_json_itself::from_str(&json)?), 200);
        assert_eq!(levels(&from_str(&json)?), 101);
        Ok(())
    }
}
