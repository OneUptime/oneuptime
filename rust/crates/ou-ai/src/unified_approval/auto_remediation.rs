//! Fixes OneUptime AI proposed, waiting for a person to approve them
//! (`AutoRemediationApprovalAdapter`): listed from `AutoRemediationSuggestion` as the caller may
//! read it, approved through the fix's own two-approval rule and run as the AI card runs it
//! ([`approve_and_execute_suggestion_pg`]), dismissed with a compare-and-set write.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{DatabaseRequestType, PgService};
use ou_markdown::escape::escape_markdown_inline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::ApprovalError;
use super::{
    row_text, row_time, subject_type, truncate_text, ApprovalContext, ApprovalSource,
    UnifiedApprovalDecisionAction, UnifiedApprovalDecisionRequest, UnifiedApprovalDecisionResult,
    UnifiedApprovalEngine, UnifiedApprovalItem, UnifiedApprovalRiskLevel, UnifiedApprovalStatus,
    PREVIEW_MAX_LENGTH,
};
use crate::auto_remediation::approval::{Approver, Person};
use crate::code_webhooks::ProductNameSource;
use crate::remediation::{
    approve_and_execute_suggestion_pg, command_plan_is_risky, compute_approval_step,
    compute_remediation_plan_fingerprint, determine_approvals_needed, is_valid_plan_fingerprint,
    post_remediation_feed_with_feeds, record_feeds_for_remediation, resolve_product_name,
};
use crate::AiError;

/// The model the suggestions are read as.
const TABLE: &str = "AutoRemediationSuggestion";

/// Who may approve or dismiss a fix: who may start runbook executions
/// (`RUNBOOK_EXECUTE_PERMISSIONS`, RunbookExecution's create list).
pub(super) const RUNBOOK_RUN_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// Why the inbox offers a fix no Approve (`AutoRemediationApprovalAdapter.normalizeSuggestion`).
pub(super) const FIX_APPROVAL_MISSING_PERMISSION_MESSAGE: &str =
    "You do not have permission to execute runbooks or approve fixes in this project.";
/// A refused approval (`RUNBOOK_RUN_REFUSED_MESSAGE`).
pub(super) const RUNBOOK_RUN_REFUSED_MESSAGE: &str =
    "You do not have permission to start runbook executions in this project.";
/// A refused dismissal (`FIX_DISMISS_REFUSED_MESSAGE`).
pub(super) const FIX_DISMISS_REFUSED_MESSAGE: &str = "You do not have permission to dismiss this fix. Dismissing a fix needs the same permission as approving one: starting runbook executions in this project.";

/// What a refused approval of a fix for a private record says it was (`APPROVE_FIX_ACTION`).
const APPROVE_FIX_ACTION: &str = "approve this fix";
/// What a refused dismissal of a fix for a private record says it was (`DISMISS_FIX_ACTION`).
const DISMISS_FIX_ACTION: &str = "dismiss this fix";

/// The columns a suggestion is read with (`SUGGESTION_SELECT`).
const SELECT: [&str; 16] = [
    "_id",
    "projectId",
    "status",
    "suggestionType",
    "ruleNameSnapshot",
    "runbookId",
    "runbookNameSnapshot",
    "incidentId",
    "alertId",
    "commandPlan",
    "mcpToolCallPlan",
    "rationaleMarkdown",
    "firstApprovedByUserId",
    "firstApprovedAt",
    "firstApprovedPlanFingerprint",
    "createdAt",
];

/// Fixes waiting for approval, on PostgreSQL.
#[derive(Debug, Clone)]
pub struct AutoRemediationApprovals {
    pool: PgPool,
    service: Arc<PgService>,
    products: Option<ServerProducts>,
    workspace_messaging: Option<Arc<dyn WorkspaceMessaging>>,
    dashboard_url: Option<String>,
    product_name: Option<Arc<dyn ProductNameSource>>,
}

