//! Patterns of the Node server, written here as they were there and matched as JavaScript matches
//! them: `\w`, `\d` and `\b` know ASCII letters and digits alone, `\s` and `.` have JavaScript's
//! white space and line ends. What an exception is grouped by is made with them, so a pattern read
//! in another way makes another exception of a known error.

use ou_model_hooks::linear_pattern::JsRegExp;
use std::sync::Arc;

/// A pattern of this crate. One that JavaScript does not read matches nothing: the tests compare
/// what each finds with what Node found.
#[derive(Debug)]
pub(crate) struct JsPattern(Option<Arc<JsRegExp>>);

impl JsPattern {
    /// `/source/flags`.
    pub(crate) fn new(source: &str, flags: &str) -> Self {
        Self(JsRegExp::compile(source, flags).ok())
    }

    /// Whether it is somewhere in `text`.
    pub(crate) fn is_in(&self, text: &str) -> bool {
        self.groups::<1>(text).is_some()
    }

    /// Its first match in `text` and what the groups hold, `""` for one that took no part.
    pub(crate) fn groups<'t, const N: usize>(&self, text: &'t str) -> Option<[&'t str; N]> {
        let found = self.0.as_ref()?.first_match(text).ok()??;
        Some(std::array::from_fn(|place| {
            let group = found.get(place).copied().flatten();
            group
                .and_then(|(start, end)| text.get(start..end))
                .unwrap_or_default()
        }))
    }

    /// `text.match(pattern)` with the `g` flag: every match.
    pub(crate) fn all_in<'t>(&self, text: &'t str) -> Vec<&'t str> {
        let ranges = self.ranges(text).into_iter();
        ranges.map(|(start, end)| &text[start..end]).collect()
    }

    /// `text` with what `with` has for each match, which is given the match and the character
    /// after it. A match it has nothing for stays.
    pub(crate) fn replace_all<'r>(
        &self,
        text: String,
        with: impl Fn(&str, Option<char>) -> Option<&'r str>,
    ) -> String {
        let mut replaced = String::new();
        let mut from = 0;
        for (start, end) in self.ranges(&text) {
            if let Some(new) = with(&text[start..end], text[end..].chars().next()) {
                replaced.push_str(&text[from..start]);
                replaced.push_str(new);
                from = end;
            }
        }
        if from == 0 {
            return text;
        }
        replaced.push_str(&text[from..]);
        replaced
    }

    fn ranges(&self, text: &str) -> Vec<(usize, usize)> {
        let ranges = self.0.as_ref().and_then(|re| re.match_ranges(text).ok());
        ranges.unwrap_or_default()
    }
}
