//! Names in the order people read them in (`Common/Utils/NaturalOrder.ts`): those that start with
//! a number first, by that number, and then the others by their letters, whatever their case and
//! accents. The Dashboard sorts by the same keys, and the database by the one it keeps of a label
//! (`Label.nameSortKey`).

use crate::key_from_name::transliterate_to_ascii;
use crate::unique_constraints::normalize_name;
use ou_config::js;

/// The longest key: what the column of a label's holds.
const MAX_LENGTH: usize = 500;

/// The digits of a number that are read, more than any name has.
const MAX_DIGITS: usize = 99;

/// Between the folded name and the name as it is written, which decides between two that read the
/// same. Lower than anything in a folded name.
const SEPARATOR: char = '\u{1}';

/// The key that `name` is sorted by, byte by byte (`getNaturalSortKey`): `Tier 2` before
/// `Tier 10`, and `Église` among the names with an E.
pub fn natural_sort_key(name: &str) -> String {
    let written = normalize_name(name);
    let folded = transliterate_to_ascii(&written.to_lowercase()).to_lowercase();
    let folded = normalize_name(&folded).replace(char::is_control, "");
    let mut rest = js::trim(&folded);
    let is_numbered = rest.starts_with(|first: char| first.is_ascii_digit());
    let mut key = String::from(if is_numbered { "0" } else { "1" });
    while !rest.is_empty() {
        let words = rest.find(|ch: char| ch.is_ascii_digit());
        let (words, after) = rest.split_at(words.unwrap_or(rest.len()));
        let digits = after.find(|ch: char| !ch.is_ascii_digit());
        let (digits, after) = after.split_at(digits.unwrap_or(after.len()));
        key.push_str(words);
        if !digits.is_empty() {
            // The number of its digits before the number, so that 10 comes after 9.
            let number = digits.trim_start_matches('0');
            let number = if number.is_empty() { "0" } else { number };
            let number = &number[..number.len().min(MAX_DIGITS)];
            key.push_str(&format!("{:02}{number}", number.len()));
        }
        rest = after;
    }
    key.push(SEPARATOR);
    key.push_str(&written);
    js::utf16_prefix(&key, MAX_LENGTH).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Fixture {
        names: Vec<Named>,
    }

    #[derive(Deserialize)]
    struct Named {
        name: String,
        key: String,
    }

    #[test]
    fn names_are_sorted_as_the_dashboard_sorts_them() -> Result<(), serde_json::Error> {
        let fixture = include_str!("../tests/fixtures/names_in_order.json");
        let Fixture { names } = serde_json::from_str(fixture)?;
        assert!(names.is_sorted_by(|one, next| one.key < next.key));
        for Named { name, key } in names {
            assert_eq!(natural_sort_key(&name), key, "{name:?}");
        }
        Ok(())
    }
}
