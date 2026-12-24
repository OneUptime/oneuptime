//! A JSON value cut to a size, in bytes of its text (Node's `JsonBudget`).
//!
//! An object keeps its smallest fields whole, so that the dates, ids and statuses of a check
//! survive beside a field that does not fit, and the others share what is left. A list keeps its
//! first items, a text its beginning.

use crate::evidence_redaction::is_typed_value;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io;
use std::mem;

/// Below this many bytes, what does not fit is left out rather than cut to a few bytes of itself.
const SMALLEST_PART: usize = 64;

/// What becomes of a text that does not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Texts {
    Cut,
    /// It is kept whole, past the budget if it must be: half of a secret that is still to be
    /// hidden may no longer look like one.
    Whole,
}

/// Counts what is written to it, and stops the writer once that is more than the limit.
struct Size {
    bytes: usize,
    limit: usize,
}

impl io::Write for Size {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.bytes += text.len();
        if self.bytes > self.limit {
            return Err(io::Error::other("more than the limit"));
        }
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How many bytes the JSON of a value has, when those are at most `limit`. However big the value
/// is, no more of it is read than that.
pub(super) fn size_within(value: &(impl Serialize + ?Sized), limit: usize) -> Option<usize> {
    let mut size = Size { bytes: 0, limit };
    serde_json::to_writer(&mut size, value).ok()?;
    Some(size.bytes)
}

/// What of a value fits into `budget` bytes, if anything does. `is_cut` is set when that is not
/// all of it.
pub(super) fn fit(value: Value, budget: usize, texts: Texts, is_cut: &mut bool) -> Option<Value> {
    if size_within(&value, budget).is_some() {
        return Some(value);
    }
    if texts == Texts::Whole && value.is_string() {
        return Some(value);
    }
    *is_cut = true;
    match value {
        Value::String(text) => beginning_of(&text, budget).map(Value::String),
        Value::Array(items) => first_of(items, budget, texts).map(Value::Array),
        Value::Object(fields) if !is_typed_value(&fields) => {
            smallest_of(fields, budget, texts).map(Value::Object)
        }
        // A number or a value of one of OneUptime's types: whole or not at all.
        _ => None,
    }
}

/// The beginning of a text, as long as its JSON may be.
fn beginning_of(text: &str, budget: usize) -> Option<String> {
    let mut room = budget.checked_sub("\"\"".len())?;
    let mut end = 0;
    for (start, character) in text.char_indices() {
        let size = match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            character if character < ' ' => "\\u0000".len(),
            character => character.len_utf8(),
        };
        let Some(left) = room.checked_sub(size) else {
            break;
        };
        room = left;
        end = start + character.len_utf8();
    }
    text.get(..end).map(str::to_string)
}

/// The first items of a list. The first that does not fit is cut to what is left, when that is
/// worth keeping.
fn first_of(items: Vec<Value>, budget: usize, texts: Texts) -> Option<Vec<Value>> {
    let mut room = budget.checked_sub("[]".len())?;
    let mut kept = Vec::new();
    for item in items {
        let comma = usize::from(!kept.is_empty());
        let left = room.saturating_sub(comma);
        if let Some(size) = size_within(&item, left) {
            room = left - size;
            kept.push(item);
            continue;
        }
        if left >= SMALLEST_PART {
            kept.extend(fit(item, left, texts, &mut false));
        }
        break;
    }
    Some(kept)
}

