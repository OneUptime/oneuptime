//! Auto-Remediation execution, plan fingerprinting, two-approver policy,
//! zero-LLM & AI-assisted rule engine (`AutoRemediationRuleEngineService.ts`),
//! and adaptive autonomy policy (`#14463` Findings 2, 3, 5, 7).

use crate::pipelines::GitOpsInspector;
use crate::toolbox::{
    enqueue_kubectl_job, enqueue_resource_command_job, EnqueueKubectlJobRequest,
    EnqueueResourceCommandJobRequest,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_telemetry::exception::sha256_hex;
use regex_automata::meta::Regex;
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

/// Ensures `"ou_jobs"` exists and inserts a durable job row (matching `ou-jobs` schema).
pub async fn enqueue_ou_job(
    pool: &PgPool,
    queue: &str,
    idempotency_key: &str,
    payload: Value,
) -> Result<Uuid, String> {
    let _ = sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
               queue TEXT NOT NULL,
               payload JSONB NOT NULL,
               status TEXT NOT NULL DEFAULT 'queued',
               run_at TIMESTAMPTZ NOT NULL DEFAULT now(),
               attempts INT NOT NULL DEFAULT 0,
               max_attempts INT NOT NULL DEFAULT 3,
               last_error TEXT,
               locked_by TEXT,
               locked_at TIMESTAMPTZ,
               lease_expires_at TIMESTAMPTZ,
               idempotency_key TEXT,
               created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
               updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
           )"#,
    )
    .execute(pool)
    .await;

    let job_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ou_jobs" (id, queue, payload, status, run_at, attempts, max_attempts, idempotency_key)
           VALUES ($1, $2, $3, 'queued', NOW(), 0, 1, $4)"#,
    )
    .bind(job_id)
    .bind(queue)
    .bind(&payload)
    .bind(idempotency_key)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to enqueue job onto '{queue}': {e}"))?;
    Ok(job_id)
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
// Auto-Remediation Rule Engine (`AutoRemediationRuleEngineService.ts`, #14463 #5)
// ============================================================================

/// Outcome of evaluating `AutoRemediationRule` rows for one incident or alert.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEvaluationOutcome {
    /// Written `AutoRemediationDecision._id`.
    pub decision_id: Uuid,
    /// `true` when an existing `WaitingForInvestigation` decision row was settled via CAS.
    pub settled_waiting_decision: bool,
    /// Decision entries recorded on `"AutoRemediationDecision"`.
    pub entries: Vec<Value>,
    /// Created `AutoRemediationSuggestion._id`s.
    pub suggestion_ids: Vec<Uuid>,
    /// Auto-started `RunbookExecution._id`s (for `FullAuto` runbook rules).
    pub started_runbook_execution_ids: Vec<Uuid>,
}

/// Evaluates enabled `"AutoRemediationRule"` rows for an Incident (including zero-LLM
/// `FullAuto` runbook execution with hourly limit + verification window) (`#14463` Finding 5).
pub async fn evaluate_rules_for_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    let subject = sqlx::query(
        r#"SELECT i."title", i."description", i."incidentSeverityId"
           FROM "Incident" i
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load incident for rule evaluation: {e}"))?
    .ok_or_else(|| format!("Incident '{incident_id}' not found in project."))?;

    let title: String = subject
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_default();
    let description: String = subject
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let severity_id: Option<Uuid> = subject.try_get("incidentSeverityId").ok().flatten();
    let monitor_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    let label_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "IncidentLabel" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    evaluate_rules_for_subject(
        pool,
        project_id,
        SubjectForRules {
            entity_type: "Incident",
            incident_id: Some(incident_id),
            alert_id: None,
            title,
            description,
            severity_id,
            monitor_ids,
            label_ids,
        },
    )
    .await
}

