//! Ask AI's actions that are no setup action, all 28 of Node's: what it changes in the
//! project's records ([`crate::record_actions`]) and in Data Security
//! ([`crate::data_security_actions`]), its change of a workflow ([`UpdateWorkflow`]), and here
//! what it changes in connected code repositories (`Toolbox/CodeWriteTools.ts`).
//!
//! Each action implements [`SetupAction`] (with `is_setup_action() == false`) so it participates
//! in Ask AI's `AskForApproval` / `AutoRun` / `ReadOnly` lifecycle, RBAC & product gates,
//! approval cards, `respond-to-approval`, and `UnifiedApproval` inbox resume flow. The ones here
//! are run by [`PgClickHouseToolExecutor`] over [`ou_db_pg::PgService`] with the signed-in
//! person's [`ou_db_pg::InteractionProps`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};

use super::carried_records::carried_by_action;
use crate::agentic::ObservabilityToolExecutor;
use crate::data_security_actions::DATA_SECURITY_ACTIONS;
use crate::record_actions::RECORD_ACTIONS;
use crate::setup_actions::words::{term, text, CardWords, PluralTemplate, Sentence};
use crate::setup_actions::workflow_change::UpdateWorkflow;
use crate::setup_actions::{
    update_permissions, ActionFailure, ActionResult, Prepared, SetupAction, SetupActionContext,
    SetupRefusal,
};
use crate::toolbox::{build_all_tool_metadata, PgClickHouseToolExecutor, ToolCallerContext};

/// Cached tool schemas from [`build_all_tool_metadata`] so each operational action uses the
/// exact canonical toolbox JSON schema without duplicating schema definitions.
static TOOL_SCHEMAS: OnceLock<HashMap<String, Value>> = OnceLock::new();

fn schema_for(tool_name: &str) -> Value {
    let map = TOOL_SCHEMAS.get_or_init(|| {
        build_all_tool_metadata()
            .into_iter()
            .map(|meta| (meta.name, meta.input_schema))
            .collect()
    });
    map.get(tool_name)
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
}

fn non_empty_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The titles of the two (`AI_ACTION_TITLES`, `AI_ACTION_PLURAL_TITLES`, `AI_ACTION_TERMS`).
const OPEN_PULL_REQUEST: &str = "Open pull request: {{title}}";
const COMMIT_FILES: PluralTemplate = PluralTemplate {
    one: "Commit {{count}} file to {{branch}}",
    other: "Commit {{count}} files to {{branch}}",
};
const UNTITLED: &str = "Untitled";
const A_BRANCH: &str = "a branch";

/// One of Ask AI's actions in code repositories.
#[derive(Debug)]
pub(super) struct OperationalAction {
    name: &'static str,
    description: &'static str,
    /// The table it writes, which one has to be allowed to update.
    updates: &'static str,
    products: &'static [ProductKey],
}

fn title_for(name: &'static str, args: &Map<String, Value>) -> Sentence {
    match name {
        "open_code_pull_request" => {
            let title = non_empty_str(args, "title").map_or_else(|| term(UNTITLED), text);
            Sentence::of(OPEN_PULL_REQUEST, vec![("title", title)])
        }
        "commit_code_to_branch" => {
            let files = args
                .get("changes")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let branch = non_empty_str(args, "branchName").map_or_else(|| term(A_BRANCH), text);
            Sentence::counting(
                COMMIT_FILES,
                i64::try_from(files).unwrap_or(i64::MAX),
                vec![("branch", branch)],
            )
        }
        other => Sentence::plain(other),
    }
}

fn map_tool_failure(message: String) -> ActionFailure {
    let lower = message.to_ascii_lowercase();
    if lower.contains("do not have permissions")
        || lower.contains("not authorized")
        || lower.contains("permission denied")
        || lower.contains("not allowed")
    {
        ActionFailure::NotAuthorized(message)
    } else if lower.contains("payment required") || lower.contains("upgrade your plan") {
        ActionFailure::PaymentRequired(message)
    } else {
        ActionFailure::BadData(message)
    }
}

#[async_trait]
impl SetupAction for OperationalAction {
    fn name(&self) -> &'static str {
        self.name
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn input_schema(&self) -> Value {
        schema_for(self.name)
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![update_permissions(self.updates)]
    }

    fn products(&self) -> &'static [ProductKey] {
        self.products
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        title_for(self.name, args)
    }

    async fn prepare(&self, args: Map<String, Value>, _ctx: &SetupActionContext) -> Prepared {
        Prepared {
            arguments: args,
            words: CardWords::default(),
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let carried = carried_by_action(ctx, self.name, args).await?;
        let executor = PgClickHouseToolExecutor::new(
            ctx.pool.clone(),
            None,
            ToolCallerContext {
                project_id: ctx.project_id,
                user_id: ctx.user_id(),
                ai_run_id: None,
                allow_mutations: true,
                shared_report_of: None,
            },
        )
        .with_carried_records(carried)
        .with_record_writer(Arc::clone(&ctx.service), ctx.props.clone())
        .with_billing_enabled(ctx.billing_enabled)
        .with_server_products(ctx.products.clone())
        .with_public_origin(ctx.public_origin.clone())
        .with_plan_limits(ctx.plan_limits.clone())
        .with_enterprise_features(ctx.enterprise_features.clone())
        .with_viewer_resource_access(Arc::clone(&ctx.service), ctx.props.clone());

        let outcome = executor
            .execute_observability_tool(&ctx.project_id.to_string(), self.name, args)
            .await
            .map_err(map_tool_failure)?;

        if !outcome.success {
            let message = outcome
                .error_message
                .filter(|msg| !msg.is_empty())
                .unwrap_or(outcome.text);
            return Err(map_tool_failure(message));
        }

        Ok(ActionResult {
            text_for_llm: outcome.text,
            row_count: outcome.row_count.unwrap_or(1),
            citation: self.title(args),
            citation_target: None,
            card: None,
            record_seen: None,
        })
    }
}

static OPEN_CODE_PULL_REQUEST: OperationalAction = OperationalAction {
    name: "open_code_pull_request",
    description:
        "Create a branch, commit code changes, and open a pull request on a connected repository.",
    updates: "CodeRepository",
    products: &[ProductKey::Code],
};

static COMMIT_CODE_TO_BRANCH: OperationalAction = OperationalAction {
    name: "commit_code_to_branch",
    description: "Commit code changes to an existing non-protected branch.",
    updates: "CodeRepository",
    products: &[ProductKey::Code],
};

/// The ones here and the change of a workflow, in the order the model is offered them.
static OTHER_ACTIONS: [&dyn SetupAction; 3] = [
    &OPEN_CODE_PULL_REQUEST,
    &COMMIT_CODE_TO_BRANCH,
    &UpdateWorkflow,
];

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
