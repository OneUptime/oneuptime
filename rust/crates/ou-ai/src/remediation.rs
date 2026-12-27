//! Auto-Remediation execution, plan fingerprinting, two-approver policy,
//! and zero-LLM & AI-assisted rule engine (`AutoRemediationRuleEngineService.ts`)
//! (`#14463` Findings 2, 3, 5).

use crate::auto_remediation::approval::{fix_not_found, Approver};
use crate::auto_remediation::chat_message::{
    approval_step_changed_message, read_person_name, RemediationApprovalStep,
};
use crate::auto_remediation::command_access::{
    denied, refusal_of_approval, without_closing_full_stop,
};
use crate::auto_remediation::command_plan::CommandPlan;
use crate::auto_remediation::command_tools::is_evacuation;
use crate::auto_remediation::decision_entries::{
    after_first_approval, approval_entry, first_approval_entry, post_decision,
};
use crate::auto_remediation::feed::INDIGO_500;
use crate::auto_remediation::mcp_plan::{McpCallPlan, McpCallStatus};
use crate::auto_remediation::runbook_start::{start_runbook, RunbookStart};
use crate::auto_remediation::suggestion::{Subject, Suggestion, SuggestionType, COLUMNS};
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
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

mod fingerprint;

pub use fingerprint::compute_remediation_plan_fingerprint;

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

/// What whoever gave the first of two approvals is told when they press Approve again, in the
/// Dashboard and in the chats alike. The Dashboard knows the refusal by these words.
pub const ALREADY_APPROVED_FIRST_MESSAGE: &str = "You already approved this fix. It holds a riskier change, and this project asks two people to approve one, so it runs once someone else approves it too.";

/// Why an approval that names no step it was offered as does nothing
/// (`getUnknownApprovalStepMessage`).
const UNKNOWN_APPROVAL_STEP_MESSAGE: &str = "This approval does not say what it was offered as, so nothing was done. Review the fix again before you approve.";

/// How often an approval reads the fix that something else wrote between its checks and its claim,
/// while that still waits for approval.
const MAX_APPROVAL_ATTEMPTS: usize = 3;

/// Why an approval gave up: the fix kept changing under it (`getFixKeepsChangingMessage`).
const FIX_KEEPS_CHANGING_MESSAGE: &str = "This fix changed while it was being approved, and kept changing, so nothing was done. Refresh, and approve it again.";

/// Why a fix that does not wait for approval any more is not approved.
pub(crate) fn cannot_be_approved(status: &str) -> String {
    format!("Only suggested remediations can be approved — this one is {status}.")
}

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

