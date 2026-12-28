//! The settings of a connection string, written as `Name=value` between semicolons.

use std::collections::HashMap;

/// What a value may stand between, so that it can hold semicolons, in ADO.NET's form of a string
/// and in JDBC's. The closing one is doubled where the value holds it.
pub(crate) const ADO_NET_QUOTES: &[(char, char)] = &[('"', '"'), ('\'', '\''), ('{', '}')];
pub(crate) const JDBC_QUOTES: &[(char, char)] = &[('{', '}')];

/// The settings of a connection string, by their names in lower case and without spaces.
#[derive(Default)]
pub(crate) struct Settings(HashMap<String, String>);

/// `name` as [`Settings`] keeps it.
pub(crate) fn without_spaces(name: &str) -> String {
    name.to_lowercase().split_whitespace().collect()
}

impl Settings {
    /// Reads `text`. A value in one of the `quotes` ends at its closing one; without a closing one
    /// the quote is a character of the value.
    pub(crate) fn read(text: &str, quotes: &[(char, char)]) -> Self {
        let mut settings = Self::default();
        let mut rest = text;
        while let Some(at) = rest.find(['=', ';']) {
            let (name, after) = (&rest[..at], &rest[at + 1..]);
            if rest[at..].starts_with(';') {
                // A part without a value says nothing.
                rest = after;
                continue;
            }
            let value = after.trim_start();
            let (value, after) = quotes
                .iter()
                .find(|(open, _)| value.starts_with(*open))
                .and_then(|(_, close)| read_quoted(&value[1..], *close))
                .unwrap_or_else(|| {
                    let (value, after) = value.split_once(';').unwrap_or((value, ""));
                    (value.trim_end().to_string(), after)
                });
            settings.set(name, value);
            rest = after;
        }
        settings
    }

    /// Sets `name` to `value`, whatever it was before.
    pub(crate) fn set(&mut self, name: &str, value: String) {
        self.0.insert(without_spaces(name), value);
    }

    /// The value of the first of `names` that has one.
    pub(crate) fn first(&self, names: &[&str]) -> Option<String> {
        names
            .iter()
            .filter_map(|name| self.0.get(*name))
            .find(|value| !value.is_empty())
            .cloned()
    }

    /// Whether the value of `name` is one of `words`.
    pub(crate) fn says(&self, name: &str, words: &[&str]) -> bool {
        self.0
            .get(name)
            .is_some_and(|value| words.contains(&value.to_lowercase().as_str()))
    }

    /// Every name with its value.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

/// A value up to its quote, `close`, which it holds doubled, and what follows its semicolon.
fn read_quoted(text: &str, close: char) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut rest = text;
    loop {
        let (before, after) = rest.split_once(close)?;
        value.push_str(before);
        match after.strip_prefix(close) {
            Some(after) => {
                value.push(close);
                rest = after;
            }
            None => {
                let after = after.trim_start();
                return match after.strip_prefix(';') {
                    Some(after) => Some((value, after)),
                    None => after.is_empty().then_some((value, after)),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_read_up_to_its_end() {
        for (text, value) in [
            ("Password=plain", "plain"),
            (" Pass Word = plain ; Next=1", "plain"),
            ("Password=a=b;Next=1", "a=b"),
            ("Password=;Next=1", ""),
            // Quoted, a value holds what else would end it.
            ("Password='semi;colon';Next=1", "semi;colon"),
            ("Password=\"semi;colon\" ;Next=1", "semi;colon"),
            ("Password={semi;colon};Next=1", "semi;colon"),
            ("Password=' spaces ';Next=1", " spaces "),
            ("Password='it''s';Next=1", "it's"),
            ("Password={a}}b};Next=1", "a}b"),
            ("Password='say \"no\"'", "say \"no\""),
            // A quote that nothing closes is a character of the value.
            ("Password='open;Next=1", "'open"),
            ("Password='a'b;Next=1", "'a'b"),
            ("Password=it's;Next=1", "it's"),
            // The last one counts, and a part without a value says nothing.
            ("Password=first;Password=last", "last"),
            ("Something;Password=plain", "plain"),
        ] {
            let settings = Settings::read(text, ADO_NET_QUOTES);
            assert_eq!(
                settings.0.get("password").map(String::as_str),
                Some(value),
                "{text}"
            );
        }
        let jdbc = Settings::read("password='a;user={b;c}", JDBC_QUOTES);
        assert_eq!(jdbc.first(&["password"]).as_deref(), Some("'a"));
        assert_eq!(jdbc.first(&["name", "user"]).as_deref(), Some("b;c"));
        assert!(Settings::read("Encrypt=No", ADO_NET_QUOTES).says("encrypt", &["false", "no"]));
    }
}
