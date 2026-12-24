//! Toolbox gates, permission lists, schema filtering and error mapping for Data Security's
//! Ask AI actions (Node's `Toolbox/Index.ts`, `Toolbox/SetupActionRunner.ts`, and
//! `DataSecurity/DataSecurityButtonPermissions.ts` at `9d77202ce4e`).

use super::words::CitationTarget;
use crate::data_security::ai::proposal_actions::Press;
use crate::data_security::telemetry::leak_fix::TelemetryLeakFixDeps;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use ou_ai::setup_actions::cards::ActionCard;
pub use ou_ai::setup_actions::words::ActionEffects;
use ou_ai::setup_actions::words::Sentence;
use ou_db_pg::rbac::{HeldPermissions, RbacEngine};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::DashboardUrl;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

// ============================================================================
// Who may read: what a change needs is written with its action, in ou-ai
// ============================================================================

/// Reads Data Security (`DATA_SECURITY_READ_PERMISSIONS`).
pub const DATA_SECURITY_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
];

/// Reads `DataSecurityAiProposal` (`DATA_SECURITY_AI_PROPOSAL_PERMISSIONS`).
pub const DATA_SECURITY_AI_PROPOSAL_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityAiProposal",
];

// ============================================================================
// Context, Prepared Effects, Refusals, Execution Results
// ============================================================================

/// Shared execution context passed to every Data Security action.
pub struct ActionContext<'a> {
    pub state: &'a PlatformDomainState,
    pub service: &'a PgService,
    pub pool: &'a PgPool,
    pub project_id: Uuid,
    pub props: &'a InteractionProps,
}

impl std::fmt::Debug for ActionContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionContext")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl<'a> ActionContext<'a> {
    /// The Dashboard's address, for the links a button writes into timelines and pull requests.
    pub(super) fn dashboard(&self) -> DashboardUrl {
        let config = &self.state.config;
        DashboardUrl::new(
            config.http_protocol.trim_end_matches("://") == "https",
            config.host.trim(),
        )
    }

    /// What a press of one of the pages' own buttons is made with.
    pub(super) fn press(&self, dashboard: &'a DashboardUrl) -> Press<'a> {
        let state = self.state;
        Press {
            service: self.service,
            pool: self.pool,
            clickhouse: state.store.clickhouse_client(),
            props: self.props,
            project_id: self.project_id,
            now: state.config.now(),
            code_tasks: state.code_tasks.as_deref(),
            clouds: state.clouds.as_deref(),
            secrets: (
                &state.config.encryption_secret,
                state.config.previous_encryption_secret.as_deref(),
            ),
            dashboard,
        }
    }

    /// Creates a record as the person: the form's own write (`CrudRouteWrites.create`).
    pub(super) async fn create_record(
        &self,
        table: &'static str,
        row: Map<String, Value>,
    ) -> Result<PgRow, DbError> {
        let created = self
            .service
            .create(table_of(table)?, row, self.props, Vec::new())
            .await?;
        Ok(created.record)
    }

    /// Changes a record as the person: the page's own write (`CrudRouteWrites.update`). One that
    /// was not changed says why.
    pub(super) async fn update_record(
        &self,
        table: &'static str,
        id: Uuid,
        patch: Map<String, Value>,
    ) -> Result<(), DbError> {
        let table = table_of(table)?;
        let changed = self
            .service
            .update_one_by_id(table, id, patch, None, self.props)
            .await?;
        self.held_to(changed, table, id, DatabaseRequestType::Update)
            .await
    }

    /// Deletes a record as the person: the page's own write (`CrudRouteWrites.delete`). One that
    /// was not deleted says why.
    pub(super) async fn delete_record(&self, table: &'static str, id: Uuid) -> Result<(), DbError> {
        let table = table_of(table)?;
        let deleted = self
            .service
            .delete_one_by_id(table, id, false, self.props)
            .await?;
        self.held_to(deleted, table, id, DatabaseRequestType::Delete)
            .await
    }

    /// What a write of one record that changed `changed` rows says: nothing when it changed it.
    async fn held_to(
        &self,
        changed: u64,
        table: &'static PgTableDescriptor,
        id: Uuid,
        write: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if changed > 0 {
            return Ok(());
        }
        Err(self
            .service
            .get_unwritten_by_id_error(table, id, self.props, write)
            .await)
    }

    /// What Fix with AI plans and starts a pull request with.
    pub(super) fn code_fix(&self, dashboard: &'a DashboardUrl) -> TelemetryLeakFixDeps<'a> {
        let press = self.press(dashboard);
        TelemetryLeakFixDeps {
            service: press.service,
            pool: press.pool,
            clickhouse: press.clickhouse,
            code_tasks: press.code_tasks,
            dashboard: press.dashboard,
            encryption_secret: press.secrets.0,
            now: press.now,
        }
    }

    /// The Dashboard base URL (`DashboardClientUrl`).
    pub fn dashboard_url(&self) -> String {
        let protocol = self
            .state
            .config
            .http_protocol
            .trim()
            .trim_end_matches("://");
        let protocol = if protocol.is_empty() {
            "http"
        } else {
            protocol
        };
        let host = self.state.config.host.trim().trim_end_matches('/');
        format!("{protocol}://{host}/dashboard")
    }
}

fn table_of(name: &'static str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("{name} is not in the schema.")))
}

/// Prepared mutation state (`PreparedMutation`).
#[derive(Debug, Clone)]
pub struct PreparedAction {
    pub arguments: Map<String, Value>,
    pub title: Option<Sentence>,
    pub description: Vec<Sentence>,
    /// None where it could not be worked out: the call then asks.
    pub effects: Option<ActionEffects>,
    /// The page with the action's own button.
    pub button_page: Option<CitationTarget>,
    /// The arguments the title says by name, which the card does not list again.
    pub named_arguments: &'static [&'static str],
    /// The arguments the effects say in words, which the card does not list again.
    pub described_arguments: &'static [&'static str],
}

