//! Auto-Remediation execution, plan fingerprinting, two-approver policy,
//! and zero-LLM & AI-assisted rule engine (`AutoRemediationRuleEngineService.ts`)
//! (`#14463` Findings 2, 3, 5).

use crate::auto_remediation::approval::{fix_not_found, Approver};
use crate::auto_remediation::command_access::denied;
use crate::auto_remediation::command_plan::CommandPlan;
use crate::auto_remediation::command_tools::is_evacuation;
use crate::auto_remediation::mcp_plan::{change_count, McpCallPlan, McpCallStatus};
use crate::auto_remediation::runbook_start::{start_runbook, RunbookStart};
use crate::auto_remediation::suggestion::Subject;
use crate::auto_remediation::DEFAULT_PRODUCT_NAME;
use crate::code_webhooks::ProductNameSource;
use crate::AiError;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessaging, WorkspaceRecord};
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::exception::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

static INSTALLED_RECORD_FEEDS: OnceLock<RecordFeeds> = OnceLock::new();

/// Installs the server's process-wide [`RecordFeeds`] (carrying `DashboardUrl` and
/// `WorkspaceMessaging`) so remediation and covered-alert feed writers post to Slack,
/// Microsoft Teams, Mattermost, and Matrix channels (#16411).
pub fn install_record_feeds(feeds: RecordFeeds) -> bool {
    INSTALLED_RECORD_FEEDS.set(feeds).is_ok()
}

/// Returns whether a process-wide [`RecordFeeds`] has been installed via [`install_record_feeds`].
pub fn is_record_feeds_installed() -> bool {
    INSTALLED_RECORD_FEEDS.get().is_some()
}

/// Returns the installed process-wide [`RecordFeeds`], or `RecordFeeds::default()` when none
/// was installed (e.g. in standalone unit tests).
pub fn installed_record_feeds() -> RecordFeeds {
    INSTALLED_RECORD_FEEDS.get().cloned().unwrap_or_default()
}

/// Parses a configured dashboard or public base URL string (e.g.
/// `"https://app.example.com/dashboard"` or `"https://app.example.com"`) into a
/// [`DashboardUrl`], returning `None` when empty or unparseable.
pub(crate) fn dashboard_url_from_str(raw: Option<&str>) -> Option<DashboardUrl> {
    let trimmed = raw?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme();
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let https = scheme.eq_ignore_ascii_case("https");
    let host = parsed.host_str()?;
    let host_with_port = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Some(DashboardUrl::new(https, &host_with_port))
}

/// Builds [`RecordFeeds`] for remediation feed posts using `dashboard_url` when configured,
/// falling back to [`installed_record_feeds`] when `dashboard_url` or `workspace_messaging`
/// is unset.
pub(crate) fn record_feeds_for_remediation(
    dashboard_url: Option<&str>,
    workspace_messaging: Option<&Arc<dyn WorkspaceMessaging>>,
) -> RecordFeeds {
    match (dashboard_url_from_str(dashboard_url), workspace_messaging) {
        (Some(url), Some(messaging)) => RecordFeeds::new(url, Arc::clone(messaging)),
        (None, Some(messaging)) => INSTALLED_RECORD_FEEDS
            .get()
            .cloned()
            .unwrap_or_else(|| RecordFeeds::new(DashboardUrl::default(), Arc::clone(messaging))),
        (_, None) => installed_record_feeds(),
    }
}

/// Resolves the active Enterprise product branding name from `source`, defaulting to
/// [`DEFAULT_PRODUCT_NAME`].
pub(crate) async fn resolve_product_name(source: Option<&Arc<dyn ProductNameSource>>) -> String {
    match source {
        Some(source) => source
            .product_name()
            .await
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| DEFAULT_PRODUCT_NAME.to_owned()),
        None => DEFAULT_PRODUCT_NAME.to_owned(),
    }
}

/// Exact hex length of Node's `REMEDIATION_PLAN_FINGERPRINT_LENGTH`.
pub const REMEDIATION_PLAN_FINGERPRINT_LENGTH: usize = 16;

/// Maximum suggestions created per incident or alert (`MAX_SUGGESTIONS_PER_SUBJECT`).
pub const MAX_SUGGESTIONS_PER_SUBJECT: i64 = 3;

