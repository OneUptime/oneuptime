//! A record's labels as metric attributes (Node's `MetricResourceAttributeUtil`,
//! `Common/Utils/Metrics/MetricResourceAttributeUtil.ts`, its label half): the
//! labels a project describes its records with become `oneuptime.label.*`
//! attributes of the record's metric rows, so a series groups and filters by
//! the labels its record's list shows.
//!
//! Labels are a flat list of names, and projects encode structure in the name:
//!
//! - `product` becomes `oneuptime.label.product = "true"` (the label is there);
//! - `product:X` becomes `oneuptime.label.product = "X"` (the label carries a value).
//!
//! Values are always text, the same labels always make the same attributes
//! (values merged sorted), and a key that cannot be formed is dropped, never
//! guessed.

use std::collections::BTreeMap;

/// The namespace of the attributes made of a record's labels.
pub const LABEL_METRIC_ATTRIBUTE_NAMESPACE: &str = "oneuptime.label";

/// What a label that carries no `key:value` records: its presence is the fact.
pub const LABEL_PRESENT_ATTRIBUTE_VALUE: &str = "true";

/// The longest attribute value, in UTF-16 code units as JavaScript counts them.
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 512;

/// One label name, split into its attribute key and its value, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLabelName {
    /// The key segment, normalized (`product`); never empty.
    pub key: String,
    /// What follows the first `:`, trimmed; `None` for a bare label, never empty.
    pub value: Option<String>,
}

/// Whether JavaScript's `trim()` removes `ch`: its white space and line
/// terminators, which are Unicode's White_Space less NEXT LINE, plus the byte
/// order mark.
fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{FEFF}' || (ch.is_whitespace() && ch != '\u{85}')
}

/// `text` as JavaScript's `trim()` leaves it.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// Whether `ch` is ASCII but not a letter or a digit: a control character,
/// a space, punctuation or a symbol (`[\u0000-/:-@[-`{-\u007F]`).
fn is_ascii_separator(ch: char) -> bool {
    ch.is_ascii() && !ch.is_ascii_alphanumeric()
}

/// `value` cut to [`MAX_ATTRIBUTE_VALUE_LENGTH`] UTF-16 code units, as
/// JavaScript's `substring(0, 512)` cuts it (never in the middle of a character).
fn truncate(value: &str) -> String {
    let mut length = 0usize;
    for (at, ch) in value.char_indices() {
        length += ch.len_utf16();
        if length > MAX_ATTRIBUTE_VALUE_LENGTH {
            return value[..at].to_string();
        }
    }
    value.to_string()
}

/// JavaScript's default sort order: by UTF-16 code units.
fn js_sort(values: &mut [String]) {
    values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// Free text (a label key) as one attribute key segment
/// (`getAttributeKeySegment`): trimmed, lower-cased, every run of ASCII
/// characters that are not letters or digits made one `_`, and the `_` at
/// either end dropped. Non-ASCII letters stay. `None` when nothing is left.
pub fn attribute_key_segment(name: &str) -> Option<String> {
    let lowered = js_trim(name).to_lowercase();
    let mut segment = String::with_capacity(lowered.len());
    let mut in_separator_run = false;
    for ch in lowered.chars() {
        if is_ascii_separator(ch) {
            if !in_separator_run {
                segment.push('_');
                in_separator_run = true;
            }
        } else {
            segment.push(ch);
            in_separator_run = false;
        }
    }
    let segment = segment.trim_matches('_');
    if segment.is_empty() {
        return None;
    }
    Some(segment.to_string())
}

/// One label name, split at its first `:` into the attribute key and its
/// value (`parseLabelName`): `env:us-east:1a` is `env` = `us-east:1a`, and
/// `product:` is a bare label. `None` for a name that makes no key.
pub fn parse_label_name(label_name: &str) -> Option<ParsedLabelName> {
    let trimmed = js_trim(label_name);
    if trimmed.is_empty() {
        return None;
    }
    let (raw_key, raw_value) = match trimmed.find(':') {
        Some(at) => (&trimmed[..at], js_trim(&trimmed[at + 1..])),
        None => (trimmed, ""),
    };
    let key = attribute_key_segment(raw_key)?;
    Some(ParsedLabelName {
        key,
        value: (!raw_value.is_empty()).then(|| truncate(raw_value)),
    })
}

/// The `oneuptime.label.*` attributes of a record with the labels named
/// `label_names` (`getLabelAttributes`). Labels whose keys normalize alike
/// (`product:web`, `Product: api`) merge into a sorted, comma-separated list,
/// and an explicit value beats the bare presence marker.
pub fn label_attributes<S: AsRef<str>>(label_names: &[S]) -> BTreeMap<String, String> {
    let mut collected: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in label_names {
        let Some(parsed) = parse_label_name(name.as_ref()) else {
            continue;
        };
        let values = collected.entry(parsed.key).or_default();
        if let Some(value) = parsed.value {
            if !values.contains(&value) {
                values.push(value);
            }
        }
    }
    collected
        .into_iter()
        .map(|(key, mut values)| {
            let value = if values.is_empty() {
                LABEL_PRESENT_ATTRIBUTE_VALUE.to_string()
            } else {
                js_sort(&mut values);
                truncate(&values.join(", "))
            };
            (format!("{LABEL_METRIC_ATTRIBUTE_NAMESPACE}.{key}"), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_segment_is_lowercased_with_ascii_punctuation_collapsed() {
        assert_eq!(
            attribute_key_segment("  Product Area ").as_deref(),
            Some("product_area")
        );
        assert_eq!(
            attribute_key_segment("--team--name!!").as_deref(),
            Some("team_name")
        );
        assert_eq!(
            attribute_key_segment("Produção").as_deref(),
            Some("produção")
        );
        assert_eq!(attribute_key_segment(":::"), None);
        assert_eq!(attribute_key_segment("   "), None);
    }

    #[test]
    fn a_label_splits_at_its_first_colon() {
        assert_eq!(
            parse_label_name("env:us-east:1a"),
            Some(ParsedLabelName {
                key: "env".to_string(),
                value: Some("us-east:1a".to_string()),
            })
        );
        assert_eq!(
            parse_label_name("product:"),
            Some(ParsedLabelName {
                key: "product".to_string(),
                value: None,
            })
        );
        assert_eq!(parse_label_name(" "), None);
        assert_eq!(parse_label_name(":::value"), None);
    }

    #[test]
    fn labels_on_one_key_merge_sorted_and_a_value_beats_presence() {
        let attributes = label_attributes(&["product", "Product: web", "product:api", "Critical"]);
        assert_eq!(
            attributes
                .get("oneuptime.label.product")
                .map(String::as_str),
            Some("api, web")
        );
        assert_eq!(
            attributes
                .get("oneuptime.label.critical")
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(attributes.len(), 2);
        let none: [&str; 0] = [];
        assert!(label_attributes(&none).is_empty());
    }

    #[test]
    fn a_long_value_is_cut_by_utf16_length() {
        let long = format!("k:{}", "é".repeat(600));
        let attributes = label_attributes(&[long.as_str()]);
        let value = attributes.get("oneuptime.label.k").map(String::as_str);
        assert_eq!(value.map(|v| v.encode_utf16().count()), Some(512));
    }
}