impl PreparedAction {
    /// Unmodified arguments, with no card data.
    pub fn unchanged(arguments: Map<String, Value>) -> Self {
        Self {
            arguments,
            title: None,
            description: Vec::new(),
            effects: None,
            button_page: None,
            named_arguments: &[],
            described_arguments: &[],
        }
    }
}

/// Why a tool was refused (`ToolRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    Permission,
    TeamBlock,
    Plan,
    ProductOff,
    NotAllowed,
    Conflict,
    BadData,
}

/// A refusal from gates or `checkBeforeApproval` (`SetupActionRefusal` / `ToolCallOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRefusal {
    pub message: String,
    pub reason: RefusalReason,
}

impl ActionRefusal {
    /// A `checkBeforeApproval` refusal (defaults to `BadData`, matching Node's `SetupActionRunner.toException`).
    pub fn told(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason: RefusalReason::BadData,
        }
    }

    /// A refusal with an explicit reason (`TeamBlock`, `Permission`, `Plan`, `Conflict`, ...).
    pub fn with_reason(reason: RefusalReason, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason,
        }
    }

    /// Converts to the HTTP `DbError` (`SetupActionRunner.toException` + `describeOutcome`).
    pub fn to_db_error(&self) -> DbError {
        let message = describe_outcome(&self.message);
        match self.reason {
            RefusalReason::Plan => DbError::PaymentRequired(message),
            RefusalReason::ProductOff
            | RefusalReason::Permission
            | RefusalReason::TeamBlock
            | RefusalReason::NotAllowed => DbError::Forbidden(message),
            RefusalReason::Conflict => DbError::Conflict(message),
            RefusalReason::BadData => DbError::BadData(message),
        }
    }
}

/// Result of executing a Data Security action (`ToolExecutionResult`).
#[derive(Debug, Clone)]
pub struct ActionExecutionResult {
    pub data_for_llm: String,
    /// The records it counts.
    pub row_count: usize,
    /// The words of the link under the answer, which opens `citation_target`.
    pub citation: Sentence,
    pub citation_target: Option<CitationTarget>,
    /// The card a change leaves under the answer.
    pub card: Option<ActionCard>,
}

/// `SetupActionRunner.describeOutcome`: replaces `"Nothing proposed:"` with `"Nothing was set up:"`
/// (exact Node parity — `DataSecurityActionRunner` delegates to `SetupActionRunner.toException`).
pub fn describe_outcome(message: &str) -> String {
    let trimmed = message.trim();
    if let Some(rest) = trimmed.strip_prefix("Nothing proposed:") {
        format!("Nothing was set up:{rest}")
    } else if trimmed == "Nothing proposed" {
        "Nothing was set up.".to_string()
    } else {
        trimmed.to_string()
    }
}