impl AutoRemediationApprovals {
    /// Reads suggestions through `service`, as the caller may read them, and writes decisions
    /// to `pool`.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service,
            products: None,
            workspace_messaging: None,
            dashboard_url: None,
            product_name: None,
        }
    }

    /// Refuses a decision on a fix of an incident or alert while its product is switched off on
    /// this server (`RemediationFixProducts.assertMayActOn`).
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    /// Refreshes kept Slack/Teams messages of a fix in place when it is approved or dismissed
    /// (`#15545`).
    #[must_use]
    pub fn with_workspace_messaging(
        mut self,
        messaging: Arc<dyn WorkspaceMessaging>,
        dashboard_url: Option<String>,
    ) -> Self {
        self.workspace_messaging = Some(messaging);
        self.dashboard_url = dashboard_url;
        self
    }

    /// Attaches the Enterprise product branding name source used when refreshing kept
    /// Slack/Teams approval messages.
    #[must_use]
    pub fn with_product_name(mut self, product_name: Arc<dyn ProductNameSource>) -> Self {
        self.product_name = Some(product_name);
        self
    }

    fn can_read(context: &ApprovalContext) -> bool {
        context.holds_table_permission(TABLE, DatabaseRequestType::Read)
    }

    fn can_execute(context: &ApprovalContext) -> bool {
        context.holds_any(RUNBOOK_RUN_PERMISSIONS)
    }

    async fn read_rows(
        &self,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<Map<String, Value>>, ApprovalError> {
        let table = ou_db_pg::find_table(TABLE)
            .ok_or_else(|| AiError::Internal(format!("{TABLE} is not a known table")))?;
        let select: Map<String, Value> = SELECT
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let mut sort = Map::new();
        sort.insert("createdAt".to_string(), json!("DESC"));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                &context.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// Whether the project asks two people to approve a riskier fix (`readTwoApprovalsRule`).
    /// Propagates PostgreSQL errors instead of silently returning `false` (`#16119`).
    async fn two_approvals_rule(&self, project_id: &str) -> Result<bool, ApprovalError> {
        let project_uuid = Uuid::parse_str(project_id)
            .map_err(|_| ApprovalError::bad_data("Invalid projectId"))?;
        let flag = sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "requireTwoApprovalsForRiskierFixes" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| {
            AiError::Internal(format!(
                "Could not read project two-approval policy: {error}"
            ))
        })?
        .flatten()
        .unwrap_or(false);
        Ok(flag)
    }

    /// A fix decided only while the product of its incident or alert is on, and approved only
    /// while Runbooks is when it runs a runbook (`RemediationFixProducts.assertMayActOn`).
    async fn assert_products_are_on(
        &self,
        row: &Map<String, Value>,
        action: UnifiedApprovalDecisionAction,
    ) -> Result<(), ApprovalError> {
        let Some(products) = &self.products else {
            return Ok(());
        };
        if row_text(row, "incidentId").is_some() {
            products.assert_product_is_on(ProductKey::Incidents).await?;
        } else if row_text(row, "alertId").is_some() {
            products.assert_product_is_on(ProductKey::Alerts).await?;
        }
        let runs_a_runbook = row_text(row, "suggestionType")
            .is_none_or(|suggestion_type| suggestion_type == "Runbook");
        if action == UnifiedApprovalDecisionAction::Approve && runs_a_runbook {
            products.assert_product_is_on(ProductKey::Runbooks).await?;
        }
        Ok(())
    }

    /// A fix for a private incident or alert, decided only through the teams that own it
    /// (`assertReachesFixSubject`).
    async fn assert_reaches_fix_subject(
        &self,
        context: &ApprovalContext,
        row: &Map<String, Value>,
        action: &str,
    ) -> Result<(), ApprovalError> {
        let subject = row_text(row, "incidentId")
            .map(|id| ("Incident", id))
            .or_else(|| row_text(row, "alertId").map(|id| ("Alert", id)));
        let Some((table, id)) = subject else {
            return Ok(());
        };
        let Ok(record_id) = Uuid::parse_str(&id) else {
            return Ok(());
        };
        let reached = super::reaches_private_record(
            &self.service,
            context,
            table,
            record_id,
            &[DatabaseRequestType::Create],
        )
        .await?;
        if reached {
            Ok(())
        } else {
            Err(ApprovalError::not_authorized(
                super::private_record_refusal(action, table),
            ))
        }
    }

    async fn find_row(
        &self,
        context: &ApprovalContext,
        suggestion_id: &str,
    ) -> Result<Option<Map<String, Value>>, ApprovalError> {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(suggestion_id));
        query.insert("projectId".to_string(), json!(context.project_id));
        Ok(self.read_rows(context, query, 1).await?.into_iter().next())
    }

    async fn dismiss(
        &self,
        context: &ApprovalContext,
        suggestion_id: Uuid,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if !Self::can_execute(context) {
            return Err(ApprovalError::not_authorized(FIX_DISMISS_REFUSED_MESSAGE));
        }
        let row = self
            .find_row(context, &suggestion_id.to_string())
            .await?
            .ok_or_else(|| ApprovalError::not_found(super::APPROVAL_NOT_FOUND_MESSAGE))?;
        self.assert_reaches_fix_subject(context, &row, DISMISS_FIX_ACTION)
            .await?;
        self.assert_products_are_on(&row, UnifiedApprovalDecisionAction::Dismiss)
            .await?;
        let project_uuid = Uuid::parse_str(&context.project_id)
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        let user_uuid = Uuid::parse_str(&context.user_id).ok();
        let now = Utc::now();
        // Suggested, or still Planning: atomic CAS dismissal cancels the proposal cleanly (`#16119`).
        match dismiss_suggestion_cas_pg(&self.pool, project_uuid, suggestion_id, user_uuid, now)
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?
        {
            Ok(()) => {}
            Err(current_status) => {
                return Err(ApprovalError::bad_data(format!(
                    "Only suggested or planning remediations can be dismissed — this one is {}.",
                    current_status.unwrap_or_default()
                )));
            }
        }
        let uuid_of = |key: &str| row_text(&row, key).and_then(|id| Uuid::parse_str(&id).ok());
        let feeds = record_feeds_for_remediation(
            self.dashboard_url.as_deref(),
            self.workspace_messaging.as_ref(),
        );
        let _ = post_remediation_feed_with_feeds(
            &self.pool,
            &feeds,
            project_uuid,
            uuid_of("incidentId"),
            uuid_of("alertId"),
            None,
            &dismissal_markdown(&row, request.from.as_deref()),
            now,
        )
        .await;
        if let Some(messaging) = self.workspace_messaging.as_deref() {
            let product_name = resolve_product_name(self.product_name.as_ref()).await;
            crate::auto_remediation::chat_message::refresh_kept_messages(
                &self.pool,
                messaging,
                self.dashboard_url.as_deref(),
                &product_name,
                project_uuid,
                suggestion_id,
            )
            .await;
        }
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::AutoRemediation,
            &suggestion_id.to_string(),
            request,
            context,
            UnifiedApprovalStatus::Dismissed,
            "Auto-remediation suggestion dismissed.",
        );
        result.received_approvals = current.received_approvals;
        result.required_approvals = current.required_approvals.max(1);
        result.engine_result = Some(json!({
            "suggestionId": suggestion_id.to_string(),
            "status": "Dismissed",
        }));
        Ok(result)
    }

    async fn approve(
        &self,
        context: &ApprovalContext,
        suggestion_id: Uuid,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if !Self::can_execute(context) {
            return Err(ApprovalError::not_authorized(RUNBOOK_RUN_REFUSED_MESSAGE));
        }
        let row = self
            .find_row(context, &suggestion_id.to_string())
            .await?
            .ok_or_else(|| ApprovalError::not_found(super::APPROVAL_NOT_FOUND_MESSAGE))?;
        self.assert_reaches_fix_subject(context, &row, APPROVE_FIX_ACTION)
            .await?;
        self.assert_products_are_on(&row, UnifiedApprovalDecisionAction::Approve)
            .await?;
        let project_uuid = Uuid::parse_str(&context.project_id)
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        // The person's own permissions decide what the fix may change, as on the fix's card.
        let approver = Approver::Person(Person {
            service: &self.service,
            props: &context.props,
        });
        let outcome = approve_and_execute_suggestion_pg(
            &self.pool,
            project_uuid,
            suggestion_id,
            approver,
            request.plan_fingerprint.as_deref(),
            request.expected_approval_step.as_deref(),
            approval_source(request.from.as_deref()),
        )
        .await
        .map_err(|(code, message)| match code {
            http::StatusCode::NOT_FOUND => AiError::NotFound(message),
            http::StatusCode::FORBIDDEN => AiError::Forbidden(message),
            http::StatusCode::CONFLICT => AiError::Conflict(message),
            http::StatusCode::BAD_REQUEST => AiError::BadData(message),
            _ => AiError::Internal(message),
        })
        .map_err(ApprovalError::from)?;
        if let Some(messaging) = self.workspace_messaging.as_deref() {
            let product_name = resolve_product_name(self.product_name.as_ref()).await;
            crate::auto_remediation::chat_message::refresh_kept_messages(
                &self.pool,
                messaging,
                self.dashboard_url.as_deref(),
                &product_name,
                project_uuid,
                suggestion_id,
            )
            .await;
        }
        let expected_required = current.required_approvals.max(1);
        let waiting = outcome.is_waiting_for_second_approval;
        let required = if waiting {
            expected_required.max(2)
        } else {
            expected_required
        };
        let received = if waiting {
            1
        } else {
            (current.received_approvals + 1).max(required)
        };
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::AutoRemediation,
            &suggestion_id.to_string(),
            request,
            context,
            if waiting {
                UnifiedApprovalStatus::AwaitingSecondApproval
            } else {
                UnifiedApprovalStatus::Approved
            },
            if waiting {
                "First approval recorded. Waiting for a second approver before execution."
            } else {
                "Auto-remediation suggestion approved and execution started."
            },
        );
        result.received_approvals = received;
        result.required_approvals = required;
        result.is_awaiting_more_approvals = waiting;
        result.engine_result = Some(json!({
            "suggestionId": outcome.suggestion_id.to_string(),
            "status": outcome.status,
            "suggestionType": outcome.suggestion_type,
            "isWaitingForSecondApproval": waiting,
            "runbookExecutionId": outcome.runbook_execution_id.map(|id| id.to_string()),
        }));
        Ok(result)
    }
}