/// Evaluates enabled `"AutoRemediationRule"` rows for an Alert (including zero-LLM
/// `FullAuto` runbook execution with hourly limit + verification window) (`#14463` Finding 5).
pub async fn evaluate_rules_for_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    let subject = sqlx::query(
        r#"SELECT a."title", a."description", a."alertSeverityId", a."monitorId"
           FROM "Alert" a
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load alert for rule evaluation: {e}"))?
    .ok_or_else(|| format!("Alert '{alert_id}' not found in project."))?;

    let title: String = subject
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_default();
    let description: String = subject
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let severity_id: Option<Uuid> = subject.try_get("alertSeverityId").ok().flatten();
    let monitor_ids: Vec<Uuid> = subject
        .try_get::<Option<Uuid>, _>("monitorId")
        .ok()
        .flatten()
        .into_iter()
        .collect();
    let label_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "AlertLabel" WHERE "alertId" = $1"#)
            .bind(alert_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    evaluate_rules_for_subject(
        pool,
        project_id,
        SubjectForRules {
            entity_type: "Alert",
            incident_id: None,
            alert_id: Some(alert_id),
            title,
            description,
            severity_id,
            monitor_ids,
            label_ids,
        },
    )
    .await
}

struct SubjectForRules {
    entity_type: &'static str,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    title: String,
    description: String,
    severity_id: Option<Uuid>,
    monitor_ids: Vec<Uuid>,
    label_ids: Vec<Uuid>,
}

async fn evaluate_rules_for_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: SubjectForRules,
) -> Result<RuleEvaluationOutcome, String> {
    let now = Utc::now();

    // 1. Project switches (`enableAi`, `enableAutomatic{Incident,Alert}Remediation`).
    let proj = sqlx::query(
        r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi",
                  COALESCE("enableAutomaticIncidentRemediation", FALSE) AS "incRem",
                  COALESCE("enableAutomaticAlertRemediation", FALSE) AS "alertRem"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load Project switches: {e}"))?
    .ok_or_else(|| "Project not found.".to_string())?;

    let enable_ai: bool = proj.try_get("enableAi").unwrap_or(true);
    let remediation_on = if subject.entity_type == "Incident" {
        proj.try_get::<bool, _>("incRem").unwrap_or(false)
    } else {
        proj.try_get::<bool, _>("alertRem").unwrap_or(false)
    };

    if !enable_ai {
        let entries = vec![json!({ "lane": "project", "reason": "EnableAiOff" })];
        let (decision_id, settled_waiting_decision) = record_remediation_decision(
            pool,
            project_id,
            subject.incident_id,
            subject.alert_id,
            &entries,
            now,
        )
        .await?;
        return Ok(RuleEvaluationOutcome {
            decision_id,
            settled_waiting_decision,
            entries,
            suggestion_ids: Vec::new(),
            started_runbook_execution_ids: Vec::new(),
        });
    }

    if !remediation_on {
        let entries = vec![json!({ "lane": "project", "reason": "RemediationOff" })];
        let (decision_id, settled_waiting_decision) = record_remediation_decision(
            pool,
            project_id,
            subject.incident_id,
            subject.alert_id,
            &entries,
            now,
        )
        .await?;
        return Ok(RuleEvaluationOutcome {
            decision_id,
            settled_waiting_decision,
            entries,
            suggestion_ids: Vec::new(),
            started_runbook_execution_ids: Vec::new(),
        });
    }

    // 2. Existing suggestions cap (`MAX_SUGGESTIONS_PER_SUBJECT = 3`).
    let existing_count: i64 = if let Some(inc_id) = subject.incident_id {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(inc_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
    } else if let Some(al_id) = subject.alert_id {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(al_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
    } else {
        0
    };

    if existing_count >= MAX_SUGGESTIONS_PER_SUBJECT {
        let entries = vec![json!({ "lane": "rule", "reason": "SuggestionLimitReached" })];
        let (decision_id, settled_waiting_decision) = record_remediation_decision(
            pool,
            project_id,
            subject.incident_id,
            subject.alert_id,
            &entries,
            now,
        )
        .await?;
        return Ok(RuleEvaluationOutcome {
            decision_id,
            settled_waiting_decision,
            entries,
            suggestion_ids: Vec::new(),
            started_runbook_execution_ids: Vec::new(),
        });
    }

    // 3. Load enabled AutoRemediationRule rows for this entity type.
    let rules = sqlx::query(
        r#"SELECT "_id", "name", COALESCE("fixes", TRUE) AS "fixes",
                  COALESCE("executionMode", 'Suggest') AS "executionMode",
                  COALESCE("remediationAction", 'OneUptimeAI') AS "remediationAction",
                  "titlePattern", "descriptionPattern",
                  "verificationWindowMinutes",
                  COALESCE("autoResolveOnVerifiedRecovery", FALSE) AS "autoResolve"
           FROM "AutoRemediationRule"
           WHERE "projectId" = $1
             AND "triggerEntityType" = $2
             AND COALESCE("isEnabled", TRUE) = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(subject.entity_type)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load AutoRemediationRule rows: {e}"))?;

    let mut entries = Vec::new();
    let mut suggestion_ids = Vec::new();
    let mut started_exec_ids = Vec::new();
    let mut matched_any = false;
    let mut matched_fixing = false;
    let mut remaining_budget = MAX_SUGGESTIONS_PER_SUBJECT - existing_count;

    for rule in &rules {
        if remaining_budget <= 0 {
            break;
        }
        let rule_id: Uuid = rule.try_get("_id").map_err(|e| e.to_string())?;
        let rule_name: String = rule
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Rule".to_string());
        let fixes: bool = rule.try_get("fixes").unwrap_or(true);
        let exec_mode: String = rule
            .try_get::<Option<String>, _>("executionMode")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Suggest".to_string());
        let action: String = rule
            .try_get::<Option<String>, _>("remediationAction")
            .ok()
            .flatten()
            .unwrap_or_else(|| "OneUptimeAI".to_string());
        let title_pat: Option<String> = rule.try_get("titlePattern").ok().flatten();
        let desc_pat: Option<String> = rule.try_get("descriptionPattern").ok().flatten();
        let window_mins: i64 = rule
            .try_get::<Option<i32>, _>("verificationWindowMinutes")
            .ok()
            .flatten()
            .map(i64::from)
            .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES)
            .max(1);
        let auto_resolve: bool = rule.try_get("autoResolve").unwrap_or(false);

        if !rule_matches_subject(
            pool,
            rule_id,
            &subject,
            title_pat.as_deref(),
            desc_pat.as_deref(),
        )
        .await
        {
            continue;
        }
        matched_any = true;
        if !fixes {
            continue;
        }
        matched_fixing = true;

        // Fetch attached runbooks for deterministic Runbooks action or attached runbook list.
        let runbooks = sqlx::query(
            r#"SELECT r."_id", r."name"
               FROM "AutoRemediationRuleRunbook" j
               INNER JOIN "Runbook" r ON r."_id" = j."runbookId" AND r."deletedAt" IS NULL
               WHERE j."autoRemediationRuleId" = $1 AND COALESCE(r."isEnabled", TRUE) = TRUE
               ORDER BY r."name" ASC"#,
        )
        .bind(rule_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        if action == "Runbooks" || !runbooks.is_empty() {
            for rb in runbooks {
                if remaining_budget <= 0 {
                    break;
                }
                let rb_id: Uuid = rb.try_get("_id").map_err(|e| e.to_string())?;
                let rb_name: String = rb
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "Runbook".to_string());

                // Check hourly FullAuto circuit breaker.
                let mut effective_mode = exec_mode.clone();
                if effective_mode == "FullAuto" {
                    let recent_auto: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
                           WHERE "autoRemediationRuleId" = $1
                             AND "status" = 'AutoExecuted'
                             AND "createdAt" >= $2
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(rule_id)
                    .bind(now - ChronoDuration::hours(1))
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0);
                    if recent_auto >= MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
                        effective_mode = "Suggest".to_string();
                        entries.push(json!({
                            "lane": "rule",
                            "reason": "HourlyLimitReached",
                            "ruleId": rule_id.to_string(),
                            "ruleName": rule_name,
                        }));
                    }
                }

                let sug_id = Uuid::new_v4();
                let rule_snap: String = rule_name.chars().take(100).collect();
                let rb_snap: String = rb_name.chars().take(100).collect();

                if effective_mode == "FullAuto" {
                    let exec_id = start_runbook_execution_in_pg(
                        pool,
                        project_id,
                        rb_id,
                        subject.incident_id,
                        subject.alert_id,
                        "AutoRemediation",
                        None,
                    )
                    .await?;
                    let verify_deadline = now + ChronoDuration::minutes(window_mins);
                    sqlx::query(
                        r#"INSERT INTO "AutoRemediationSuggestion" (
                               "_id", "createdAt", "updatedAt", "version", "projectId",
                               "autoRemediationRuleId", "ruleNameSnapshot",
                               "incidentId", "alertId",
                               "runbookId", "runbookNameSnapshot",
                               "status", "executionMode", "suggestionType",
                               "runbookExecutionId", "verificationStatus", "verificationDeadlineAt",
                               "verificationWindowMinutes", "autoResolveOnRecovery",
                               "rationaleMarkdown"
                           )
                           VALUES (
                               $1, $2, $2, 1, $3,
                               $4, $5,
                               $6, $7,
                               $8, $9,
                               'AutoExecuted', 'FullAuto', 'Runbook',
                               $10, 'Pending', $11,
                               $12, $13,
                               $14
                           )"#,
                    )
                    .bind(sug_id)
                    .bind(now)
                    .bind(project_id)
                    .bind(rule_id)
                    .bind(&rule_snap)
                    .bind(subject.incident_id)
                    .bind(subject.alert_id)
                    .bind(rb_id)
                    .bind(&rb_snap)
                    .bind(exec_id)
                    .bind(verify_deadline)
                    .bind(i32::try_from(window_mins).unwrap_or(15))
                    .bind(auto_resolve)
                    .bind(format!(
                        "Matched Full Auto rule '{rule_name}'; automatically started runbook '{rb_name}'."
                    ))
                    .execute(pool)
                    .await
                    .map_err(|e| format!("failed to insert FullAuto suggestion: {e}"))?;

                    post_remediation_feed(
                        pool,
                        project_id,
                        subject.incident_id,
                        subject.alert_id,
                        None,
                        &format!(
                            "OneUptime AI automatically started runbook **{rb_name}** (rule: **{rule_name}**)."
                        ),
                        now,
                    )
                    .await;

                    suggestion_ids.push(sug_id);
                    started_exec_ids.push(exec_id);
                    remaining_budget -= 1;
                    entries.push(json!({
                        "lane": "rule",
                        "reason": "FullAutoRunbookStarted",
                        "ruleId": rule_id.to_string(),
                        "ruleName": rule_name,
                        "runbookId": rb_id.to_string(),
                        "runbookName": rb_name,
                        "runbookExecutionId": exec_id.to_string(),
                    }));
                } else {
                    sqlx::query(
                        r#"INSERT INTO "AutoRemediationSuggestion" (
                               "_id", "createdAt", "updatedAt", "version", "projectId",
                               "autoRemediationRuleId", "ruleNameSnapshot",
                               "incidentId", "alertId",
                               "runbookId", "runbookNameSnapshot",
                               "status", "executionMode", "suggestionType",
                               "verificationWindowMinutes", "autoResolveOnRecovery",
                               "rationaleMarkdown"
                           )
                           VALUES (
                               $1, $2, $2, 1, $3,
                               $4, $5,
                               $6, $7,
                               $8, $9,
                               'Suggested', 'Suggest', 'Runbook',
                               $10, $11,
                               $12
                           )"#,
                    )
                    .bind(sug_id)
                    .bind(now)
                    .bind(project_id)
                    .bind(rule_id)
                    .bind(&rule_snap)
                    .bind(subject.incident_id)
                    .bind(subject.alert_id)
                    .bind(rb_id)
                    .bind(&rb_snap)
                    .bind(i32::try_from(window_mins).unwrap_or(15))
                    .bind(auto_resolve)
                    .bind(format!(
                        "Matched rule '{rule_name}'; suggested runbook '{rb_name}' for approval."
                    ))
                    .execute(pool)
                    .await
                    .map_err(|e| format!("failed to insert Suggest suggestion: {e}"))?;

                    suggestion_ids.push(sug_id);
                    remaining_budget -= 1;
                    entries.push(json!({
                        "lane": "rule",
                        "reason": "RunbookSuggested",
                        "ruleId": rule_id.to_string(),
                        "ruleName": rule_name,
                        "runbookId": rb_id.to_string(),
                        "runbookName": rb_name,
                    }));
                }
            }
        } else {
            // OneUptime AI picks the runbook: a Planning fix, and the RemediationPlan run that
            // picks it (Node's `startAiPlanning`).
            let run_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIRun" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "runType", "status", "attemptCount", "handedBackCount",
                       "triggeredByIncidentId", "triggeredByAlertId"
                   )
                   VALUES ($1, $2, $2, 1, $3, 'RemediationPlan', 'Queued', 0, 0, $4, $5)"#,
            )
            .bind(run_id)
            .bind(now)
            .bind(project_id)
            .bind(subject.incident_id)
            .bind(subject.alert_id)
            .execute(pool)
            .await
            .map_err(|e| format!("failed to insert RemediationPlan AIRun: {e}"))?;

            let _ = enqueue_ou_job(
                pool,
                "AIInvestigation",
                &format!("ai-investigation:{run_id}"),
                json!({
                    "jobName": "RunAIInvestigation",
                    "runId": run_id.to_string(),
                    "aiRunId": run_id.to_string(),
                    "projectId": project_id.to_string(),
                    "runType": "RemediationPlan",
                }),
            )
            .await;

            let sug_id = Uuid::new_v4();
            let rule_snap: String = rule_name.chars().take(100).collect();
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "autoRemediationRuleId", "ruleNameSnapshot",
                       "incidentId", "alertId",
                       "status", "executionMode", "suggestionType", "aiRunId",
                       "verificationWindowMinutes", "autoResolveOnRecovery"
                   )
                   VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, 'Planning', $8, 'Runbook', $9, $10, $11)"#,
            )
            .bind(sug_id)
            .bind(now)
            .bind(project_id)
            .bind(rule_id)
            .bind(&rule_snap)
            .bind(subject.incident_id)
            .bind(subject.alert_id)
            .bind(&exec_mode)
            .bind(run_id)
            .bind(i32::try_from(window_mins).unwrap_or(15))
            .bind(auto_resolve)
            .execute(pool)
            .await
            .map_err(|e| format!("failed to insert Planning suggestion: {e}"))?;

            suggestion_ids.push(sug_id);
            remaining_budget -= 1;
            entries.push(json!({
                "lane": "rule",
                "reason": "AiPlanningStarted",
                "ruleId": rule_id.to_string(),
                "ruleName": rule_name,
                "aiRunId": run_id.to_string(),
            }));
        }
    }

    if !matched_any {
        entries.push(json!({
            "lane": "rule",
            "reason": "NotMatchedByAnyRule",
            "rulesChecked": rules.len(),
        }));
    } else if !matched_fixing {
        entries.push(json!({
            "lane": "rule",
            "reason": "MatchedRulesDoNotFix",
            "rulesChecked": rules.len(),
        }));
    }

    let (decision_id, settled_waiting_decision) = record_remediation_decision(
        pool,
        project_id,
        subject.incident_id,
        subject.alert_id,
        &entries,
        now,
    )
    .await?;
    Ok(RuleEvaluationOutcome {
        decision_id,
        settled_waiting_decision,
        entries,
        suggestion_ids,
        started_runbook_execution_ids: started_exec_ids,
    })
}

