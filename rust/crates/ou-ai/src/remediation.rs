//! Auto-Remediation execution, plan fingerprinting, two-approver policy,
//! zero-LLM & AI-assisted rule engine (`AutoRemediationRuleEngineService.ts`),
//! and adaptive autonomy policy (`#14463` Findings 2, 3, 5, 7).

use crate::pipelines::GitOpsInspector;
use crate::toolbox::{
    enqueue_kubectl_job, enqueue_resource_command_job, EnqueueKubectlJobRequest,
    EnqueueResourceCommandJobRequest,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_telemetry::exception::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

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

/// Node's adaptive autonomy thresholds (`AdaptiveAutonomyPolicy.ts:52-63`).
pub const ADAPTIVE_AUTONOMY_MIN_SETTLED_RUNS: u64 = 5;
/// Demote when verified share is strictly below 60%.
pub const ADAPTIVE_AUTONOMY_MIN_VERIFIED_RATIO: f64 = 0.60;
/// Cooldown after a demotion before evaluating again (24 hours).
pub const ADAPTIVE_AUTONOMY_COOLDOWN_HOURS: i64 = 24;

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

/// Returns `true` when `command_plan` contains a riskier write command requiring two approvals.
pub fn command_plan_is_risky(command_plan: Option<&Value>) -> bool {
    let Some(plan) = command_plan else {
        return false;
    };
    if let Some(cmds) = plan.get("commands").and_then(Value::as_array) {
        return cmds.iter().any(|c| {
            c.get("tier")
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
    plan.get("tier")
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

/// Creates a real `"RunbookExecution"` row in PostgreSQL with snapshotted ordered
/// `stepExecutions` and enqueues `"Runbook:Execute"` onto `"ou_jobs"` queue `"Runbook"`.
pub async fn start_runbook_execution_in_pg(
    pool: &PgPool,
    project_id: Uuid,
    runbook_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    trigger_type: &str,
    triggered_by_user_id: Option<Uuid>,
) -> Result<Uuid, String> {
    let row = sqlx::query(
        r#"SELECT "name", "steps", COALESCE("isEnabled", TRUE) AS "isEnabled"
           FROM "Runbook"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load runbook {runbook_id}: {e}"))?;

    let Some(row) = row else {
        return Err(format!("Runbook '{runbook_id}' not found in project."));
    };
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Runbook".to_string());
    let steps: Option<Value> = row.try_get("steps").ok().flatten();
    let step_executions = build_step_executions_snapshot(steps.as_ref());

    let now = Utc::now();
    let exec_id = Uuid::new_v4();
    let name_snap: String = name.chars().take(100).collect();
    let stuck_after = now + ChronoDuration::minutes(10);
    let trigger_details = json!({
        "incidentId": incident_id.map(|u| u.to_string()),
        "alertId": alert_id.map(|u| u.to_string()),
        "triggeredByUserId": triggered_by_user_id.map(|u| u.to_string()),
    });

    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "stepExecutions",
               "triggerType", "triggerDetails", "inputs", "stuckAfter",
               "incidentId", "alertId", "triggeredByUserId", "requeueCount"
           )
           VALUES (
               $1, $2, $2, 1, $3, $4,
               $5, 'Scheduled', $6,
               $7, $8, '{}'::jsonb, $9,
               $10, $11, $12, 0
           )"#,
    )
    .bind(exec_id)
    .bind(now)
    .bind(project_id)
    .bind(runbook_id)
    .bind(&name_snap)
    .bind(&step_executions)
    .bind(trigger_type)
    .bind(&trigger_details)
    .bind(stuck_after)
    .bind(incident_id)
    .bind(alert_id)
    .bind(triggered_by_user_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to create RunbookExecution: {e}"))?;

    enqueue_ou_job(
        pool,
        "Runbook",
        &format!("runbook-execution:{exec_id}"),
        json!({
            "jobName": "Runbook:Execute",
            "isScheduledRun": false,
            "dueAt": now,
            "runbookExecutionId": exec_id.to_string(),
            "enqueuedAt": now,
            "data": {
                "runbookExecutionId": exec_id.to_string(),
                "enqueuedAt": now,
            },
        }),
    )
    .await?;

    Ok(exec_id)
}

fn build_step_executions_snapshot(steps: Option<&Value>) -> Value {
    let Some(Value::Array(items)) = steps else {
        return json!([]);
    };
    let mut ordered: Vec<(i64, Value)> = items
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let ord = step
                .get("order")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                .unwrap_or(i64::try_from(idx).unwrap_or(0));
            (ord, step.clone())
        })
        .collect();
    ordered.sort_by_key(|(ord, _)| *ord);
    Value::Array(
        ordered
            .into_iter()
            .map(|(_, step)| {
                json!({
                    "step": step,
                    "status": "Pending",
                    "runnerJobId": Value::Null,
                    "output": Value::Null,
                    "errorMessage": Value::Null,
                    "exitCode": Value::Null,
                    "note": Value::Null,
                    "startedAt": Value::Null,
                    "completedAt": Value::Null,
                })
            })
            .collect(),
    )
}

/// Puts a job on the server's durable queue, where its workers take it from. A job whose
/// `idempotency_key` is still queued or running is not added again. A database whose workers
/// have not started yet gets the queue's tables first.
pub async fn enqueue_ou_job(
    pool: &PgPool,
    queue: &str,
    idempotency_key: &str,
    payload: Value,
) -> Result<(), String> {
    let jobs = PgJobQueue::new(pool.clone());
    let mut job = EnqueueJob::new(queue, payload);
    job.idempotency_key = Some(idempotency_key.to_string());
    job.max_attempts = 1;
    if jobs.enqueue(&job).await.is_ok() {
        return Ok(());
    }
    jobs.ensure_schema()
        .await
        .map_err(|error| format!("could not prepare the job queue: {error}"))?;
    jobs.enqueue(&job)
        .await
        .map(|_| ())
        .map_err(|error| format!("could not add a job to the {queue} queue: {error}"))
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
    /// Dispatched `RunnerJob` UUIDs (for `CommandPlan` suggestions).
    pub dispatched_job_ids: Vec<Uuid>,
}

/// Approves an existing `AutoRemediationSuggestion` in PostgreSQL with full Node parity:
/// - Never creates a stray row; returns `Err` if missing or not `'Suggested'`.
/// - Validates `expectedPlanFingerprint`, `expectedApprovalStep`, and 2-approver rules.
/// - Sets `verificationStatus = 'Pending'` and `verificationDeadlineAt`.
/// - Actually executes the fix: starts `RunbookExecution` + `ou_jobs` for `Runbook`, or
///   enqueues real `RunnerJob` rows for `CommandPlan` (kubectl / resource / runner).
#[allow(clippy::too_many_arguments)]
pub async fn approve_and_execute_suggestion_pg(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
    approver_user_id: Option<Uuid>,
    expected_plan_fingerprint: Option<&str>,
    expected_approval_step: Option<&str>,
    approved_from: &str,
) -> Result<ApproveSuggestionOutcome, (http::StatusCode, String)> {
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

    let Some(row) = row else {
        return Err((
            http::StatusCode::NOT_FOUND,
            format!("Auto-remediation suggestion '{suggestion_id}' not found."),
        ));
    };

    let row_project_id: Uuid = row
        .try_get("projectId")
        .map_err(|e| (http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if row_project_id != project_id {
        return Err((
            http::StatusCode::FORBIDDEN,
            "You are not authorized to approve a suggestion in another project.".to_string(),
        ));
    }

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
    let incident_id: Option<Uuid> = row.try_get("incidentId").ok().flatten();
    let alert_id: Option<Uuid> = row.try_get("alertId").ok().flatten();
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

    // Validate CommandPlan commands through GitOpsInspector before approving.
    if suggestion_type == "CommandPlan" {
        if let Some(plan) = command_plan.as_ref() {
            validate_command_plan_gitops(plan)
                .map_err(|reason| (http::StatusCode::FORBIDDEN, reason))?;
        }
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
        .bind(&current_fp)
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

        return Ok(ApproveSuggestionOutcome {
            suggestion_id,
            status: "Suggested".to_string(),
            suggestion_type,
            is_waiting_for_second_approval: true,
            runbook_execution_id: None,
            dispatched_job_ids: Vec::new(),
        });
    }

    // Case 2: 2nd of 2 required approvals — must be a distinct user.
    let deadline_at = now + ChronoDuration::minutes(window_mins);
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
        .bind(&current_fp)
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
        // Single approval path.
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

    // Dispatch actual execution!
    let mut runbook_execution_id = None;
    let mut dispatched_job_ids = Vec::new();

    match suggestion_type.as_str() {
        "Runbook" => {
            if let Some(rb_id) = runbook_id {
                let exec_id = start_runbook_execution_in_pg(
                    pool,
                    project_id,
                    rb_id,
                    incident_id,
                    alert_id,
                    "AutoRemediation",
                    approver_user_id,
                )
                .await
                .map_err(|e| (http::StatusCode::BAD_REQUEST, e))?;
                let _ = sqlx::query(
                    r#"UPDATE "AutoRemediationSuggestion"
                       SET "runbookExecutionId" = $1, "updatedAt" = NOW()
                       WHERE "_id" = $2"#,
                )
                .bind(exec_id)
                .bind(suggestion_id)
                .execute(pool)
                .await;
                runbook_execution_id = Some(exec_id);
            }
        }
        "CommandPlan" => {
            if let Some(mut plan) = command_plan {
                dispatched_job_ids = dispatch_command_plan_jobs(
                    pool,
                    project_id,
                    suggestion_id,
                    ai_run_id,
                    &mut plan,
                )
                .await
                .map_err(|e| (http::StatusCode::BAD_REQUEST, e))?;
                let _ = sqlx::query(
                    r#"UPDATE "AutoRemediationSuggestion"
                       SET "commandPlan" = $1, "updatedAt" = NOW()
                       WHERE "_id" = $2"#,
                )
                .bind(&plan)
                .bind(suggestion_id)
                .execute(pool)
                .await;
            }
        }
        _ => {}
    }

    post_remediation_feed(
        pool,
        project_id,
        incident_id,
        alert_id,
        ai_run_id,
        &format!("**Auto-remediation approved & started** ({suggestion_type})."),
        now,
    )
    .await;

    Ok(ApproveSuggestionOutcome {
        suggestion_id,
        status: "Approved".to_string(),
        suggestion_type,
        is_waiting_for_second_approval: false,
        runbook_execution_id,
        dispatched_job_ids,
    })
}

fn validate_command_plan_gitops(plan: &Value) -> Result<(), String> {
    let mut annotations = HashMap::new();
    if let Some(Value::Object(ann)) = plan.get("annotations") {
        for (k, v) in ann {
            if let Some(s) = v.as_str() {
                annotations.insert(k.clone(), s.to_string());
            }
        }
    }
    if let Some(cmd) = plan.get("command").and_then(Value::as_str) {
        let verdict = GitOpsInspector::evaluate_command(cmd, &annotations);
        if !verdict.allowed {
            return Err(verdict
                .reason
                .unwrap_or_else(|| "Command blocked by policy.".to_string()));
        }
    }
    if let Some(cmds) = plan.get("commands").and_then(Value::as_array) {
        for c in cmds {
            if let Some(cmd) = c.get("command").and_then(Value::as_str) {
                let mut cmd_ann = annotations.clone();
                if let Some(Value::Object(a)) = c.get("annotations") {
                    for (k, v) in a {
                        if let Some(s) = v.as_str() {
                            cmd_ann.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let verdict = GitOpsInspector::evaluate_command(cmd, &cmd_ann);
                if !verdict.allowed {
                    return Err(verdict
                        .reason
                        .unwrap_or_else(|| "Command blocked by policy.".to_string()));
                }
            }
        }
    }
    Ok(())
}

async fn dispatch_command_plan_jobs(
    pool: &PgPool,
    project_id: Uuid,
    suggestion_id: Uuid,
    ai_run_id: Option<Uuid>,
    plan: &mut Value,
) -> Result<Vec<Uuid>, String> {
    let now = Utc::now();
    let mut job_ids = Vec::new();

    if let Some(cmds) = plan.get_mut("commands").and_then(Value::as_array_mut) {
        for cmd_obj in cmds.iter_mut() {
            let Some(command) = cmd_obj
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                continue;
            };
            let tier = cmd_obj
                .get("tier")
                .and_then(Value::as_str)
                .unwrap_or("SafeWrite")
                .to_string();
            let step_type = cmd_obj
                .get("stepType")
                .and_then(Value::as_str)
                .unwrap_or("");

            let dispatched_id = if let Some(cluster_id) = cmd_obj
                .get("kubernetesClusterId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                let enq = enqueue_kubectl_job(
                    pool,
                    EnqueueKubectlJobRequest {
                        project_id,
                        cluster_id,
                        command: command.clone(),
                        origin: "AiRemediation".to_string(),
                        tier,
                        ai_run_id,
                        suggestion_id: Some(suggestion_id),
                        timeout_in_ms: cmd_obj.get("timeoutInMs").and_then(Value::as_i64),
                        allow_writes: true,
                    },
                )
                .await?;
                enq.job_id
            } else if let Some(resource_id) = cmd_obj
                .get("resourceId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                let resource_type = cmd_obj
                    .get("resourceType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let enq = enqueue_resource_command_job(
                    pool,
                    EnqueueResourceCommandJobRequest {
                        project_id,
                        resource_type,
                        resource_id,
                        command: command.clone(),
                        origin: "AiRemediation".to_string(),
                        tier,
                        ai_run_id,
                        suggestion_id: Some(suggestion_id),
                        timeout_in_ms: cmd_obj.get("timeoutInMs").and_then(Value::as_i64),
                        allow_writes: true,
                    },
                )
                .await?;
                enq.job_id
            } else {
                // Runner Bash job fallback.
                let runner_id = cmd_obj
                    .get("runnerId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let job_id = Uuid::new_v4();
                let step_id = format!("ai-remediation-{job_id}");
                let claim_deadline = now + ChronoDuration::seconds(120);
                sqlx::query(
                    r#"INSERT INTO "RunnerJob" (
                           "_id", "createdAt", "updatedAt", "version", "projectId",
                           "stepId", "runsOnGlobalRunner",
                           "status", "stepType", "origin", "script", "payload",
                           "timeoutInMs", "claimDeadlineAt",
                           "aiRunId", "autoRemediationSuggestionId", "targetAgentId"
                       )
                       VALUES (
                           $1, $2, $2, 1, $3,
                           $11, FALSE,
                           'Pending', $4, 'AiRemediation', $5, $6,
                           60000, $7,
                           $8, $9, $10
                       )"#,
                )
                .bind(job_id)
                .bind(now)
                .bind(project_id)
                .bind(if step_type.is_empty() {
                    "Bash"
                } else {
                    step_type
                })
                .bind(&command)
                .bind(json!({ "command": command, "tier": tier }))
                .bind(claim_deadline)
                .bind(ai_run_id)
                .bind(suggestion_id)
                .bind(runner_id)
                .bind(&step_id)
                .execute(pool)
                .await
                .map_err(|e| format!("failed to enqueue RunnerJob for CommandPlan: {e}"))?;
                job_id
            };

            if let Some(obj) = cmd_obj.as_object_mut() {
                obj.insert("runnerJobId".to_string(), json!(dispatched_id.to_string()));
                obj.insert("status".to_string(), json!("Pending"));
                obj.insert("executedAt".to_string(), json!(now.to_rfc3339()));
            }
            job_ids.push(dispatched_id);
        }
    }

    if let Some(obj) = plan.as_object_mut() {
        obj.insert(
            "executionStatus".to_string(),
            json!(if job_ids.is_empty() {
                "Completed"
            } else {
                "Running"
            }),
        );
    }
    Ok(job_ids)
}

/// Posts a markdown line onto `"IncidentFeed"` or `"AlertFeed"`.
pub async fn post_remediation_feed(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
    markdown: &str,
    now: DateTime<Utc>,
) {
    if let Some(inc_id) = incident_id {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId",
                   "feedInfoInMarkdown", "incidentFeedEventType", "displayColor",
                   "postedAt", "aiRunId"
               )
               VALUES ($1, $2, $2, 1, $3, $4, $5, 'AutoRemediation', '#6366f1', $2, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(inc_id)
        .bind(markdown)
        .bind(ai_run_id)
        .execute(pool)
        .await;
    } else if let Some(al_id) = alert_id {
        let _ = sqlx::query(
            r#"INSERT INTO "AlertFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "alertId",
                   "feedInfoInMarkdown", "alertFeedEventType", "displayColor",
                   "postedAt", "aiRunId"
               )
               VALUES ($1, $2, $2, 1, $3, $4, $5, 'AutoRemediation', '#6366f1', $2, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(al_id)
        .bind(markdown)
        .bind(ai_run_id)
        .execute(pool)
        .await;
    }
}

// ============================================================================
// Adaptive Autonomy Policy Helper (`AdaptiveAutonomyPolicy.ts`, #14463 #7)
// ============================================================================

/// Outcome of evaluating a `FullAuto` rule's verification history under Node's
/// `AdaptiveAutonomyPolicy` (>= 5 settled runs, < 60% verified, 24h cooldown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptiveAutonomyEvaluation {
    /// Whether the rule should be demoted from `FullAuto` to `Suggest`.
    pub should_demote: bool,
    /// Number of settled (`Verified` + `Failed`) runs considered.
    pub settled_count: u64,
    /// Number of `Verified` runs.
    pub verified_count: u64,
    /// Verified ratio (`0.0..=1.0`), `None` if `settled_count == 0`.
    pub verified_ratio: Option<f64>,
    /// Human-readable reason for audit log / feed / owner email.
    pub reason: String,
}

/// Evaluates whether a `FullAuto` rule should be demoted to `Suggest` matching
/// `packages/Common/Utils/AI/AdaptiveAutonomyPolicy.ts:52-63`.
pub fn evaluate_adaptive_autonomy_policy(
    verified_count: u64,
    failed_count: u64,
    last_demoted_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> AdaptiveAutonomyEvaluation {
    let settled_count = verified_count.saturating_add(failed_count);
    let verified_ratio = if settled_count > 0 {
        Some(verified_count as f64 / settled_count as f64)
    } else {
        None
    };

    if let Some(last) = last_demoted_at {
        if now - last < ChronoDuration::hours(ADAPTIVE_AUTONOMY_COOLDOWN_HOURS) {
            return AdaptiveAutonomyEvaluation {
                should_demote: false,
                settled_count,
                verified_count,
                verified_ratio,
                reason: "Within 24-hour adaptive autonomy demotion cooldown.".to_string(),
            };
        }
    }

    if settled_count < ADAPTIVE_AUTONOMY_MIN_SETTLED_RUNS {
        return AdaptiveAutonomyEvaluation {
            should_demote: false,
            settled_count,
            verified_count,
            verified_ratio,
            reason: format!(
                "Only {settled_count} settled runs (minimum {ADAPTIVE_AUTONOMY_MIN_SETTLED_RUNS} required)."
            ),
        };
    }

    let ratio = verified_ratio.unwrap_or(1.0);
    if ratio < ADAPTIVE_AUTONOMY_MIN_VERIFIED_RATIO {
        let pct = (ratio * 100.0).round();
        AdaptiveAutonomyEvaluation {
            should_demote: true,
            settled_count,
            verified_count,
            verified_ratio,
            reason: format!(
                "Demoted rule from FullAuto to Suggest: {verified_count}/{settled_count} ({pct}%) verified is below the 60% threshold."
            ),
        }
    } else {
        AdaptiveAutonomyEvaluation {
            should_demote: false,
            settled_count,
            verified_count,
            verified_ratio,
            reason: format!(
                "Rule kept in FullAuto: {verified_count}/{settled_count} verified meets the 60% threshold."
            ),
        }
    }
}