/// Starts the runbook `runbook_id` of the project ([`start_runbook`]), telling the audit log
/// through `records`: its run, or why there is none.
pub async fn start_runbook_execution_in_pg(
    (pool, records): (&PgPool, Option<&PgService>),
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
        records,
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

/// Puts `job` on the server's durable queue.
pub(crate) async fn enqueue_job(pool: &PgPool, job: &EnqueueJob) -> Result<(), String> {
    PgJobQueue::new(pool.clone())
        .enqueue(job)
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
/// - Says who approved it, and in which chat, on the feed of its incident or alert and in that
///   record's channels, with `feeds`.
///
/// It approves only what it checked: a fix that something else wrote meanwhile, such as somebody
/// else's first approval, is read and checked again.
#[allow(clippy::too_many_arguments)]
pub async fn approve_and_execute_suggestion_pg(
    pool: &PgPool,
    feeds: &RecordFeeds,
    project_id: Uuid,
    suggestion_id: Uuid,
    approver: Approver<'_>,
    expected_plan_fingerprint: Option<&str>,
    expected_approval_step: Option<&str>,
    approved_from: &str,
) -> Result<ApproveSuggestionOutcome, (http::StatusCode, String)> {
    for _ in 0..MAX_APPROVAL_ATTEMPTS {
        let outcome = approve_as_read(
            pool,
            feeds,
            project_id,
            suggestion_id,
            approver,
            expected_plan_fingerprint,
            expected_approval_step,
            approved_from,
        )
        .await?;
        if let Some(outcome) = outcome {
            return Ok(outcome);
        }
    }
    Err((
        http::StatusCode::CONFLICT,
        FIX_KEEPS_CHANGING_MESSAGE.to_string(),
    ))
}

/// One attempt at an approval, on the fix as it is read now: none when something else wrote the
/// fix before it was claimed (`approveAsRead`).
#[allow(clippy::too_many_arguments)]
async fn approve_as_read(
    pool: &PgPool,
    feeds: &RecordFeeds,
    project_id: Uuid,
    suggestion_id: Uuid,
    approver: Approver<'_>,
    expected_plan_fingerprint: Option<&str>,
    expected_approval_step: Option<&str>,
    approved_from: &str,
) -> Result<Option<ApproveSuggestionOutcome>, (http::StatusCode, String)> {
    let approver_user_id = approver.user_id().map_err(refused)?;
    let row = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT {COLUMNS}, s."version", s."status",
                  s."firstApprovedByUserId", s."firstApprovedPlanFingerprint",
                  COALESCE(p."enableAi", TRUE) AS "enableAi",
                  COALESCE(p."requireTwoApprovalsForRiskierFixes", FALSE) AS "requireTwoApprovals"
           FROM "AutoRemediationSuggestion" s
           INNER JOIN "Project" p ON p."_id" = s."projectId" AND p."deletedAt" IS NULL
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#
    )))
    .bind(suggestion_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Err((
            http::StatusCode::NOT_FOUND,
            fix_not_found(&suggestion_id.to_string()),
        ));
    };
    let fix = Suggestion::of_row(&row).map_err(failed)?;
    approver
        .assert_may_approve(project_id, suggestion_id, fix.subject())
        .await
        .map_err(refused)?;

    if !row.try_get::<bool, _>("enableAi").map_err(failed)? {
        return Err((
            http::StatusCode::BAD_REQUEST,
            "OneUptime AI is disabled for this project.".to_string(),
        ));
    }

    let status: String = row.try_get("status").map_err(failed)?;
    if status != "Suggested" {
        return Err((http::StatusCode::BAD_REQUEST, cannot_be_approved(&status)));
    }

    let version: i32 = row.try_get("version").map_err(failed)?;
    let require_two: bool = row.try_get("requireTwoApprovals").map_err(failed)?;
    let first_approver: Option<Uuid> = row.try_get("firstApprovedByUserId").map_err(failed)?;
    let first_fp: Option<String> = row
        .try_get("firstApprovedPlanFingerprint")
        .map_err(failed)?;
    let window_mins = fix
        .verification_window_minutes
        .map_or(DEFAULT_VERIFICATION_WINDOW_MINUTES, i64::from)
        .max(1);
    let suggestion_type = fix.suggestion_type.as_str();
    let command_plan = fix.command_plan.as_ref();
    let mcp_plan = fix.mcp_tool_call_plan.as_ref();

    let current_fp = compute_remediation_plan_fingerprint(
        suggestion_type,
        fix.runbook_id.map(|id| id.to_string()).as_deref(),
        command_plan,
        mcp_plan,
    );
    if let Some(expected_fp) = expected_plan_fingerprint {
        if !is_valid_plan_fingerprint(expected_fp) || expected_fp != current_fp {
            return Err((http::StatusCode::CONFLICT, PLAN_CHANGED_MESSAGE.to_string()));
        }
    }

    match fix.suggestion_type {
        SuggestionType::Runbook => {
            let Some(runbook) = fix.runbook_id else {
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
        SuggestionType::CommandPlan => {
            if let Some(reason) = refusal_of_plan(command_plan) {
                return Err((http::StatusCode::FORBIDDEN, reason));
            }
            // Its commands run as OneUptime: here is where the person's own permissions count.
            if let Some(plan) = CommandPlan::parse(command_plan) {
                approver
                    .assert_may_change_what(project_id, &plan)
                    .await
                    .map_err(refused)?;
                // Asked before the approval is kept: a fix whose agent is away waits for it.
                if let Some(reason) = refusal_of_approval(pool, &fix, &plan).await {
                    return Err((http::StatusCode::BAD_REQUEST, reason));
                }
            }
        }
        SuggestionType::McpToolCalls => {
            if let Some(refusal) = refusal_of_mcp_changes(pool, project_id, mcp_plan)
                .await
                .map_err(failed)?
            {
                return Err((http::StatusCode::BAD_REQUEST, refusal));
            }
        }
    }

    let approvals_needed = determine_approvals_needed(require_two, suggestion_type, command_plan);
    let current_step = compute_approval_step(
        approvals_needed,
        &current_fp,
        first_approver.map(|id| id.to_string()).as_deref(),
        first_fp.as_deref(),
    );
    // Whose approval this one would come after.
    let first_approver = first_approver.filter(|_| current_step.starts_with("second:"));
    if let Some(refusal) = refusal_of_press(
        pool,
        &current_step,
        first_approver,
        expected_approval_step,
        approver_user_id,
    )
    .await
    {
        return Err(refusal);
    }

    let now = Utc::now();

    // Case 1: 1st of 2 required approvals.
    if current_step == "first" {
        let is_recorded = record_first_approval_in_pg(
            pool,
            suggestion_id,
            version,
            approver_user_id,
            approved_from,
            &current_fp,
            now,
        )
        .await?;
        if !is_recorded {
            return Ok(None);
        }
        let said = first_approval_entry(&fix, approved_from);
        post_decision(pool, feeds, &fix, approver_user_id, &said, true, now).await;
        return Ok(Some(ApproveSuggestionOutcome {
            suggestion_id,
            status: "Suggested".to_string(),
            suggestion_type: suggestion_type.to_string(),
            is_waiting_for_second_approval: true,
            runbook_execution_id: None,
        }));
    }

    // Case 2: 2nd of 2 required approvals, or single approval path.
    let is_claimed = record_final_approval_in_pg(
        pool,
        &fix,
        version,
        approver_user_id,
        first_approver,
        approved_from,
        &current_fp,
        now,
        now + ChronoDuration::minutes(window_mins),
    )
    .await?;
    if !is_claimed {
        return Ok(None);
    }

    let runbook_execution_id =
        start_approved_runbook((pool, approver.records()), &fix, approver_user_id).await?;

    let after_first = match first_approver {
        Some(first) => after_first_approval(read_person_name(pool, first).await.as_deref()),
        None => String::new(),
    };
    let said = approval_entry(&fix, approved_from, &after_first);
    post_decision(pool, feeds, &fix, approver_user_id, &said, true, now).await;

    Ok(Some(ApproveSuggestionOutcome {
        suggestion_id,
        status: "Approved".to_string(),
        suggestion_type: suggestion_type.to_string(),
        is_waiting_for_second_approval: false,
        runbook_execution_id,
    }))
}

/// Why a press of Approve does nothing, which now would be `current_step` (`assertMayPress`):
/// whoever gave the first of two approvals pressed again, or the press was offered as another
/// step than it is now, since somebody approved first or the project's rule changed.
async fn refusal_of_press(
    pool: &PgPool,
    current_step: &str,
    first_approver: Option<Uuid>,
    offered_as: Option<&str>,
    approver_user_id: Option<Uuid>,
) -> Option<(http::StatusCode, String)> {
    if first_approver.is_some() && first_approver == approver_user_id {
        return Some((
            http::StatusCode::BAD_REQUEST,
            ALREADY_APPROVED_FIRST_MESSAGE.to_string(),
        ));
    }
    let offered_as = offered_as.filter(|step| !step.is_empty())?;
    let offered_as = RemediationApprovalStep::decode(&offered_as.to_ascii_lowercase());
    let current_step = RemediationApprovalStep::decode(current_step);
    let (Some(offered_as), Some(current_step)) = (offered_as, current_step) else {
        return Some((
            http::StatusCode::BAD_REQUEST,
            UNKNOWN_APPROVAL_STEP_MESSAGE.to_string(),
        ));
    };
    if offered_as == current_step {
        return None;
    }
    let first_name = match first_approver {
        Some(first) => read_person_name(pool, first).await,
        None => None,
    };
    Some((
        http::StatusCode::CONFLICT,
        approval_step_changed_message(&current_step, first_name.as_deref()),
    ))
}

/// Keeps the first of two approvals: whether it was kept, on the fix as `version` was.
async fn record_first_approval_in_pg(
    pool: &PgPool,
    suggestion_id: Uuid,
    version: i32,
    approver_user_id: Option<Uuid>,
    approved_from: &str,
    current_fp: &str,
    now: DateTime<Utc>,
) -> Result<bool, (http::StatusCode, String)> {
    let Some(user_id) = approver_user_id else {
        return Err((
            http::StatusCode::BAD_REQUEST,
            "An authenticated user is required for two-person approval.".to_string(),
        ));
    };
    let recorded = sqlx::query(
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
    .map_err(failed)?;
    Ok(recorded.rows_affected() > 0)
}

/// Approves `fix` as `version` was, for the second time when `first_approver` did first: whether
/// it was approved. The job that makes a fix which is no runbook is queued with the approval: a
/// fix is approved and made, or still waits for its approval.
#[allow(clippy::too_many_arguments)]
async fn record_final_approval_in_pg(
    pool: &PgPool,
    fix: &Suggestion,
    version: i32,
    approver_user_id: Option<Uuid>,
    first_approver: Option<Uuid>,
    approved_from: &str,
    current_fp: &str,
    now: DateTime<Utc>,
    deadline_at: DateTime<Utc>,
) -> Result<bool, (http::StatusCode, String)> {
    let mut transaction = pool.begin().await.map_err(failed)?;
    let approved = if let Some(first_id) = first_approver {
        let Some(user_id) = approver_user_id else {
            return Err((
                http::StatusCode::BAD_REQUEST,
                "An authenticated user is required for the second approval.".to_string(),
            ));
        };
        sqlx::query(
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
        .bind(fix.id)
        .bind(version)
        .bind(first_id)
        .bind(current_fp)
        .execute(&mut *transaction)
        .await
    } else {
        sqlx::query(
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
        .bind(fix.id)
        .bind(version)
        .execute(&mut *transaction)
        .await
    };
    if approved.map_err(failed)?.rows_affected() == 0 {
        return Ok(false);
    }
    if fix.suggestion_type != SuggestionType::Runbook {
        // Its commands, or its changes through MCP servers, are made one after the other, which
        // takes minutes: the workers do it. Once, as none of them may be made twice.
        let mut job = EnqueueJob::new(
            "Worker",
            json!({
                "jobName": RUN_APPROVED_PLAN_JOB,
                "data": { "suggestionId": fix.id.to_string() },
            }),
        );
        job.idempotency_key = Some(format!("{RUN_APPROVED_PLAN_JOB}:{}", fix.id));
        job.max_attempts = 1;
        PgJobQueue::enqueue_on(&mut transaction, &job)
            .await
            .map_err(|error| {
                (
                    http::StatusCode::INTERNAL_SERVER_ERROR,
                    format!("The fix could not be started, so nothing was approved: {error}"),
                )
            })?;
    }
    transaction.commit().await.map_err(failed)?;
    Ok(true)
}

/// Starts the runbook of the approved `fix`, when it is one, and answers with its run, which the
/// audit log hears of through `records`. Its approval is given back when it does not start.
async fn start_approved_runbook(
    (pool, records): (&PgPool, Option<&PgService>),
    fix: &Suggestion,
    approver_user_id: Option<Uuid>,
) -> Result<Option<Uuid>, (http::StatusCode, String)> {
    let (suggestion_id, project_id) = (fix.id, fix.project_id);
    let runbook = fix
        .runbook_id
        .filter(|_| fix.suggestion_type == SuggestionType::Runbook);
    let Some(runbook) = runbook else {
        return Ok(None);
    };
    let started = start_runbook_execution_in_pg(
        (pool, records),
        project_id,
        runbook,
        fix.incident_id,
        fix.alert_id,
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
                format!(
                    "The proposed runbook could not be started, so nothing was approved. {reason}"
                ),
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
    Ok(Some(exec_id))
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

/// What an approval answers that PostgreSQL failed.
fn failed(error: sqlx::Error) -> (http::StatusCode, String) {
    (http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

/// What `error` says of an approval, as this module's answers say it.
fn refused(error: DbError) -> (http::StatusCode, String) {
    let reason = error.to_string();
    let status = match AiError::from(error) {
        AiError::BadData(_) => http::StatusCode::BAD_REQUEST,
        AiError::NotFound(_) => http::StatusCode::NOT_FOUND,
        AiError::Conflict(_) => http::StatusCode::CONFLICT,
        AiError::Forbidden(_) | AiError::Unauthorized(_) => http::StatusCode::FORBIDDEN,
        AiError::SsoRequired(_) => http::StatusCode::NOT_ACCEPTABLE,
        AiError::NotAuthorized(_) => http::StatusCode::UNPROCESSABLE_ENTITY,
        _ => http::StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, reason)
}

/// Why an approval was refused, as the AI routes answer it.
pub(crate) fn approval_error((status, reason): (http::StatusCode, String)) -> AiError {
    match status {
        http::StatusCode::BAD_REQUEST => AiError::BadData(reason),
        http::StatusCode::FORBIDDEN => AiError::Forbidden(reason),
        http::StatusCode::NOT_FOUND => AiError::NotFound(reason),
        http::StatusCode::NOT_ACCEPTABLE => AiError::SsoRequired(reason),
        http::StatusCode::CONFLICT => AiError::Conflict(reason),
        http::StatusCode::UNPROCESSABLE_ENTITY => AiError::NotAuthorized(reason),
        _ => AiError::Internal(reason),
    }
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
/// them, or its rollback, never runs, whoever approves it.
pub(crate) fn refusal_of_plan(plan: Option<&Value>) -> Option<String> {
    let Some(plan) = CommandPlan::parse(plan) else {
        return Some("This fix's command plan is missing or cannot be run.".to_string());
    };
    plan.commands.iter().find_map(|command| {
        let number = command.sequence;
        let rollback = command.rollback_command.as_deref();
        for (part, text) in [("", Some(command.command.as_str())), ("'s rollback", rollback)] {
            if let Some(reason) = text.and_then(|text| denied(command, text)) {
                let reason = without_closing_full_stop(&reason);
                return Some(format!("Command {number}{part} cannot run: {reason}. Nothing ran. Dismiss the suggestion and let a new plan be composed."));
            }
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
    let subject = incident_id
        .map(Subject::Incident)
        .or_else(|| alert_id.map(Subject::Alert));
    let Some(subject) = subject else {
        return false;
    };
    write_fix_entry(pool, feeds, project_id, subject, markdown, |entry| {
        let entry = entry.at(now).posted();
        match ai_run_id {
            Some(run_id) => entry.of_ai_run(&run_id.to_string()),
            None => entry,
        }
    })
    .await
}

/// Writes an entry about a fix that says `markdown`, and what `finish` adds to it, on the feed of
/// `subject` with `feeds`, which post it in that record's channels where it is to be: whether it
/// was written.
pub(crate) async fn write_fix_entry(
    pool: &PgPool,
    feeds: &RecordFeeds,
    project_id: Uuid,
    subject: Subject,
    markdown: &str,
    finish: impl FnOnce(RecordEntry) -> RecordEntry,
) -> bool {
    let (event_type, record_id, feed_event) = match subject {
        Subject::Incident(id) => (
            WorkspaceEventType::Incident,
            id,
            IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
        ),
        Subject::Alert(id) => (
            WorkspaceEventType::Alert,
            id,
            AlertFeedEventType::AUTO_REMEDIATION.as_str(),
        ),
    };
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let record = WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string());
    let entry = finish(RecordEntry::new(feed_event, markdown).color(INDIGO_500));
    match feeds.write_checked(&db, &record, entry).await {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(
                %project_id,
                ?subject,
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