async fn rule_matches_subject(
    pool: &PgPool,
    rule_id: Uuid,
    subject: &SubjectForRules,
    title_pattern: Option<&str>,
    description_pattern: Option<&str>,
) -> bool {
    if let Some(pat) = title_pattern.map(str::trim).filter(|s| !s.is_empty()) {
        match Regex::new(pat) {
            Ok(re) if re.is_match(&subject.title) => {}
            _ => return false,
        }
    }
    if let Some(pat) = description_pattern.map(str::trim).filter(|s| !s.is_empty()) {
        match Regex::new(pat) {
            Ok(re) if re.is_match(&subject.description) => {}
            _ => return false,
        }
    }

    // Monitor filter (empty = wildcard).
    let rule_monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "AutoRemediationRuleMonitor" WHERE "autoRemediationRuleId" = $1"#,
    )
    .bind(rule_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    if !rule_monitors.is_empty()
        && !subject
            .monitor_ids
            .iter()
            .any(|m| rule_monitors.contains(m))
    {
        return false;
    }

    // Severity filter (empty = wildcard).
    let sev_table = if subject.entity_type == "Incident" {
        ("AutoRemediationRuleIncidentSeverity", "incidentSeverityId")
    } else {
        ("AutoRemediationRuleAlertSeverity", "alertSeverityId")
    };
    let sev_sql = format!(
        r#"SELECT "{}" FROM "{}" WHERE "autoRemediationRuleId" = $1"#,
        sev_table.1, sev_table.0
    );
    let rule_sevs: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sev_sql.as_str()))
        .bind(rule_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    if !rule_sevs.is_empty() && !subject.severity_id.is_some_and(|s| rule_sevs.contains(&s)) {
        return false;
    }

    // Label filter (empty = wildcard).
    let rule_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "AutoRemediationRuleLabel" WHERE "autoRemediationRuleId" = $1"#,
    )
    .bind(rule_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rule_labels.is_empty() || subject.label_ids.iter().any(|l| rule_labels.contains(l))
}