/// Where an approval was made, as the suggestion keeps it (`getRemediationApprovalSource`).
fn approval_source(from: Option<&str>) -> &'static str {
    match from {
        Some("Slack") => "Slack",
        Some("MicrosoftTeams") => "MicrosoftTeams",
        _ => "Dashboard",
    }
}

/// " from Slack", when a decision came from a chat (`describeWhere`).
fn describe_where(from: Option<&str>) -> String {
    match from {
        Some("MicrosoftTeams") => " from Microsoft Teams".to_string(),
        Some(chat) => format!(" from {chat}"),
        None => String::new(),
    }
}

/// The commands of a command plan.
fn plan_commands(plan: Option<&Value>) -> Vec<&Value> {
    plan.and_then(|plan| plan.get("commands"))
        .and_then(Value::as_array)
        .map(|commands| commands.iter().collect())
        .unwrap_or_default()
}

/// The calls of an MCP plan in `status`.
fn mcp_calls_in<'a>(plan: Option<&'a Value>, statuses: &[&str]) -> Vec<&'a Value> {
    plan.and_then(|plan| plan.get("calls"))
        .and_then(Value::as_array)
        .map(|calls| {
            calls
                .iter()
                .filter(|call| {
                    call.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|status| statuses.contains(&status))
                        && call
                            .get("toolName")
                            .and_then(Value::as_str)
                            .is_some_and(|name| !name.is_empty())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// "1 command", "3 commands" (`describeCommandCount`).
fn count_of(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Atomically transitions a `Suggested` or `Planning` remediation suggestion to `Dismissed`
/// (`#16119`), shared between `unified_approval::auto_remediation` and
/// `pipelines::insights_remediation`. Returns `Ok(Ok(()))` on success or `Ok(Err(current_status))`
/// when a concurrent transition already moved the suggestion out of `Suggested`/`Planning`.
pub(crate) async fn dismiss_suggestion_cas_pg(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
    dismissed_by_user_id: Option<Uuid>,
    now: chrono::DateTime<Utc>,
) -> Result<Result<(), Option<String>>, sqlx::Error> {
    let dismissed = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "status" = 'Dismissed', "dismissedByUserId" = $1, "dismissedAt" = $2,
               "updatedAt" = $2, "version" = "version" + 1
           WHERE "_id" = $3 AND "projectId" = $4
             AND "status" IN ('Suggested', 'Planning') AND "deletedAt" IS NULL
           RETURNING "status""#,
    )
    .bind(dismissed_by_user_id)
    .bind(now)
    .bind(suggestion_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    if dismissed.is_some() {
        return Ok(Ok(()));
    }
    let current_status: Option<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "AutoRemediationSuggestion"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(Err(current_status))
}

/// What the incident's or alert's feed says of a dismissed fix (`RemediationApproval.dismiss`),
/// shared by unified approval inbox and `/api/ai/auto-remediation/dismiss` (`#16119`).
pub(crate) fn dismissal_markdown_for_fields(
    suggestion_type: &str,
    command_plan: Option<&Value>,
    mcp_plan: Option<&Value>,
    runbook_name_snapshot: Option<&str>,
    from: Option<&str>,
) -> String {
    let command_plan = command_plan.filter(|plan| !plan.is_null());
    let mcp_plan = mcp_plan.filter(|plan| !plan.is_null());
    let is_command_plan = suggestion_type == "CommandPlan";
    let is_mcp = suggestion_type == "McpToolCalls";
    let executed_commands = if is_command_plan {
        plan_commands(command_plan)
            .into_iter()
            .filter(|command| command.get("execution").is_some_and(|run| !run.is_null()))
            .count()
    } else {
        0
    };
    let sent_calls = if is_mcp {
        mcp_calls_in(mcp_plan, &["Running", "Succeeded", "Failed"]).len()
    } else {
        0
    };
    let already = executed_commands + sent_calls;
    let place = describe_where(from);
    if already > 0 && is_mcp {
        format!(
            "⚠️ Dismissed the **auto-remediation suggestion**{place}, but **{} through MCP servers had ALREADY been made.** No further changes will be made and nothing was undone. Review them on the Remediation card.",
            count_of(already, "change", "changes")
        )
    } else if is_mcp {
        format!(
            "⚡ Dismissed the **auto-remediation suggestion**{place}: the fix through MCP servers will not be made."
        )
    } else if already > 0 {
        format!(
            "⚠️ Dismissed the **auto-remediation suggestion**{place}, but **{} had ALREADY run.** No further commands will run and nothing was rolled back automatically. Review the executed commands and their output on the suggestion.",
            count_of(already, "command", "commands")
        )
    } else if is_command_plan {
        format!(
            "⚡ Dismissed the **auto-remediation suggestion**{place}: the AI-composed command plan will not be run."
        )
    } else {
        let runbook = runbook_name_snapshot
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(|| "(not yet picked)".to_string(), escape_markdown_inline);
        format!(
            "⚡ Dismissed the **auto-remediation suggestion**{place}: runbook \"{runbook}\" will not be run."
        )
    }
}

/// What the incident's or alert's feed says of a dismissed fix (`RemediationApproval.dismiss`).
fn dismissal_markdown(row: &Map<String, Value>, from: Option<&str>) -> String {
    let suggestion_type = row_text(row, "suggestionType").unwrap_or_default();
    let runbook_name = row_text(row, "runbookNameSnapshot");
    dismissal_markdown_for_fields(
        &suggestion_type,
        row.get("commandPlan"),
        row.get("mcpToolCallPlan"),
        runbook_name.as_deref(),
        from,
    )
}

/// A suggestion as the inbox shows it (`normalizeSuggestion`).
fn normalize(
    row: &Map<String, Value>,
    two_approvals_rule: bool,
    context: &ApprovalContext,
) -> Option<UnifiedApprovalItem> {
    let suggestion_id = row_text(row, "_id")?;
    let project_id = row_text(row, "projectId").unwrap_or_else(|| context.project_id.clone());
    let suggestion_type = row_text(row, "suggestionType").unwrap_or_else(|| "Runbook".to_string());
    let runbook_id = row_text(row, "runbookId");
    let runbook_name = row_text(row, "runbookNameSnapshot");
    let rule_name = row_text(row, "ruleNameSnapshot");
    let incident_id = row_text(row, "incidentId");
    let alert_id = row_text(row, "alertId");
    let command_plan = row
        .get("commandPlan")
        .filter(|_| suggestion_type == "CommandPlan")
        .filter(|plan| !plan.is_null());
    let mcp_plan = row
        .get("mcpToolCallPlan")
        .filter(|_| suggestion_type == "McpToolCalls")
        .filter(|plan| !plan.is_null());

    let fingerprint = compute_remediation_plan_fingerprint(
        &suggestion_type,
        runbook_id.as_deref(),
        row.get("commandPlan").filter(|plan| !plan.is_null()),
        row.get("mcpToolCallPlan").filter(|plan| !plan.is_null()),
    );
    let required = u32::from(determine_approvals_needed(
        two_approvals_rule,
        &suggestion_type,
        command_plan,
    ));
    let first_approver = row_text(row, "firstApprovedByUserId");
    let first_fingerprint = row_text(row, "firstApprovedPlanFingerprint");
    // A first approval counts only when it was given to the fix as it is now.
    let counted_first = first_approver.clone().filter(|_| {
        first_fingerprint
            .as_deref()
            .is_some_and(|first| is_valid_plan_fingerprint(first) && first == fingerprint)
    });
    let approver_user_ids: Vec<String> = counted_first.into_iter().collect();
    let received = u32::try_from(approver_user_ids.len()).unwrap_or(u32::MAX);
    let step = compute_approval_step(
        u8::try_from(required).unwrap_or(u8::MAX),
        &fingerprint,
        first_approver.as_deref(),
        first_fingerprint.as_deref(),
    );

    let mut risk = UnifiedApprovalRiskLevel::Low;
    let mut title = runbook_name.as_ref().map_or_else(
        || "Approve auto-remediation fix".to_string(),
        |name| format!("Run remediation runbook: {name}"),
    );
    let mut action_preview = None;
    if suggestion_type == "McpToolCalls" {
        risk = UnifiedApprovalRiskLevel::Critical;
        let proposed = mcp_calls_in(mcp_plan, &["Proposed"]);
        title = format!(
            "Approve MCP remediation ({})",
            count_of(proposed.len(), "tool call", "tool calls")
        );
        let tools: Vec<String> = proposed
            .iter()
            .filter_map(|call| {
                let tool = call.get("toolName").and_then(Value::as_str)?;
                let server = call
                    .get("serverNameSnapshot")
                    .and_then(Value::as_str)
                    .filter(|server| !server.is_empty())
                    .unwrap_or("MCP server");
                Some(format!("{server}.{tool}"))
            })
            .collect();
        action_preview = Some(truncate_text(&tools.join(", "), PREVIEW_MAX_LENGTH));
    } else if suggestion_type == "CommandPlan" {
        risk = if command_plan_is_risky(command_plan) {
            UnifiedApprovalRiskLevel::High
        } else {
            UnifiedApprovalRiskLevel::Medium
        };
        let commands = plan_commands(command_plan);
        title = format!(
            "Approve AI command plan ({})",
            count_of(commands.len(), "command", "commands")
        );
        let summary: Vec<&str> = commands
            .iter()
            .take(3)
            .filter_map(|command| command.get("command").and_then(Value::as_str))
            .collect();
        action_preview = Some(truncate_text(&summary.join(" && "), PREVIEW_MAX_LENGTH));
    } else if let Some(name) = &runbook_name {
        action_preview = Some(truncate_text(
            &format!("Start runbook \"{name}\""),
            PREVIEW_MAX_LENGTH,
        ));
    }

    let created_at = row_time(row, "createdAt").unwrap_or(context.now);
    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        &suggestion_id,
        &project_id,
        title.clone(),
        created_at,
    );
    let rationale = row_text(row, "rationaleMarkdown")
        .map(|text| truncate_text(&text, PREVIEW_MAX_LENGTH))
        .filter(|text| !text.is_empty());
    item.summary = rationale.or_else(|| rule_name.clone()).unwrap_or(title);
    item.risk_level = risk;
    item.status = if received > 0 && required > 1 {
        UnifiedApprovalStatus::AwaitingSecondApproval
    } else {
        UnifiedApprovalStatus::Pending
    };
    item.required_approvals = required;
    item.received_approvals = received;
    item.approver_user_ids = approver_user_ids;
    item.plan_fingerprint = Some(fingerprint);
    item.subject_type = Some(
        if incident_id.is_some() {
            subject_type::INCIDENT
        } else if alert_id.is_some() {
            subject_type::ALERT
        } else {
            subject_type::OTHER
        }
        .to_string(),
    );
    item.subject_id = incident_id.clone().or_else(|| alert_id.clone());
    item.subject_name = rule_name;
    item.action_preview = action_preview;
    item.deep_link_path = match (&incident_id, &alert_id) {
        (Some(incident), _) => Some(format!("/dashboard/{project_id}/incidents/{incident}")),
        (None, Some(alert)) => Some(format!("/dashboard/{project_id}/alerts/{alert}")),
        (None, None) => None,
    };
    let mut metadata = Map::new();
    metadata.insert("suggestionType".to_string(), json!(suggestion_type));
    metadata.insert("approvalStep".to_string(), json!(step));
    if let Some(incident) = incident_id {
        metadata.insert("incidentId".to_string(), json!(incident));
    }
    if let Some(alert) = alert_id {
        metadata.insert("alertId".to_string(), json!(alert));
    }
    if let Some(runbook) = runbook_id {
        metadata.insert("runbookId".to_string(), json!(runbook));
    }
    item.metadata = Some(metadata);
    item.set_eligibility(
        context,
        Some(AutoRemediationApprovals::can_execute(context)),
        Some(FIX_APPROVAL_MISSING_PERMISSION_MESSAGE),
    );
    Some(item)
}

#[async_trait]
impl ApprovalSource for AutoRemediationApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::AutoRemediation
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        if !Self::can_read(context) {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(context.project_id));
        query.insert("status".to_string(), json!("Suggested"));
        let rows = self
            .read_rows(context, query, u32::try_from(limit).unwrap_or(u32::MAX))
            .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let two_approvals_rule = self.two_approvals_rule(&context.project_id).await?;
        Ok(rows
            .iter()
            .filter_map(|row| normalize(row, two_approvals_rule, context))
            .collect())
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        if Uuid::parse_str(source_record_id).is_err() || !Self::can_read(context) {
            return Ok(None);
        }
        let Some(row) = self.find_row(context, source_record_id).await? else {
            return Ok(None);
        };
        if row_text(&row, "status").as_deref() != Some("Suggested") {
            return Ok(None);
        }
        let two_approvals_rule = self.two_approvals_rule(&context.project_id).await?;
        Ok(normalize(&row, two_approvals_rule, context))
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        let suggestion_id = Uuid::parse_str(source_record_id).map_err(|_| {
            ApprovalError::bad_data("A valid auto-remediation suggestion ID is required.")
        })?;
        match request.action {
            UnifiedApprovalDecisionAction::Dismiss => {
                self.dismiss(context, suggestion_id, request, current).await
            }
            UnifiedApprovalDecisionAction::Approve => {
                self.approve(context, suggestion_id, request, current).await
            }
        }
    }
}

#[cfg(test)]
#[path = "auto_remediation_coverage_tests.rs"]
mod coverage_tests;