/// The smallest fields of an object, and of the others as much as fits: each gets a part of what
/// is left.
fn smallest_of(
    mut fields: Map<String, Value>,
    budget: usize,
    texts: Texts,
) -> Option<Map<String, Value>> {
    let mut room = budget.checked_sub("{}".len())?;
    let size_of_name = |name: &str| size_within(name, usize::MAX).unwrap_or(usize::MAX - 1) + 1;
    let mut by_size: Vec<(usize, String)> = fields
        .iter()
        .map(|(name, value)| {
            let size = size_within(value, budget).map(|size| size + size_of_name(name));
            (size.unwrap_or(usize::MAX), name.clone())
        })
        .collect();
    by_size.sort_by_key(|(size, _)| *size);

    let mut comma = 0;
    let mut too_big = Vec::new();
    for (size, name) in by_size {
        match room.checked_sub(size.saturating_add(comma)) {
            Some(left) => (room, comma) = (left, 1),
            None => too_big.push(name),
        }
    }
    let mut left_out = HashSet::new();
    let count = too_big.len();
    for (place, name) in too_big.into_iter().enumerate() {
        let taken = size_of_name(&name) + comma;
        let part = (room / (count - place)).saturating_sub(taken);
        let value = fields.get_mut(&name).map(mem::take);
        let kept = value
            .filter(|_| part >= SMALLEST_PART)
            .and_then(|value| fit(value, part, texts, &mut false));
        match (kept, fields.get_mut(&name)) {
            (Some(kept), Some(field)) => {
                let size = size_within(&kept, usize::MAX).unwrap_or(part);
                room = room.saturating_sub(taken + size);
                comma = 1;
                *field = kept;
            }
            _ => {
                left_out.insert(name);
            }
        }
    }
    fields.retain(|name, _| !left_out.contains(name));
    Some(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fitted(value: &Value, budget: usize, texts: Texts) -> (Option<Value>, bool) {
        let mut is_cut = false;
        let kept = fit(value.clone(), budget, texts, &mut is_cut);
        (kept, is_cut)
    }

    #[test]
    fn the_size_of_a_value_is_that_of_its_json_and_is_not_counted_past_the_limit() {
        for value in [
            json!(12.5),
            json!(null),
            json!("line\n\"quoted\"\\"),
            json!("Größe 東京 🙂 \u{1}"),
            json!({ "a": [1, { "key \"quoted\"": true }], "b": {} }),
        ] {
            let size = value.to_string().len();
            assert_eq!(size_within(&value, usize::MAX), Some(size), "{value}");
            assert_eq!(size_within(&value, size), Some(size), "{value}");
            assert_eq!(size_within(&value, size - 1), None, "{value}");
        }
    }

    #[test]
    fn the_small_fields_are_kept_whole_beside_one_that_does_not_fit() {
        let check = json!({
            "id": "abc",
            "list": vec!["xxxxxxxxxx"; 10_000],
            "status": 500,
            "at": "2026-11-17T10:00:00.000Z",
        });
        let (kept, is_cut) = fitted(&check, 2048, Texts::Cut);
        let kept = kept.unwrap_or_default();
        assert!(is_cut);
        assert!(kept.to_string().len() <= 2048);
        for name in ["id", "status", "at"] {
            assert_eq!(kept[name], check[name]);
        }
        assert!(kept["list"].as_array().is_some_and(|list| list.len() > 100));
    }

    #[test]
    fn a_text_is_cut_at_its_end_and_never_within_a_character() {
        for (text, budget) in [
            ("a".repeat(10_000), 500),
            ("🙂é東".repeat(2000), 333),
            ("\"\\\n\u{1}".repeat(2000), 334),
            ("🙂".to_string(), 5),
        ] {
            let (kept, is_cut) = fitted(&json!(text), budget, Texts::Cut);
            let kept = kept.as_ref().and_then(Value::as_str).unwrap_or_default();
            assert!(is_cut && text.starts_with(kept), "{kept}");
            assert!(json!(kept).to_string().len() <= budget, "{kept}");
            // One character more would not fit.
            let more: String = text.chars().take(kept.chars().count() + 1).collect();
            assert!(json!(more).to_string().len() > budget, "{kept}");
        }
        assert_eq!(fitted(&json!("text"), 1, Texts::Cut), (None, true));
    }

    #[test]
    fn a_text_whose_secrets_are_not_hidden_yet_stays_whole() {
        let text = json!(format!("secret={}", "s".repeat(5000)));
        assert_eq!(
            fitted(&text, 100, Texts::Whole),
            (Some(text.clone()), false)
        );
        // The items of a list that do not fit are left out all the same.
        let list = json!(vec!["x".repeat(100); 1000]);
        let (kept, is_cut) = fitted(&list, 5000, Texts::Whole);
        assert!(is_cut);
        assert!(kept.is_some_and(|kept| kept.as_array().is_some_and(|list| list.len() < 60)));
    }

    #[test]
    fn what_cannot_be_cut_is_left_out() {
        let id = json!({ "_type": "ObjectID", "value": "x".repeat(500) });
        let check = json!({ "id": id, "n": 1 });
        assert_eq!(
            fitted(&check, 200, Texts::Cut),
            (Some(json!({ "n": 1 })), true)
        );
        // Its part is too small to be worth keeping.
        let check = json!({ "a": "x".repeat(1000) });
        assert_eq!(fitted(&check, 32, Texts::Cut), (Some(json!({})), true));
        assert_eq!(fitted(&json!(123_456), 3, Texts::Cut), (None, true));
    }

    #[test]
    fn a_deep_and_wide_value_fits_every_budget() {
        let points = vec![json!({ "t": "2026-11-17T10:00:00Z", "v": 1 }); 20];
        let series: Vec<Value> = (0..500)
            .map(|number| json!({ "fingerprint": number, "labels": {}, "points": points }))
            .collect();
        let check = json!({ "series": series, "body": "z".repeat(100_000), "code": 200 });
        for budget in [256, 1024, 4096, 65_536] {
            let (kept, is_cut) = fitted(&check, budget, Texts::Cut);
            let size = kept.unwrap_or_default().to_string().len();
            assert!(is_cut && size <= budget, "{size} of {budget}");
            assert!(size > budget / 2, "{size} of {budget}");
        }
    }
}
