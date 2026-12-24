//! Patterns of Node's code, written here as they are there and matched as JavaScript matches them.

use ou_model_hooks::linear_pattern::JsRegExp;
use std::sync::Arc;

/// A pattern written in this crate. One JavaScript cannot read matches nothing: the tests of the
/// file that has it hold that each of its patterns is read.
pub(crate) struct JsPattern(Option<Arc<JsRegExp>>);

impl JsPattern {
    /// `/source/`.
    pub(crate) fn new(source: &str) -> Self {
        Self(JsRegExp::compile(source, "").ok())
    }

    /// Whether it is somewhere in `text`.
    pub(crate) fn is_in(&self, text: &str) -> bool {
        self.first_in(text).is_some()
    }

    /// What the groups of its first match in `text` hold, the match itself first.
    pub(crate) fn first_in<'t>(&self, text: &'t str) -> Option<Vec<Option<&'t str>>> {
        let groups = self.0.as_ref()?.first_match(text).ok()??;
        Some(
            groups
                .into_iter()
                .map(|group| group.and_then(|(start, end)| text.get(start..end)))
                .collect(),
        )
    }

    /// Whether JavaScript reads it.
    #[cfg(test)]
    pub(crate) fn is_read(&self) -> bool {
        self.0.is_some()
    }
}
