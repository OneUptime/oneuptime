//! Which sentences a prompt may say: the instructions are Node's words, and a sentence that
//! names a tool is said only to a model that is offered it. Nothing here says that a tool which
//! is offered cannot be used.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::toolbox::{ALL_AI_READ_TOOL_NAMES, ALL_AI_WRITE_TOOL_NAMES, RUN_ONLY_AI_TOOL_NAMES};

/// The tools that read OneUptime's own docs.
pub(super) const DOCS_TOOLS: &[&str] = &["search_docs", "read_docs"];

/// One sentence of the instructions.
pub(super) enum Say {
    /// Said when every tool it names is offered.
    All(&'static str),
    /// Over several tools: how it starts, then a part for each tool that is offered.
    Each(&'static str, &'static [&'static str]),
    /// Said when these tools are offered, though it does not name them.
    With(&'static [&'static str], &'static str),
}

/// The tools and actions offered to whoever is answered.
pub(super) struct Offered<'a> {
    names: HashSet<&'a str>,
}

impl<'a> Offered<'a> {
    pub(super) fn new(tools: &'a [String], actions: &'a [String]) -> Self {
        Self {
            names: tools.iter().chain(actions).map(String::as_str).collect(),
        }
    }

    pub(super) fn has(&self, tool: &str) -> bool {
        self.names.contains(tool)
    }

    pub(super) fn has_all(&self, tools: &[&str]) -> bool {
        tools.iter().all(|tool| self.has(tool))
    }

    pub(super) fn has_any(&self, tools: &[&str]) -> bool {
        tools.iter().any(|tool| self.has(tool))
    }

    /// Those of `tools` that are offered, in their order.
    pub(super) fn among<'t>(&self, tools: &[&'t str]) -> Vec<&'t str> {
        tools
            .iter()
            .copied()
            .filter(|tool| self.has(tool))
            .collect()
    }

    /// Whether every tool `sentence` names is offered.
    pub(super) fn may_say(&self, sentence: &str) -> bool {
        tools_named(sentence).all(|tool| self.has(tool))
    }

    /// `sentence` as it is said here, or `None` when nothing of it can be.
    fn said(&self, sentence: &Say) -> Option<String> {
        match sentence {
            Say::All(text) => self.may_say(text).then(|| (*text).to_string()),
            Say::With(tools, text) => {
                (self.has_all(tools) && self.may_say(text)).then(|| (*text).to_string())
            }
            Say::Each(start, parts) => {
                let parts: Vec<&str> = parts
                    .iter()
                    .copied()
                    .filter(|part| self.may_say(part))
                    .collect();
                (!parts.is_empty()).then(|| format!("{start}{}.", in_a_row(&parts)))
            }
        }
    }

    /// What can be said of `sentences`, one after the other, or `None` for nothing.
    pub(super) fn say(&self, sentences: &[Say]) -> Option<String> {
        let said: Vec<String> = sentences
            .iter()
            .filter_map(|sentence| self.said(sentence))
            .collect();
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// The points of a section, each of its own sentences, as a list.
    pub(super) fn points(&self, points: &[&[Say]]) -> Vec<String> {
        points
            .iter()
            .filter_map(|point| self.say(point))
            .map(|point| format!("- {point}"))
            .collect()
    }
}

/// "a", "a and b", "a, b, and c".
pub(super) fn in_a_row(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// The toolbox's tools that `text` names.
pub(super) fn tools_named(text: &str) -> impl Iterator<Item = &str> {
    static NAMES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        ALL_AI_READ_TOOL_NAMES
            .iter()
            .chain(ALL_AI_WRITE_TOOL_NAMES)
            .chain(RUN_ONLY_AI_TOOL_NAMES)
            .copied()
            .collect()
    });
    text.split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
        .filter(move |word| names.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_is_said_only_with_every_tool_it_names() {
        let tools = ["query_monitors".to_string(), "read_docs".to_string()];
        let actions = ["create_alert".to_string()];
        let offered = Offered::new(&tools, &actions);
        let sentences = [
            Say::All("Read it with query_monitors."),
            Say::All("Ask who is on call with get_on_call_status."),
            Say::Each(
                "Read ",
                &[
                    "a monitor with query_monitors",
                    "an incident with query_incidents",
                    "a page of the docs with read_docs",
                ],
            ),
            Say::Each("Look at ", &["logs with search_logs"]),
            Say::With(&["read_docs"], "How to change it is in the docs."),
            Say::With(DOCS_TOOLS, "Look for the page first."),
            Say::All("Raise it with `create_alert`."),
        ];
        assert_eq!(
            offered.say(&sentences).as_deref(),
            Some("Read it with query_monitors. Read a monitor with query_monitors and a page of the docs with read_docs. How to change it is in the docs. Raise it with `create_alert`.")
        );
        assert_eq!(offered.say(&[Say::All("Ask get_on_call_status.")]), None);
        assert_eq!(
            offered.points(&[
                &[Say::All("Use read_docs.")],
                &[Say::All("Use search_docs.")]
            ]),
            vec!["- Use read_docs.".to_string()]
        );
        assert_eq!(
            offered.among(&["search_logs", "query_monitors", "read_docs"]),
            vec!["query_monitors", "read_docs"]
        );
    }

    #[test]
    fn a_list_reads_as_a_sentence() {
        assert_eq!(in_a_row(&[]), "");
        assert_eq!(in_a_row(&["a"]), "a");
        assert_eq!(in_a_row(&["a", "b"]), "a and b");
        assert_eq!(in_a_row(&["a", "b", "c"]), "a, b, and c");
    }
}
