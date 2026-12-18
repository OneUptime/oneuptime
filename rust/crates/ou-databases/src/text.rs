//! The texts of a resource's attributes, as JavaScript reads them.

use std::collections::BTreeMap;

/// A resource's attributes: each value as `String(value)` writes it.
pub type Attributes = BTreeMap<String, String>;

/// JavaScript's white space (`String.prototype.trim`).
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// `String.prototype.trim`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `text.trim().toLowerCase()`.
pub fn canonical(text: &str) -> String {
    trim(text).to_lowercase()
}

/// `trimTrailingCharacter`.
pub fn trim_trailing(text: &str, character: char) -> &str {
    text.trim_end_matches(character)
}

/// The first `max` UTF-16 units of `text`, never half a character
/// (`String.prototype.substring`).
pub fn first_units(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// The text an attribute holds, trimmed; under its own name or under `resource.`.
pub fn read<'a>(attributes: &'a Attributes, key: &str) -> Option<&'a str> {
    let said = |value: Option<&'a String>| {
        value
            .map(|value| trim(value))
            .filter(|value| !value.is_empty())
    };
    said(attributes.get(key)).or_else(|| said(attributes.get(&format!("resource.{key}"))))
}
