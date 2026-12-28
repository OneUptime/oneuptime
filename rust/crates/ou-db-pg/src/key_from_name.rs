//! A key made from a record's name (`Common/Utils/KeyFromName.ts`): an incident custom field's
//! Template Variable, a measurement's key, the metric a recording rule writes. The Dashboard shows
//! the key while the name is typed and makes it by the same rule.

use std::collections::{HashMap, HashSet};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// How a kind of key is written.
#[derive(Debug, Clone, Copy)]
pub struct KeyFormat {
    /// What joins the words.
    separator: char,
    /// The longest a key may be, the number that tells it from another one included.
    pub max_length: usize,
    /// What a name with nothing usable in it becomes.
    fallback: &'static str,
}

/// An incident custom field's Template Variable, by which a template places the field
/// (`CUSTOM_FIELD_VARIABLE_KEY_FORMAT`).
pub const CUSTOM_FIELD_KEY: KeyFormat = KeyFormat {
    separator: '_',
    max_length: 64,
    fallback: "field",
};

/// A measurement's key, which its metric's name ends with (`MEASUREMENT_KEY_FORMAT`).
pub const MEASUREMENT_KEY: KeyFormat = KeyFormat {
    separator: '-',
    max_length: 50,
    fallback: "measurement",
};

/// The metric a recording rule writes (`RECORDING_RULE_OUTPUT_METRIC_NAME_FORMAT`).
pub const OUTPUT_METRIC_NAME: KeyFormat = KeyFormat {
    separator: '_',
    max_length: 64,
    fallback: "recording_rule",
};

impl KeyFormat {
    /// The key of a record named `name` when no other one has it (`makeKeyFromName`).
    pub fn key_from(&self, name: &str) -> String {
        let ascii = transliterate_to_ascii(name).to_ascii_lowercase();
        let words: Vec<&str> = ascii
            .split(|ch: char| !ch.is_ascii_lowercase() && !ch.is_ascii_digit())
            .filter(|word| !word.is_empty())
            .collect();
        let key = words.join(&self.separator.to_string());
        match self.cut(&key, self.max_length) {
            "" => self.fallback.to_string(),
            key => key.to_string(),
        }
    }

    /// The key of a new record named `name`: its name's, or the first with a number behind it that
    /// none of `taken` is (`makeUniqueKeyFromName`).
    pub fn unused_key_from(&self, name: &str, taken: &HashSet<String>) -> String {
        let key = self.key_from(name);
        if !taken.contains(&key) {
            return key;
        }
        // One more than there are keys: at most that many of them can be taken.
        (2..=taken.len() + 2)
            .map(|number| self.numbered(&key, number))
            .find(|numbered| !taken.contains(numbered))
            .unwrap_or(key)
    }

    /// `key` with `number` behind it, within the length.
    fn numbered(&self, key: &str, number: usize) -> String {
        let ending = format!("{}{number}", self.separator);
        let start = self.cut(key, self.max_length.saturating_sub(ending.len()));
        format!("{start}{ending}")
    }

    /// `key`, which is all ASCII, cut to `length` with no separator left at its end
    /// (`trimKeyToLength`).
    fn cut<'key>(&self, key: &'key str, length: usize) -> &'key str {
        key[..key.len().min(length)].trim_end_matches(self.separator)
    }
}

/// The second Template Variable of each of a project's incident custom fields that has one, by the
/// one it was saved with (`getSecondCustomFieldVariableKeys`). `fields` are all the fields of the
/// project, each with its name and its saved key.
///
/// For a time a key was made with a gap for every letter with an accent: "Größe" was saved as
/// `gr_e`. Templates may use that key, so the field keeps it. While it has its name it answers to
/// `grosse` as well, unless another field has that key or would answer to it too.
pub fn second_custom_field_keys<'a>(
    fields: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> HashMap<String, String> {
    let fields: Vec<(&str, &str)> = fields.into_iter().collect();
    let saved: HashSet<&str> = fields.iter().map(|(_, key)| *key).collect();
    let mut fields_by_second: HashMap<String, Vec<&str>> = HashMap::new();
    for (name, key) in fields {
        let second = CUSTOM_FIELD_KEY.key_from(name);
        if !saved.contains(second.as_str()) && is_made_with_gaps(name, key, &second) {
            fields_by_second.entry(second).or_default().push(key);
        }
    }
    fields_by_second
        .into_iter()
        .filter_map(|(second, keys)| match keys.as_slice() {
            [key] => Some(((*key).to_string(), second)),
            _ => None,
        })
        .collect()
}

/// Whether `key` is what a field named `name` was given, with or without a number behind it, when
/// the letters that `spelled_out` has were gaps.
fn is_made_with_gaps(name: &str, key: &str, spelled_out: &str) -> bool {
    let with_gaps = CUSTOM_FIELD_KEY.key_from(&name.replace(|ch: char| !ch.is_ascii(), " "));
    let number: Option<usize> = key
        .rsplit_once(CUSTOM_FIELD_KEY.separator)
        .and_then(|(_, number)| number.parse().ok());
    with_gaps != spelled_out
        && (key == with_gaps
            || number.is_some_and(|number| key == CUSTOM_FIELD_KEY.numbered(&with_gaps, number)))
}