/// `asksWhenItsCardSaysSo`: asks in every mode when `always`, when the card could not be worked
/// out, or when it says why it asks.
pub fn asks_when_its_card_says_so(always: bool, card: Option<&ActionEffects>) -> bool {
    always || card.is_none_or(|effects| effects.asks_because.is_some())
}

/// `readArgumentsTheSchemaTakes`: drops every key not listed in `allowed_keys` so callers cannot
/// inject internal prepared keys (`similarFindingIds`, `assigneeUserId`, `expectedPlanFingerprint`, ...).
pub fn filter_schema_arguments(
    args: &Map<String, Value>,
    allowed_keys: &[&str],
) -> Map<String, Value> {
    let mut kept = Map::new();
    for (key, value) in args {
        if allowed_keys.contains(&key.as_str()) {
            kept.insert(key.clone(), value.clone());
        }
    }
    kept
}

/// Reads a trimmed non-empty string argument (`ToolArgs.getString`).
pub fn arg_string(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Reads a valid UUID argument (`readIdArgument`).
pub fn arg_uuid(args: &Map<String, Value>, key: &str) -> Option<Uuid> {
    let text = arg_string(args, key)?;
    (text.len() == 36)
        .then(|| Uuid::parse_str(&text).ok())
        .flatten()
}

/// Reads a string array argument (`ToolArgs.getStringArray`).
pub fn arg_string_array(args: &Map<String, Value>, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Reads a numeric argument with default, min, max (`ToolArgs.getNumber`).
pub fn arg_number(
    args: &Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> usize {
    let raw = args
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    match raw {
        Some(v) => {
            let floored = v.floor();
            if floored < min as f64 {
                min
            } else if floored > max as f64 {
                max
            } else {
                floored as usize
            }
        }
        None => default,
    }
}

/// Reads a boolean argument (`ToolArgs.getBoolean`).
pub fn arg_bool(args: &Map<String, Value>, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

// ============================================================================
// Toolbox Gates (`AIToolbox.refuseByGates`, `refuseProductsOffOnServer`)
// ============================================================================

fn is_blocked_from_any(held: &HeldPermissions, group: &[&str]) -> bool {
    group.iter().any(|permission| {
        held.blocked.contains(*permission) || held.blocked_for_some_labels.contains(*permission)
    })
}

fn is_granted_any(held: &HeldPermissions, group: &[&str]) -> bool {
    !group.is_empty()
        && group
            .iter()
            .any(|permission| held.allowed.contains(*permission))
}

fn holds_any_of(held: &HeldPermissions, group: &[&str]) -> bool {
    !is_blocked_from_any(held, group) && is_granted_any(held, group)
}

fn permission_titles(permissions: &[&str]) -> String {
    permissions
        .iter()
        .map(|permission| ou_schema_ir::permission_display_title(permission))
        .collect::<Vec<_>>()
        .join(", ")
}

fn permission_refusal(tool_name: &str, held: &HeldPermissions, required: &[&str]) -> ActionRefusal {
    let refused = format!(
        "Error: the current user does not have permission to use {tool_name}. Answer with the data you already have"
    );
    if required.is_empty() {
        return ActionRefusal::with_reason(
            RefusalReason::Permission,
            format!("{refused}, and tell the user which permission is missing."),
        );
    }
    if !is_granted_any(held, required) {
        return ActionRefusal::with_reason(
            RefusalReason::Permission,
            format!(
                "{refused}, and tell the user which permission is missing. It needs one of these permissions: {}.",
                permission_titles(required)
            ),
        );
    }
    let blocked: Vec<&str> = required
        .iter()
        .copied()
        .filter(|permission| {
            held.blocked.contains(*permission) || held.blocked_for_some_labels.contains(*permission)
        })
        .collect();
    let on_some_labels_only = blocked
        .iter()
        .all(|permission| !held.blocked.contains(*permission));
    ActionRefusal::with_reason(
        RefusalReason::TeamBlock,
        format!(
            "{refused}, and tell the user why: they hold a permission it needs, but a team they belong to blocks {}{}, and a block on any permission this tool accepts refuses it{}.",
            permission_titles(&blocked),
            if on_some_labels_only {
                " on some labels"
            } else {
                ""
            },
            if on_some_labels_only {
                " everywhere"
            } else {
                ""
            },
        ),
    )
}

/// Runs Node's `AIToolbox.refuseByGates` + `refuseProductsOffOnServer`:
/// 1. Request is scoped to `project_id` (`isContextScopedToOneProject`)
/// 2. For mutations, caller is a signed-in person (or root) scoped to `project_id`
/// 3. Caller holds at least one permission of each required group without a team block
///    (`holdsAnyOf` with `labelledBlocksRefuse: true`)
/// 4. Required server products are on (`refuseProductsOffOnServer`).
pub async fn refuse_by_gates(
    ctx: &ActionContext<'_>,
    tool_name: &str,
    is_mutation: bool,
    required_permissions: &[Vec<&'static str>],
    products: &[ProductKey],
) -> Option<ActionRefusal> {
    // 1. Project scope check (`isContextScopedToOneProject`)
    let scoped = if ctx.props.is_root || ctx.props.is_master_admin {
        true
    } else if ctx.props.is_multi_tenant_request {
        false
    } else {
        ctx.props
            .normalized_tenant_id()
            .is_some_and(|tenant| tenant == ctx.project_id.to_string())
    };
    if !scoped {
        return Some(ActionRefusal::with_reason(
            RefusalReason::NotAllowed,
            format!(
                "Error: {tool_name} can only run inside the single project this request is authorized for. Answer with the data you already have."
            ),
        ));
    }

    // 2. Person context check for mutations (`isPersonContext`)
    if is_mutation {
        let has_person = ctx.props.user_id.is_some() && !ctx.props.is_root;
        let same_tenant = ctx
            .props
            .normalized_tenant_id()
            .is_some_and(|tenant| tenant == ctx.project_id.to_string());
        if !(has_person && same_tenant) {
            let msg = if has_person {
                format!(
                    "Error: {tool_name} changes the project, and only runs inside the project the request is for. Answer with the data you already have."
                )
            } else {
                format!(
                    "Error: {tool_name} changes the project, and only runs for a signed-in person who asked for it. Answer with the data you already have."
                )
            };
            return Some(ActionRefusal::with_reason(RefusalReason::NotAllowed, msg));
        }
    }

    // 3. Permission check with `labelledBlocksRefuse: true`
    if !ctx.props.is_root && !ctx.props.is_master_admin {
        let held = RbacEngine::held_permissions_for(ctx.props, Some(&ctx.project_id.to_string()));
        if let Some(missing) = required_permissions
            .iter()
            .find(|group| !holds_any_of(&held, group))
        {
            return Some(permission_refusal(tool_name, &held, missing));
        }
    }

    // 4. Server product switches (`refuseProductsOffOnServer`)
    for &product in products {
        if let Err(PlatformError::Thrown { message, .. }) =
            ctx.state.assert_product_is_on(product).await
        {
            return Some(ActionRefusal::with_reason(
                RefusalReason::ProductOff,
                format!(
                    "Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."
                ),
            ));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_filtering_drops_prepared_keys() {
        let mut args = Map::new();
        args.insert("dataStoreFindingId".to_string(), json!("f1"));
        args.insert("decision".to_string(), json!("confirm"));
        args.insert("similarFindingIds".to_string(), json!(["injected"]));
        args.insert("expectedPlanFingerprint".to_string(), json!("forged"));

        let kept = filter_schema_arguments(
            &args,
            &["dataStoreFindingId", "decision", "reason", "alsoSimilar"],
        );
        assert_eq!(kept.len(), 2);
        assert_eq!(kept.get("dataStoreFindingId"), Some(&json!("f1")));
        assert!(!kept.contains_key("similarFindingIds"));
        assert!(!kept.contains_key("expectedPlanFingerprint"));
    }

    #[test]
    fn describe_outcome_rewrites_nothing_proposed_prefix() {
        assert_eq!(
            describe_outcome("Nothing proposed: pick a store."),
            "Nothing was set up: pick a store."
        );
        assert_eq!(describe_outcome("Already accepted."), "Already accepted.");
    }
}