async fn record_remediation_decision(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    entries: &[Value],
    now: DateTime<Utc>,
) -> Result<(Uuid, bool), String> {
    let entries_val = Value::Array(entries.to_vec());

    // Prefer atomically settling an existing WaitingForInvestigation decision row for this subject.
    let settled_id: Option<Uuid> = if let Some(inc_id) = incident_id {
        sqlx::query_scalar(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = 'Evaluated',
                   "entries" = $3,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = (
                   SELECT "_id" FROM "AutoRemediationDecision"
                   WHERE "projectId" = $1
                     AND "incidentId" = $2
                     AND "stage" = 'WaitingForInvestigation'
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 1
               )
                 AND "stage" = 'WaitingForInvestigation'
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(inc_id)
        .bind(&entries_val)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to settle WaitingForInvestigation decision: {e}"))?
    } else if let Some(al_id) = alert_id {
        sqlx::query_scalar(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = 'Evaluated',
                   "entries" = $3,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = (
                   SELECT "_id" FROM "AutoRemediationDecision"
                   WHERE "projectId" = $1
                     AND "alertId" = $2
                     AND "stage" = 'WaitingForInvestigation'
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 1
               )
                 AND "stage" = 'WaitingForInvestigation'
               RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(al_id)
        .bind(&entries_val)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to settle WaitingForInvestigation decision: {e}"))?
    } else {
        None
    };

    if let Some(existing_id) = settled_id {
        return Ok((existing_id, true));
    }

    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationDecision" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "incidentId", "alertId", "stage", "entries"
           )
           VALUES ($1, $2, $2, 1, $3, $4, $5, 'Evaluated', $6)"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(incident_id)
    .bind(alert_id)
    .bind(&entries_val)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert AutoRemediationDecision: {e}"))?;
    Ok((id, false))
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