/// Latin letters without their accents, and other forms of a letter as the letter
/// (`transliterateToAscii`). What has no such form is left for the caller to drop.
pub(crate) fn transliterate_to_ascii(text: &str) -> String {
    let mut mapped = String::with_capacity(text.len());
    for ch in text.chars() {
        let replacement = match ch {
            'ß' | 'ẞ' => Some("ss"),
            'æ' | 'Æ' => Some("ae"),
            'œ' | 'Œ' => Some("oe"),
            'ø' | 'Ø' => Some("o"),
            'đ' | 'Đ' | 'ð' | 'Ð' => Some("d"),
            'þ' | 'Þ' => Some("th"),
            'ł' | 'Ł' => Some("l"),
            'ı' => Some("i"),
            'ħ' | 'Ħ' => Some("h"),
            'ŧ' | 'Ŧ' => Some("t"),
            'ŋ' | 'Ŋ' => Some("ng"),
            'ĸ' => Some("k"),
            _ => None,
        };
        match replacement {
            Some(replacement) => mapped.push_str(replacement),
            None => mapped.push(ch),
        }
    }
    mapped.nfkd().filter(|ch| !is_combining_mark(*ch)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    /// The names and keys that `Common/Tests/Utils/KeyFromName.test.ts` holds the Dashboard to.
    const KEYS: &str = include_str!("../tests/fixtures/keys_from_names.json");

    #[derive(Deserialize)]
    struct Keys {
        names: Vec<Named>,
        projects: Vec<Project>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Named {
        name: String,
        custom_field: String,
        measurement: String,
        recording_rule: String,
    }

    /// The incident custom fields of one project.
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Project {
        fields: Vec<Field>,
        second_keys: HashMap<String, String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Field {
        name: String,
        variable_key: String,
    }

    #[test]
    fn a_name_becomes_the_key_the_dashboard_shows() -> Result<(), serde_json::Error> {
        let Keys { names, .. } = serde_json::from_str(KEYS)?;
        assert!(names.len() > 40, "{}", names.len());
        for named in names {
            let name = &named.name;
            for (format, key) in [
                (CUSTOM_FIELD_KEY, &named.custom_field),
                (MEASUREMENT_KEY, &named.measurement),
                (OUTPUT_METRIC_NAME, &named.recording_rule),
            ] {
                assert_eq!(&format.key_from(name), key, "{name}");
                assert!(key.len() <= format.max_length, "{key}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_key_another_record_has_gets_a_number() {
        let taken = |keys: &[&str]| keys.iter().map(ToString::to_string).collect::<HashSet<_>>();
        for (taken, key) in [
            (taken(&[]), "errors_rate"),
            (taken(&["errors_rate_2"]), "errors_rate"),
            (taken(&["errors_rate"]), "errors_rate_2"),
            (taken(&["errors_rate", "errors_rate_2"]), "errors_rate_3"),
        ] {
            assert_eq!(
                OUTPUT_METRIC_NAME.unused_key_from("Errors Rate", &taken),
                key
            );
        }
        let fields = taken(&["field", "grosse"]);
        assert_eq!(CUSTOM_FIELD_KEY.unused_key_from("影响", &fields), "field_2");
        assert_eq!(
            CUSTOM_FIELD_KEY.unused_key_from("Größe", &fields),
            "grosse_2"
        );
        // The number fits into the length, and no separator is left before it.
        let ends_late = format!("{}_end", "a".repeat(62));
        let numbered = CUSTOM_FIELD_KEY.key_from(&ends_late);
        let numbered = CUSTOM_FIELD_KEY.unused_key_from(&ends_late, &taken(&[&numbered]));
        assert_eq!(numbered, "a".repeat(62) + "_2");
        let long = "word ".repeat(50);
        let numbered =
            MEASUREMENT_KEY.unused_key_from(&long, &taken(&[&MEASUREMENT_KEY.key_from(&long)]));
        assert_eq!(numbered, format!("{}-2", ["word"; 9].join("-") + "-wor"));
    }

    #[test]
    fn a_field_saved_with_gaps_in_its_key_answers_to_its_name_as_well(
    ) -> Result<(), serde_json::Error> {
        let Keys { projects, .. } = serde_json::from_str(KEYS)?;
        assert!(projects.len() > 5, "{}", projects.len());
        for project in projects {
            let fields = project.fields.iter();
            let fields = fields.map(|field| (field.name.as_str(), field.variable_key.as_str()));
            assert_eq!(second_custom_field_keys(fields), project.second_keys);
        }
        Ok(())
    }
}
