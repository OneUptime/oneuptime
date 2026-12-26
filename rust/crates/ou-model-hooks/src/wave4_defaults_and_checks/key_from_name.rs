//! A key made from a record's name (`Common/Utils/KeyFromName.ts`): a measurement's key, the
//! metric a recording rule writes. The form shows the key while the name is typed and makes it by
//! the same rule.

use std::collections::HashSet;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// How a kind of key is written.
pub(super) struct KeyFormat {
    /// What joins the words.
    pub(super) separator: char,
    /// The longest a key may be, the number that tells it from another one included.
    pub(super) max_length: usize,
    /// What a name with nothing usable in it becomes.
    pub(super) fallback: &'static str,
}

impl KeyFormat {
    /// The key of a record named `name` when no other one has it (`makeKeyFromName`).
    fn key_from(&self, name: &str) -> String {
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
    pub(super) fn unused_key_from(&self, name: &str, taken: &HashSet<String>) -> String {
        let key = self.key_from(name);
        if !taken.contains(&key) {
            return key;
        }
        // One more than there are keys: at most that many of them can be taken.
        (2..=taken.len() + 2)
            .map(|number| {
                let ending = format!("{}{number}", self.separator);
                let start = self.cut(&key, self.max_length.saturating_sub(ending.len()));
                format!("{start}{ending}")
            })
            .find(|numbered| !taken.contains(numbered))
            .unwrap_or(key)
    }

    /// `key`, which is all ASCII, cut to `length` with no separator left at its end
    /// (`trimKeyToLength`).
    fn cut<'key>(&self, key: &'key str, length: usize) -> &'key str {
        key[..key.len().min(length)].trim_end_matches(self.separator)
    }
}

/// Latin letters without their accents, and other forms of a letter as the letter
/// (`transliterateToAscii`). What has no such form is left for the caller to drop.
fn transliterate_to_ascii(text: &str) -> String {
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

    const HYPHENS: KeyFormat = KeyFormat {
        separator: '-',
        max_length: 50,
        fallback: "measurement",
    };
    const UNDERSCORES: KeyFormat = KeyFormat {
        separator: '_',
        max_length: 64,
        fallback: "recording_rule",
    };

    #[test]
    fn a_name_becomes_the_key_the_form_shows() {
        for (format, name, key) in [
            (&HYPHENS, "  Café — Größe (EU)", "cafe-grosse-eu"),
            (&HYPHENS, "!!!", "measurement"),
            (&UNDERSCORES, "HTTP 5xx error rate", "http_5xx_error_rate"),
            (&UNDERSCORES, "Error rate %", "error_rate"),
            (
                &UNDERSCORES,
                "Größe der Warteschlange",
                "grosse_der_warteschlange",
            ),
            (&UNDERSCORES, "错误率", "recording_rule"),
        ] {
            assert_eq!(format.key_from(name), key, "{name}");
        }
        let long = UNDERSCORES.key_from(&"word ".repeat(50));
        assert_eq!(long.len(), 64, "{long}");
        assert_eq!(HYPHENS.key_from(&"word ".repeat(50)).len(), 49);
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
            assert_eq!(UNDERSCORES.unused_key_from("Errors Rate", &taken), key);
        }
        // The number fits into the length, and no separator is left before it.
        let long = "word ".repeat(50);
        let numbered = HYPHENS.unused_key_from(&long, &taken(&[&HYPHENS.key_from(&long)]));
        assert_eq!(numbered, format!("{}-2", ["word"; 9].join("-") + "-wor"));
    }
}
