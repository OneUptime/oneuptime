//! A workflow written as a draft, and the Builder's checks of it (Node's
//! `Types/Workflow/WorkflowDraft`, `UI/Components/Workflow/GraphLint` and what they read):
//! what OneUptime AI builds a workflow with when a person describes one (#5945).
//!
//! - [`catalog`]: what a workflow can be made of - the Builder's components, as the server
//!   keeps a copy of them - and the search through them.
//! - [`draft`]: a workflow as its steps and what connects them, what is wrong with one, and
//!   the graph the Builder saves, built from it and laid out as a template is.
//! - [`lint`]: the Builder's own checks of a graph: settings still to fill in, a reference to a
//!   step or a value that does not exist, a step nothing leads to.
//! - [`graph_changes`]: what changed from one saved graph to the next, as a person would say it.
//! - [`rules`], [`template_syntax`], [`switch_cases`], [`out_ports`] and [`passed_on_fields`]:
//!   what those read of a step - which settings it shows and needs, the `{{...}}` references
//!   in them, a Switch / Case's cases, a step's outputs, the fields a record step passes on.
//!
//! Pure: no database, no network.

pub mod catalog;
pub mod draft;
pub mod graph_changes;
pub mod lint;
pub mod out_ports;
pub mod passed_on_fields;
pub mod rules;
pub mod switch_cases;
pub mod template_syntax;

use std::cmp::Ordering;

pub use catalog::{catalog, component, Argument, Catalog, Component, ComponentType, Port};
pub use draft::{
    build_graph_from_draft, build_graph_over, check_workflow_draft, check_workflow_draft_over,
    read_workflow_draft, WorkflowDraft, WorkflowDraftConnection, WorkflowDraftStep,
};
pub use lint::{lint_graph, WorkflowLintIssue, WorkflowLintRule, WorkflowLintSeverity};

pub(crate) use crate::condition::shorten;
pub(crate) use crate::js::{is_js_whitespace, js_trim};

/// `toLowerCase()`.
pub(crate) fn js_lower(text: &str) -> String {
    text.to_lowercase()
}

/// CLDR root's order of the ASCII characters that weigh, before the letters: spaces, then
/// punctuation and symbols, then digits.
const ROOT_ORDER_BEFORE_LETTERS: &str =
    "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789";

/// A character's place in ICU's root order, case aside; none for a control character, which
/// weighs nothing.
fn root_primary(c: char) -> Option<u32> {
    if let Some(at) = ROOT_ORDER_BEFORE_LETTERS.chars().position(|o| o == c) {
        return u32::try_from(at).ok();
    }
    if c.is_ascii_alphabetic() {
        return Some(0x100 + u32::from(c.to_ascii_lowercase()) - u32::from('a'));
    }
    if c.is_control() {
        return None;
    }
    Some(0x200 + u32::from(c.to_lowercase().next().unwrap_or(c)))
}

/// `a.localeCompare(b)` as Node's default locale orders ASCII text: ICU's root order -
/// spaces, punctuation and symbols in CLDR's order, digits, then letters, case aside; where
/// that ties, a lower case letter before its capital, from the first that differs. Characters
/// beyond ASCII come after `z`, by code point, where ICU would sort an accented letter with
/// its base letter.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let primaries = |text: &str| text.chars().filter_map(root_primary).collect::<Vec<_>>();
    let cases = |text: &str| {
        text.chars()
            .filter(|c| root_primary(*c).is_some())
            .map(char::is_uppercase)
            .collect::<Vec<_>>()
    };
    primaries(a)
        .cmp(&primaries(b))
        .then_with(|| cases(a).cmp(&cases(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_ordered_as_javascripts_locale_compare_orders_them() {
        for (a, b, node) in [
            ("a", "A", Ordering::Less),
            ("If / Else", "If Else", Ordering::Less),
            (
                "Find One Incident",
                "Find Many Incidents",
                Ordering::Greater,
            ),
            ("same", "same", Ordering::Equal),
        ] {
            assert_eq!(locale_compare(a, b), node, "{a:?} {b:?}");
            assert_eq!(locale_compare(b, a), node.reverse(), "{b:?} {a:?}");
        }
    }
}