/// Hourly circuit breaker per rule (`MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR`).
pub const MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR: i64 = 3;

/// Default verification window in minutes when a rule specifies none.
pub const DEFAULT_VERIFICATION_WINDOW_MINUTES: i64 = 15;

/// Node's message when `expectedPlanFingerprint` mismatches.
pub const PLAN_CHANGED_MESSAGE: &str = "This fix changed since it was shown to you, so nothing was done. Look at what it runs now before you approve.";

/// Node's message when the same user attempts to be both first and second approver.
pub const ALREADY_APPROVED_FIRST_MESSAGE: &str =
    "You already gave the first approval for this fix. A different team member must give the second approval.";

// ============================================================================
// Plan Fingerprint & Two-Approver Policy
// ============================================================================

/// Validates that `fp` is a 16-character lowercase hex plan fingerprint.
pub fn is_valid_plan_fingerprint(fp: &str) -> bool {
    fp.len() == REMEDIATION_PLAN_FINGERPRINT_LENGTH
        && fp
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Computes Node's 16-hex-character remediation plan fingerprint (`RemediationPlanFingerprint.ts`).
pub fn compute_remediation_plan_fingerprint(
    suggestion_type: &str,
    runbook_id: Option<&str>,
    command_plan: Option<&Value>,
    mcp_tool_call_plan: Option<&Value>,
) -> String {
    let payload = match suggestion_type {
        "CommandPlan" => {
            let cmds: Vec<Value> = command_plan
                .and_then(|p| p.get("commands"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .map(|(idx, c)| {
                            json!({
                                "sequence": c.get("sequence").and_then(Value::as_i64).unwrap_or(i64::try_from(idx + 1).unwrap_or(1)),
                                "stepType": c.get("stepType").and_then(Value::as_str).unwrap_or(""),
                                "runnerId": c.get("runnerId").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
                                "kubernetesClusterId": c.get("kubernetesClusterId").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
                                "resourceType": c.get("resourceType").and_then(Value::as_str).unwrap_or(""),
                                "resourceId": c.get("resourceId").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
                                "command": c.get("command").and_then(Value::as_str).unwrap_or(""),
                                "rollbackCommand": c.get("rollbackCommand").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_else(|| {
                    command_plan
                        .and_then(|p| p.get("command"))
                        .and_then(Value::as_str)
                        .map(|cmd| {
                            vec![json!({
                                "sequence": 1,
                                "stepType": "",
                                "runnerId": "",
                                "kubernetesClusterId": "",
                                "resourceType": "",
                                "resourceId": "",
                                "command": cmd,
                                "rollbackCommand": "",
                            })]
                        })
                        .unwrap_or_default()
                });
            json!({ "type": "CommandPlan", "commands": cmds })
        }
        "McpToolCalls" => {
            let calls: Vec<Value> = mcp_tool_call_plan
                .and_then(|p| p.get("calls").or_else(|| p.get("toolCalls")))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .map(|(idx, c)| {
                            json!({
                                "sequence": c.get("sequence").and_then(Value::as_i64).unwrap_or(i64::try_from(idx + 1).unwrap_or(1)),
                                "serverId": c.get("serverId").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase(),
                                "toolName": c.get("toolName").and_then(Value::as_str).unwrap_or(""),
                                "arguments": c.get("arguments").cloned().unwrap_or(json!({})),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "type": "McpToolCalls", "calls": calls })
        }
        _ => json!({
            "type": "Runbook",
            "runbookId": runbook_id.unwrap_or("").to_ascii_lowercase(),
        }),
    };
    let digest = sha256_hex(&payload.to_string());
    digest
        .chars()
        .take(REMEDIATION_PLAN_FINGERPRINT_LENGTH)
        .collect()
}

/// Returns `true` when `command_plan` contains a riskier write command requiring two approvals
/// (`RemediationApprovalsNeeded.hasRiskierChangeNow`).
pub fn command_plan_is_risky(command_plan: Option<&Value>) -> bool {
    let Some(plan_val) = command_plan else {
        return false;
    };
    if let Some(parsed) = CommandPlan::parse(Some(plan_val)) {
        return parsed
            .commands
            .iter()
            .any(crate::auto_remediation::command_policy::is_riskier_change_now);
    }
    if let Some(cmds) = plan_val.get("commands").and_then(Value::as_array) {
        return cmds.iter().any(|c| {
            c.get("kubectlTier")
                .or_else(|| c.get("resourceCommandTier"))
                .or_else(|| c.get("tier"))
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("RiskyWrite"))
                || c.get("command").and_then(Value::as_str).is_some_and(|cmd| {
                    let lower = cmd.to_ascii_lowercase();
                    lower.contains("delete")
                        || lower.contains("drain")
                        || lower.contains("cordon")
                        || lower.contains("terminate")
                })
        });
    }
    plan_val
        .get("tier")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("RiskyWrite"))
}

/// Computes whether a suggestion requires 1 or 2 approvals (`RemediationApprovalsNeeded.ts`).
pub fn determine_approvals_needed(
    require_two_approvals_for_riskier_fixes: bool,
    suggestion_type: &str,
    command_plan: Option<&Value>,
) -> u8 {
    if !require_two_approvals_for_riskier_fixes {
        return 1;
    }
    if suggestion_type == "McpToolCalls" || command_plan_is_risky(command_plan) {
        2
    } else {
        1
    }
}

/// Encodes the current approval step string (`"only"`, `"first"`, or `"second:<uuid>"`).
pub fn compute_approval_step(
    approvals_needed: u8,
    current_fingerprint: &str,
    first_approved_by_user_id: Option<&str>,
    first_approved_plan_fingerprint: Option<&str>,
) -> String {
    if approvals_needed <= 1 {
        return "only".to_string();
    }
    if let (Some(first_user), Some(first_fp)) =
        (first_approved_by_user_id, first_approved_plan_fingerprint)
    {
        if is_valid_plan_fingerprint(first_fp) && first_fp == current_fingerprint {
            return format!("second:{}", first_user.to_ascii_lowercase());
        }
    }
    "first".to_string()
}

// ============================================================================
// Runbook Execution & Approved Plan Execution on PostgreSQL
// ============================================================================

/// Starts the runbook `runbook_id` of the project ([`start_runbook`]): its run, or why there is
/// none.
pub async fn start_runbook_execution_in_pg(
    pool: &PgPool,
    project_id: Uuid,
    runbook_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    trigger_type: &str,
    triggered_by_user_id: Option<Uuid>,
) -> Result<Uuid, String> {
    let start = RunbookStart {
        project_id,
        runbook_id,
        incident_id,
        alert_id,
        trigger_type,
        trigger_details: Map::new(),
        triggered_by_user_id,
        inputs: Map::new(),
    };
    match start_runbook(pool, None, start, Utc::now()).await {
        Ok(Ok(started)) => Ok(started.execution_id),
        Ok(Err(refusal)) => Err(refusal.to_string()),
        Err(error) => Err(format!("The runbook could not be started: {error}")),
    }
}

/// Puts a job on the server's durable queue, where its workers take it from. A job whose
/// `idempotency_key` is still queued or running is not added again.
pub async fn enqueue_ou_job(
    pool: &PgPool,
    queue: &str,
    idempotency_key: &str,
    payload: Value,
) -> Result<(), String> {
    let mut job = EnqueueJob::new(queue, payload);
    job.idempotency_key = Some(idempotency_key.to_string());
    job.max_attempts = 1;
    enqueue_job(pool, &job).await
}

/// Puts `job` on the server's durable queue. A database whose workers have not started yet gets
/// the queue's tables first.
pub(crate) async fn enqueue_job(pool: &PgPool, job: &EnqueueJob) -> Result<(), String> {
    let jobs = PgJobQueue::new(pool.clone());
    if jobs.enqueue(job).await.is_ok() {
        return Ok(());
    }
    jobs.ensure_schema()
        .await
        .map_err(|error| format!("could not prepare the job queue: {error}"))?;
    jobs.enqueue(job)
        .await
        .map(|_| ())
        .map_err(|error| format!("could not add a job to the {} queue: {error}", job.queue))
}

/// Result of approving and dispatching an `AutoRemediationSuggestion` in PostgreSQL.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveSuggestionOutcome {
    /// Suggestion UUID.
    pub suggestion_id: Uuid,
    /// Resulting status (`"Suggested"` if waiting for 2nd approval, else `"Approved"`).
    pub status: String,
    /// Suggestion type (`"Runbook"`, `"CommandPlan"`, `"McpToolCalls"`).
    pub suggestion_type: String,
    /// True when this was the 1st of 2 required approvals.
    pub is_waiting_for_second_approval: bool,
    /// Created `RunbookExecution` UUID (for `Runbook` suggestions).
    pub runbook_execution_id: Option<Uuid>,
}

/// Approves an existing `AutoRemediationSuggestion` in PostgreSQL with full Node parity:
/// - Never creates a stray row; returns `Err` if missing or not `'Suggested'`.
/// - Holds the approval to what `approver` may do ([`crate::auto_remediation::approval`]).
/// - Validates `expectedPlanFingerprint`, `expectedApprovalStep`, and 2-approver rules.
/// - Sets `verificationStatus = 'Pending'` and `verificationDeadlineAt`.
/// - Actually executes the fix: starts `RunbookExecution` + `ou_jobs` for `Runbook`, or
///   queues the run of a `CommandPlan`, whose commands run one after the other.
#[allow(clippy::too_many_arguments)]
pub async fn approve_and_execute_suggestion_pg(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
    approver: Approver<'_>,
    expected_plan_fingerprint: Option<&str>,
    expected_approval_step: Option<&str>,
    approved_from: &str,
) -> Result<ApproveSuggestionOutcome, (http::StatusCode, String)> {
    let approver_user_id = approver.user_id().map_err(refused)?;
    let row = sqlx::query(
        r#"SELECT s."_id", s."projectId", s."version", s."status", s."suggestionType",
                  s."incidentId", s."alertId", s."runbookId", s."runbookNameSnapshot",
                  s."aiRunId", s."commandPlan", s."mcpToolCallPlan",
                  s."verificationWindowMinutes",
                  s."firstApprovedByUserId", s."firstApprovedPlanFingerprint",
                  COALESCE(p."enableAi", TRUE) AS "enableAi",
                  COALESCE(p."requireTwoApprovalsForRiskierFixes", FALSE) AS "requireTwoApprovals"
           FROM "AutoRemediationSuggestion" s
           INNER JOIN "Project" p ON p."_id" = s."projectId" AND p."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."deletedAt" IS NULL"#,
    )
    .bind(suggestion_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let row = row.filter(|row| row.try_get("projectId").ok() == Some(project_id));
    let Some(row) = row else {
        return Err((
            http::StatusCode::NOT_FOUND,
            fix_not_found(&suggestion_id.to_string()),
        ));
    };
    let incident_id: Option<Uuid> = row.try_get("incidentId").ok().flatten();
    let alert_id: Option<Uuid> = row.try_get("alertId").ok().flatten();
    let subject = incident_id
        .map(Subject::Incident)
        .or_else(|| alert_id.map(Subject::Alert));
    approver
        .assert_may_approve(project_id, suggestion_id, subject)
        .await
        .map_err(refused)?;

    let enable_ai: bool = row.try_get("enableAi").unwrap_or(true);
    if !enable_ai {
        return Err((
            http::StatusCode::BAD_REQUEST,
            "OneUptime AI is disabled for this project.".to_string(),
        ));
    }

    let status: String = row.try_get("status").unwrap_or_default();
    if status != "Suggested" {
        return Err((
            http::StatusCode::BAD_REQUEST,
            format!(
                "Only suggestions in 'Suggested' status can be approved (current status: '{status}')."
            ),
        ));
    }

    let version: i32 = row.try_get("version").unwrap_or(1);
    let suggestion_type: String = row
        .try_get::<Option<String>, _>("suggestionType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Runbook".to_string());
    let runbook_id: Option<Uuid> = row.try_get("runbookId").ok().flatten();
    let ai_run_id: Option<Uuid> = row.try_get("aiRunId").ok().flatten();
    let command_plan: Option<Value> = row.try_get("commandPlan").ok().flatten();
    let mcp_plan: Option<Value> = row.try_get("mcpToolCallPlan").ok().flatten();
    let window_mins: i64 = row
        .try_get::<Option<i32>, _>("verificationWindowMinutes")
        .ok()
        .flatten()
        .map(i64::from)
        .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES)
        .max(1);
    let require_two: bool = row.try_get("requireTwoApprovals").unwrap_or(false);
    let first_approver: Option<Uuid> = row.try_get("firstApprovedByUserId").ok().flatten();
    let first_fp: Option<String> = row.try_get("firstApprovedPlanFingerprint").ok().flatten();

    let runbook_id_str = runbook_id.map(|u| u.to_string());
    let current_fp = compute_remediation_plan_fingerprint(
        &suggestion_type,
        runbook_id_str.as_deref(),
        command_plan.as_ref(),
        mcp_plan.as_ref(),
    );

    if let Some(expected_fp) = expected_plan_fingerprint {
        if !is_valid_plan_fingerprint(expected_fp) || expected_fp != current_fp {
            return Err((http::StatusCode::CONFLICT, PLAN_CHANGED_MESSAGE.to_string()));
        }
    }

    if suggestion_type == "CommandPlan" {
        if let Some(reason) = refusal_of_plan(command_plan.as_ref()) {
            return Err((http::StatusCode::FORBIDDEN, reason));
        }
        // Its commands run as OneUptime: here is where the person's own permissions count.
        if let Some(plan) = CommandPlan::parse(command_plan.as_ref()) {
            approver
                .assert_may_change_what(project_id, &plan)
                .await
                .map_err(refused)?;
        }
    }
    match suggestion_type.as_str() {
        "Runbook" => {
            let Some(runbook) = runbook_id else {
                return Err((
                    http::StatusCode::BAD_REQUEST,
                    "This suggestion has no runbook to start.".to_string(),
                ));
            };
            approver
                .assert_may_run(project_id, runbook)
                .await
                .map_err(refused)?;
        }
        "McpToolCalls" => {
            if let Some(refusal) = refusal_of_mcp_changes(pool, project_id, mcp_plan.as_ref())
                .await
                .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            {
                return Err((http::StatusCode::BAD_REQUEST, refusal));
            }
        }
        _ => {}
    }

    let approvals_needed =
        determine_approvals_needed(require_two, &suggestion_type, command_plan.as_ref());
    let first_approver_str = first_approver.map(|u| u.to_string());
    let current_step = compute_approval_step(
        approvals_needed,
        &current_fp,
        first_approver_str.as_deref(),
        first_fp.as_deref(),
    );

    if let Some(expected_step) = expected_approval_step {
        if !expected_step.eq_ignore_ascii_case(&current_step) {
            return Err((
                http::StatusCode::CONFLICT,
                format!(
                    "Approval step changed from '{expected_step}' to '{current_step}'. Refresh before approving."
                ),
            ));
        }
    }

    let now = Utc::now();

    // Case 1: 1st of 2 required approvals.
    if current_step == "first" {
        return record_first_approval_in_pg(
            pool,
            suggestion_id,
            version,
            approver_user_id,
            approved_from,
            &current_fp,
            suggestion_type,
            now,
        )
        .await;
    }

    // Case 2: 2nd of 2 required approvals, or single approval path.
    let deadline_at = now + ChronoDuration::minutes(window_mins);
    record_final_approval_in_pg(
        pool,
        suggestion_id,
        version,
        &current_step,
        approver_user_id,
        first_approver,
        approved_from,
        &current_fp,
        now,
        deadline_at,
    )
    .await?;

    dispatch_approved_remediation_execution(
        pool,
        project_id,
        suggestion_id,
        &suggestion_type,
        runbook_id,
        incident_id,
        alert_id,
        ai_run_id,
        approver_user_id,
        mcp_plan.as_ref(),
        approved_from,
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn record_first_approval_in_pg(
    pool: &PgPool,
    suggestion_id: Uuid,
    version: i32,
    approver_user_id: Option<Uuid>,
    approved_from: &str,
    current_fp: &str,
    suggestion_type: String,
    now: DateTime<Utc>,
) -> Result<ApproveSuggestionOutcome, (http::StatusCode, String)> {
    let Some(user_id) = approver_user_id else {
        return Err((
            http::StatusCode::BAD_REQUEST,
            "An authenticated user is required for two-person approval.".to_string(),
        ));
    };
    let res = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "firstApprovedByUserId" = $1,
               "firstApprovedAt" = $2,
               "firstApprovedFrom" = $3,
               "firstApprovedPlanFingerprint" = $4,
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $5
             AND "status" = 'Suggested'
             AND "version" = $6
             AND ("firstApprovedByUserId" IS NULL OR "firstApprovedPlanFingerprint" IS DISTINCT FROM $4)
             AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .bind(now)
    .bind(approved_from)
    .bind(current_fp)
    .bind(suggestion_id)
    .bind(version)
    .execute(pool)
    .await
    .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    if res.rows_affected() == 0 {
        return Err((
            http::StatusCode::CONFLICT,
            "Suggestion changed concurrently while recording first approval.".to_string(),
        ));
    }

    Ok(ApproveSuggestionOutcome {
        suggestion_id,
        status: "Suggested".to_string(),
        suggestion_type,
        is_waiting_for_second_approval: true,
        runbook_execution_id: None,
    })
}

#[allow(clippy::too_many_arguments)]
async fn record_final_approval_in_pg(
    pool: &PgPool,
    suggestion_id: Uuid,
    version: i32,
    current_step: &str,
    approver_user_id: Option<Uuid>,
    first_approver: Option<Uuid>,
    approved_from: &str,
    current_fp: &str,
    now: DateTime<Utc>,
    deadline_at: DateTime<Utc>,
) -> Result<(), (http::StatusCode, String)> {
    if current_step.starts_with("second:") {
        let Some(user_id) = approver_user_id else {
            return Err((
                http::StatusCode::BAD_REQUEST,
                "An authenticated user is required for the second approval.".to_string(),
            ));
        };
        let Some(first_id) = first_approver else {
            return Err((
                http::StatusCode::CONFLICT,
                "First approval is no longer present.".to_string(),
            ));
        };
        if user_id == first_id {
            return Err((
                http::StatusCode::BAD_REQUEST,
                ALREADY_APPROVED_FIRST_MESSAGE.to_string(),
            ));
        }
        let res = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = 'Approved',
                   "approvedByUserId" = $1,
                   "approvedAt" = $2,
                   "approvedFrom" = $3,
                   "verificationStatus" = 'Pending',
                   "verificationDeadlineAt" = $4,
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $5
                 AND "status" = 'Suggested'
                 AND "version" = $6
                 AND "firstApprovedByUserId" = $7
                 AND "firstApprovedPlanFingerprint" = $8
                 AND "firstApprovedByUserId" <> $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .bind(now)
        .bind(approved_from)
        .bind(deadline_at)
        .bind(suggestion_id)
        .bind(version)
        .bind(first_id)
        .bind(current_fp)
        .execute(pool)
        .await
        .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if res.rows_affected() == 0 {
            return Err((
                http::StatusCode::CONFLICT,
                "Suggestion changed concurrently during second approval.".to_string(),
            ));
        }
    } else {
        let res = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = 'Approved',
                   "approvedByUserId" = $1,
                   "approvedAt" = $2,
                   "approvedFrom" = $3,
                   "verificationStatus" = 'Pending',
                   "verificationDeadlineAt" = $4,
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $5
                 AND "status" = 'Suggested'
                 AND "version" = $6
                 AND "deletedAt" IS NULL"#,
        )
        .bind(approver_user_id)
        .bind(now)
        .bind(approved_from)
        .bind(deadline_at)
        .bind(suggestion_id)
        .bind(version)
        .execute(pool)
        .await
        .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if res.rows_affected() == 0 {
            return Err((
                http::StatusCode::CONFLICT,
                "Suggestion was already approved or modified concurrently.".to_string(),
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_approved_remediation_execution(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
    suggestion_type: &str,
    runbook_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    approver_user_id: Option<Uuid>,
    mcp_plan: Option<&Value>,
    approved_from: &str,
    now: DateTime<Utc>,
) -> Result<ApproveSuggestionOutcome, (http::StatusCode, String)> {
    let mut runbook_execution_id = None;

    match suggestion_type {
        "Runbook" => {
            if let Some(rb_id) = runbook_id {
                let started = start_runbook_execution_in_pg(
                    pool,
                    project_id,
                    rb_id,
                    incident_id,
                    alert_id,
                    "AutoRemediation",
                    approver_user_id,
                )
                .await;
                let exec_id = match started {
                    Ok(exec_id) => exec_id,
                    Err(reason) => {
                        give_approval_back(pool, suggestion_id).await;
                        return Err((
                            http::StatusCode::BAD_REQUEST,
                            format!("The proposed runbook could not be started, so nothing was approved. {reason}"),
                        ));
                    }
                };
                if let Err(err) = sqlx::query(
                    r#"UPDATE "AutoRemediationSuggestion"
                       SET "runbookExecutionId" = $1, "updatedAt" = NOW()
                       WHERE "_id" = $2"#,
                )
                .bind(exec_id)
                .bind(suggestion_id)
                .execute(pool)
                .await
                {
                    // The runbook is already running at this point — match Node's
                    // RemediationApproval.ts: best-effort persist, never silently dropped.
                    tracing::error!(
                        %project_id,
                        %suggestion_id,
                        runbook_execution_id = %exec_id,
                        "AutoRemediationAPI: failed to persist runbookExecutionId after approve: {err}"
                    );
                }
                runbook_execution_id = Some(exec_id);
            }
        }
        "CommandPlan" | "McpToolCalls" => {
            // Its commands, or its changes through MCP servers, are made one after the other,
            // which takes minutes: the workers do it.
            enqueue_ou_job(
                pool,
                "Worker",
                &format!("{RUN_APPROVED_PLAN_JOB}:{suggestion_id}"),
                json!({
                    "jobName": RUN_APPROVED_PLAN_JOB,
                    "data": { "suggestionId": suggestion_id.to_string() },
                }),
            )
            .await
            .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e))?;
        }
        _ => {}
    }

    let approved_what = if suggestion_type == "McpToolCalls" {
        let proposed = McpCallPlan::parse(mcp_plan).map_or(0, |plan| {
            plan.calls
                .iter()
                .filter(|call| call.status == McpCallStatus::Proposed)
                .count()
        });
        format!(
            "⚡ Approved the **fix through MCP servers**{} ({}). The changes are being made; verification will watch the monitors for recovery.",
            approved_where(approved_from),
            change_count(proposed)
        )
    } else {
        format!("**Auto-remediation approved & started** ({suggestion_type}).")
    };
    post_remediation_feed(
        pool,
        project_id,
        incident_id,
        alert_id,
        ai_run_id,
        &approved_what,
        now,
    )
    .await;

    Ok(ApproveSuggestionOutcome {
        suggestion_id,
        status: "Approved".to_string(),
        suggestion_type: suggestion_type.to_string(),
        is_waiting_for_second_approval: false,
        runbook_execution_id,
    })
}

/// Where an approval was pressed, as its feed entry says it (`describeWhere`): nothing for the
/// AI card.
fn approved_where(approved_from: &str) -> &'static str {
    match approved_from {
        "Slack" => " from Slack",
        "MicrosoftTeams" => " from Microsoft Teams",
        "Mattermost" => " from Mattermost",
        _ => "",
    }
}

/// Why the changes through MCP servers of a fix cannot be approved as the project is now
/// (`readMcpFixToApprove`): it has none to make, or a server it uses was turned off or removed.
async fn refusal_of_mcp_changes(
    pool: &PgPool,
    project_id: Uuid,
    plan: Option<&Value>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(plan) = McpCallPlan::parse(plan) else {
        return Ok(Some("This suggestion has no changes to make.".to_string()));
    };
    let proposed: Vec<_> = plan
        .calls
        .iter()
        .filter(|call| call.status == McpCallStatus::Proposed)
        .collect();
    if proposed.is_empty() {
        return Ok(Some("This suggestion has no changes to make.".to_string()));
    }
    let wanted: Vec<Uuid> = proposed
        .iter()
        .filter_map(|call| Uuid::parse_str(&call.server_id).ok())
        .collect();
    let on: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "ExternalMcpServer"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND COALESCE("isEnabled", TRUE)
              AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&wanted)
    .fetch_all(pool)
    .await?;
    let off = proposed
        .iter()
        .find(|call| Uuid::parse_str(&call.server_id).map_or(true, |id| !on.contains(&id)));
    Ok(off.map(|call| {
        format!(
            "The MCP server \"{}\" this fix uses was turned off or removed, so the fix cannot be made. Turn the server on again under Project Settings → AI → External MCP Servers, or dismiss the suggestion.",
            call.server_name_snapshot
        )
    }))
}

/// What `error` says of an approval, as this module's answers say it.
fn refused(error: DbError) -> (http::StatusCode, String) {
    let reason = error.to_string();
    let status = match AiError::from(error) {
        AiError::BadData(_) => http::StatusCode::BAD_REQUEST,
        AiError::NotFound(_) => http::StatusCode::NOT_FOUND,
        AiError::Conflict(_) => http::StatusCode::CONFLICT,
        AiError::Forbidden(_) | AiError::Unauthorized(_) => http::StatusCode::FORBIDDEN,
        _ => http::StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, reason)
}

/// Gives back the approval of a fix whose runbook did not start, so that it waits for one again.
async fn give_approval_back(pool: &PgPool, suggestion_id: Uuid) {
    let given_back = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "status" = 'Suggested', "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Approved' AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion_id)
    .execute(pool)
    .await;
    if let Err(error) = given_back {
        tracing::error!(%suggestion_id, %error, "the approval of a fix that did not start was not given back");
    }
}

/// The job that runs the commands of a fix a person approved
/// ([`crate::auto_remediation::approved_plan`]).
pub const RUN_APPROVED_PLAN_JOB: &str = "AutoRemediation:RunApprovedPlan";

/// Why the commands of a plan may not be approved: it is none this server can run, or one of
/// them never runs, whoever approves it.
pub(crate) fn refusal_of_plan(plan: Option<&Value>) -> Option<String> {
    let Some(plan) = CommandPlan::parse(plan) else {
        return Some("This fix's command plan is missing or cannot be run.".to_string());
    };
    plan.commands.iter().find_map(|command| {
        let number = command.sequence;
        if let Some(reason) = denied(command, &command.command) {
            return Some(format!("Command {number} cannot run: {reason}"));
        }
        // A person approves an evacuation knowing which instances it touches and whose they are.
        // One without that was not proposed by this version, and is never approved blind.
        (command.reach.is_none() && is_evacuation(command)).then(|| {
            let cloud = match &command.resource_name_snapshot {
                Some(name) => format!("OpenStack cloud \"{name}\""),
                None => "an OpenStack cloud".to_string(),
            };
            format!("Command {number} evacuates instances of {cloud}, and this plan does not say which, or whose they are. Nothing ran. Dismiss the suggestion and let a new plan be composed.")
        })
    })
}

/// Posts a markdown line onto `"IncidentFeed"` or `"AlertFeed"` through [`RecordFeeds`]
/// (so linked Slack, Microsoft Teams, Mattermost, and Matrix channels receive the update)
/// and logs any database write error (#16411). Returns `true` when the feed entry was written.
#[allow(clippy::too_many_arguments)]
pub async fn post_remediation_feed_with_feeds(
    pool: &PgPool,
    feeds: &RecordFeeds,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    markdown: &str,
    now: DateTime<Utc>,
) -> bool {
    let (event_type, record_id, feed_event) = if let Some(inc_id) = incident_id {
        (
            WorkspaceEventType::Incident,
            inc_id,
            IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
        )
    } else if let Some(al_id) = alert_id {
        (
            WorkspaceEventType::Alert,
            al_id,
            AlertFeedEventType::AUTO_REMEDIATION.as_str(),
        )
    } else {
        return false;
    };

    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let record = WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string());
    let mut entry = RecordEntry::new(feed_event, markdown.to_string())
        .color("#6366f1")
        .at(now)
        .posted();
    if let Some(run_id) = ai_run_id {
        entry = entry.of_ai_run(&run_id.to_string());
    }

    match feeds.write_checked(&db, &record, entry).await {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(
                %project_id,
                ?incident_id,
                ?alert_id,
                ?ai_run_id,
                %error,
                "AI: could not post remediation feed entry"
            );
            false
        }
    }
}

/// Posts a markdown line onto `"IncidentFeed"` or `"AlertFeed"` using the server's
/// installed [`RecordFeeds`].
pub async fn post_remediation_feed(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    markdown: &str,
    now: DateTime<Utc>,
) {
    let feeds = installed_record_feeds();
    let _ = post_remediation_feed_with_feeds(
        pool,
        &feeds,
        project_id,
        incident_id,
        alert_id,
        ai_run_id,
        markdown,
        now,
    )
    .await;
}

#[cfg(test)]
#[path = "remediation_coverage_tests.rs"]
mod coverage_tests;
