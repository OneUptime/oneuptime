//! Toolbox gates, permission lists, schema filtering and error mapping for Data Security's
//! Ask AI actions (Node's `Toolbox/Index.ts`, `Toolbox/SetupActionRunner.ts`, and
//! `DataSecurity/DataSecurityButtonPermissions.ts` at `9d77202ce4e`).

use super::words::CitationTarget;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use ou_ai::setup_actions::words::Sentence;
use ou_db_pg::rbac::{HeldPermissions, RbacEngine};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

// ============================================================================
// Permission Lists (`DataSecurityButtonPermissions.ts` + table create/update/delete)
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

/// Changes a store: Scan Now, Check Now, response actions (`DATA_SECURITY_OPERATE_PERMISSIONS`).
pub const DATA_SECURITY_OPERATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
];

/// Creates a scrub rule of any signal (`DATA_SECURITY_SCRUB_PERMISSIONS`).
pub const DATA_SECURITY_SCRUB_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "CreateProjectMetricPipelineRule",
];

/// Changes a Data Security issue (`DATA_SECURITY_ISSUE_PERMISSIONS`).
pub const DATA_SECURITY_ISSUE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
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

/// Updates `DataStoreFinding` (`DATA_SECURITY_APPLY_TO_SIMILAR_PERMISSIONS`).
pub const DATA_SECURITY_FINDING_UPDATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStoreFinding",
];

/// Union of `DataStoreOwnerUser` and `DataStoreOwnerTeam` create & delete permissions
/// (`SET_OWNERS_PERMISSIONS` in `DataSecurityStoreActionTools.ts`).
pub const DATA_SECURITY_SET_OWNERS_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "CreateDataStoreOwnerUser",
    "DeleteDataStoreOwnerUser",
    "CreateDataStoreOwnerTeam",
    "DeleteDataStoreOwnerTeam",
];

/// Union of `DataSecurityResidencyRule`, `DataStoreOwnerRule`, and `DataStoreLabelRule` create
/// permissions (`SAVE_RULE_PERMISSIONS` in `DataSecurityRuleTools.ts`).
pub const DATA_SECURITY_SAVE_RULE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "CreateDataSecurityResidencyRule",
    "CreateDataStoreOwnerRule",
    "CreateDataStoreLabelRule",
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

impl ActionContext<'_> {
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

/// Card effects (`AIActionEffects`).
#[derive(Debug, Clone, Default)]
pub struct ActionEffects {
    pub changes: Vec<Sentence>,
    pub stops_working: Vec<Sentence>,
    pub costs: Vec<Sentence>,
    pub asks_because: Option<Sentence>,
}

/// Prepared mutation state (`PreparedMutation`).
#[derive(Debug, Clone)]
pub struct PreparedAction {
    pub arguments: Map<String, Value>,
    pub title: Option<Sentence>,
    pub description: Vec<Sentence>,
    pub effects: Option<ActionEffects>,
    pub button_page: Option<CitationTarget>,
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
    pub citation_target: Option<CitationTarget>,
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

/// `asksWhenItsCardSaysSo`: asks in every mode when `always`, when prepare returned no effects,
/// or when `effects.asks_because` is present.
pub fn asks_when_its_card_says_so(always: bool, prepared: Option<&PreparedAction>) -> bool {
    if always {
        return true;
    }
    match prepared.and_then(|p| p.effects.as_ref()) {
        None => true,
        Some(effects) => effects.asks_because.is_some(),
    }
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
/// 3. Caller holds at least one required permission without a team block (`holdsAnyOf` with
///    `labelledBlocksRefuse: true`)
/// 4. Required server products are on (`refuseProductsOffOnServer`).
pub async fn refuse_by_gates(
    ctx: &ActionContext<'_>,
    tool_name: &str,
    is_mutation: bool,
    required_permissions: &[&str],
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
    if !required_permissions.is_empty() && !ctx.props.is_root && !ctx.props.is_master_admin {
        let held = RbacEngine::held_permissions_for(ctx.props, Some(&ctx.project_id.to_string()));
        if !holds_any_of(&held, required_permissions) {
            return Some(permission_refusal(tool_name, &held, required_permissions));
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
