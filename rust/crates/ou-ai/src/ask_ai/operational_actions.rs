//! Ask AI's actions that are no setup action, all 28 of Node's: what it changes in the
//! project's records ([`crate::record_actions`]) and in Data Security
//! ([`crate::data_security_actions`]), what it writes into connected code repositories
//! ([`crate::code_changes`]), and its change of a workflow ([`UpdateWorkflow`]).
//!
//! Each action implements [`SetupAction`] (with `is_setup_action() == false`) so it participates
//! in Ask AI's `AskForApproval` / `AutoRun` / `ReadOnly` lifecycle, RBAC & product gates,
//! approval cards, `respond-to-approval`, and `UnifiedApproval` inbox resume flow.

use crate::code_changes::actions::{CommitCodeToBranch, OpenCodePullRequest};
use crate::data_security_actions::DATA_SECURITY_ACTIONS;
use crate::record_actions::RECORD_ACTIONS;
use crate::setup_actions::workflow_change::UpdateWorkflow;
use crate::setup_actions::SetupAction;

/// What is written into code and the change of a workflow, in the order the model is offered
/// them.
static OTHER_ACTIONS: [&dyn SetupAction; 3] =
    [&OpenCodePullRequest, &CommitCodeToBranch, &UpdateWorkflow];

/// All 28 actions Ask AI offers beside its setup actions.
pub(super) fn operational_actions() -> impl Iterator<Item = &'static dyn SetupAction> {
    RECORD_ACTIONS
        .iter()
        .map(|action| action as &'static dyn SetupAction)
        .chain(
            DATA_SECURITY_ACTIONS
                .iter()
                .map(|action| action as &'static dyn SetupAction),
        )
        .chain(OTHER_ACTIONS)
}

/// Finds an operational action by tool name.
pub(super) fn operational_action(name: &str) -> Option<&'static dyn SetupAction> {
    operational_actions().find(|action| action.name() == name)
}

#[cfg(test)]
#[path = "operational_actions_tests.rs"]
mod extra_tests;

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::{Map, Value};

    use super::*;
    use crate::setup_actions::ACTIONS;
    use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

    #[test]
    fn setup_plus_operational_actions_cover_every_write_tool_without_duplicates() {
        let mut names: HashSet<&str> = HashSet::new();
        for action in ACTIONS.into_iter().chain(operational_actions()) {
            assert!(
                names.insert(action.name()),
                "duplicate Ask AI action {}",
                action.name()
            );
        }
        let expected: HashSet<&str> = ALL_AI_WRITE_TOOL_NAMES.iter().copied().collect();
        assert_eq!(names, expected);
        assert_eq!(operational_actions().count(), 28);
    }

    #[test]
    fn every_operational_action_has_permissions_schema_and_non_setup_flag() {
        for action in operational_actions() {
            assert!(
                !action.is_setup_action(),
                "{} must not be marked as a setup action",
                action.name()
            );
            let groups = action.required_permission_groups(&Map::new());
            assert!(
                !groups.is_empty() && groups.iter().all(|g| !g.is_empty()),
                "{} must require at least one non-empty permission group",
                action.name()
            );
            let schema = action.input_schema();
            assert_eq!(
                schema.get("type").and_then(Value::as_str),
                Some("object"),
                "{} must expose an object JSON schema",
                action.name()
            );
        }
    }
}
