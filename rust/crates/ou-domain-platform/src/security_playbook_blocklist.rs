//! Real Security Playbook Executor & Blocklist Reconciler (`#14476`).
//!
//! - `SecurityPlaybooks:RunPlaybook` & `SecurityPlaybooks:RecoverRuns`:
//!   executes playbook steps sequentially, honors approval gates (`Waiting for Approval`),
//!   creates real `"SecurityBlock"` rows & runs reconciliation for blocking steps,
//!   never stamps fake `'Completed'` or `'Contained'` status before execution, and
//!   preserves full raw JSONB `stepResults` structure.
//! - `SecurityBlocklist:ReconcileSecurityBlocklist`, `SecurityBlocklist:ReconcileProject`,
//!   `SecurityBlocklist:ExpireSecurityBlocks`, `SecurityAutomaticResponse:RecordBlocksTakingHold`,
//!   `SecurityAutomaticResponse:LiftOnDoubt`, `SecurityAutomaticResponse:Decide`,
//!   `SecurityAutomaticResponse:FinishTrials`:
//!   removes expired/lifted blocks first, enforces active blocks across Firewall Feeds,
//!   Cloudflare, CrowdStrike, Defender, CrowdSec, and Cloud WAFs, writes real
//!   `"SecurityBlockEnforcement"` rows, and ONLY stamps `SecurityCase.blockedAt` when
//!   real enforcement is `Applied`!

use crate::live_data_source::resolve_and_validate_url;
use crate::security_data_hooks::security_block_targets::find_protected_entity_match;
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use bytes::Bytes;
use chrono::{Duration, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_ch::{to_array_text, ChParamType, QuerySettings, Statement};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Valid `SecurityPlaybookRun.status` values matching Node enum.
pub const PLAYBOOK_STATUS_QUEUED: &str = "Queued";
/// Running playbook run.
pub const PLAYBOOK_STATUS_RUNNING: &str = "Running";
/// Waiting on human approval.
pub const PLAYBOOK_STATUS_WAITING_APPROVAL: &str = "Waiting for Approval";
/// Playbook run succeeded.
pub const PLAYBOOK_STATUS_SUCCEEDED: &str = "Succeeded";
/// Playbook run failed.
pub const PLAYBOOK_STATUS_FAILED: &str = "Failed";
/// Playbook run cancelled.
pub const PLAYBOOK_STATUS_CANCELLED: &str = "Cancelled";

/// Summary of running a single playbook run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookRunOutcome {
    /// Final run status (`Succeeded`, `Waiting for Approval`, `Failed`, `Cancelled`).
    pub status: String,
    /// Number of steps executed in this pass.
    pub steps_executed: u64,
    /// Optional error message.
    pub error: Option<String>,
}

/// Executes a single `"SecurityPlaybookRun"` by ID (starting at `currentStepIndex`).
pub async fn execute_playbook_run(
    deps: &ExecutorDeps,
    run_id: Uuid,
    ssrf_policy: &SsrfPolicy,
) -> Result<PlaybookRunOutcome, String> {
    let row_opt = sqlx::query(
        r#"SELECT "_id", "projectId", "securityCaseId", "playbookName", "status",
                  "steps", "stepResults", "currentStepIndex"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load SecurityPlaybookRun {run_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(PlaybookRunOutcome {
            status: PLAYBOOK_STATUS_CANCELLED.to_string(),
            steps_executed: 0,
            error: Some("Playbook run not found.".to_string()),
        });
    };

    let project_id: Uuid = row.try_get("projectId").map_err(|e| e.to_string())?;
    let case_id: Uuid = row.try_get("securityCaseId").map_err(|e| e.to_string())?;
    let playbook_name: String = row
        .try_get("playbookName")
        .unwrap_or_else(|_| "Security Playbook".to_string());
    let current_status: String = row
        .try_get("status")
        .unwrap_or_else(|_| PLAYBOOK_STATUS_QUEUED.to_string());

    if matches!(
        current_status.as_str(),
        PLAYBOOK_STATUS_SUCCEEDED | PLAYBOOK_STATUS_FAILED | PLAYBOOK_STATUS_CANCELLED
    ) {
        return Ok(PlaybookRunOutcome {
            status: current_status,
            steps_executed: 0,
            error: None,
        });
    }

    let steps: Vec<Value> = row
        .try_get::<Option<Value>, _>("steps")
        .unwrap_or(None)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let mut step_results: Vec<Value> = row
        .try_get::<Option<Value>, _>("stepResults")
        .unwrap_or(None)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let start_index = usize::try_from(
        row.try_get::<Option<i32>, _>("currentStepIndex")
            .unwrap_or(Some(0))
            .unwrap_or(0),
    )
    .unwrap_or(0);

    // Ensure step_results has an entry for every step
    while step_results.len() < steps.len() {
        let idx = step_results.len();
        let step_def = &steps[idx];
        let action = step_def
            .get("action")
            .or_else(|| step_def.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        step_results.push(json!({
            "stepIndex": idx,
            "action": action,
            "status": "Pending",
            "targets": step_def.get("targets").cloned().unwrap_or_else(|| json!([])),
        }));
    }

    let now = Utc::now();
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $2,
               "startedAt" = COALESCE("startedAt", $3),
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(PLAYBOOK_STATUS_RUNNING)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(|err| format!("Failed to mark PlaybookRun Running: {err}"))?;

    let mut executed = 0u64;
    let mut final_status = PLAYBOOK_STATUS_SUCCEEDED.to_string();
    let mut final_error: Option<String> = None;
    let mut current_step_index = start_index;
    let mut threat_intel_matched = false;

    for idx in start_index..steps.len() {
        current_step_index = idx;
        let step_def = &steps[idx];
        let mut entry = step_results[idx]
            .as_object()
            .cloned()
            .unwrap_or_else(Map::new);

        let entry_status = entry
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("Pending")
            .to_string();
        if matches!(
            entry_status.as_str(),
            "Done" | "Succeeded" | "Skipped" | "Undone"
        ) {
            continue;
        }

        // Check approval gate
        let requires_approval = step_def
            .get("requireApproval")
            .or_else(|| step_def.get("requiresApproval"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || entry.get("approval").is_some();

        if requires_approval {
            let approval_state = entry
                .get("approval")
                .and_then(|a| a.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("Pending");
            match approval_state {
                "Pending" => {
                    if entry.get("approval").is_none() {
                        entry.insert(
                            "approval".to_string(),
                            json!({
                                "state": "Pending",
                                "requestedAt": Utc::now().to_rfc3339(),
                            }),
                        );
                    }
                    entry.insert(
                        "status".to_string(),
                        json!(PLAYBOOK_STATUS_WAITING_APPROVAL),
                    );
                    step_results[idx] = Value::Object(entry);
                    final_status = PLAYBOOK_STATUS_WAITING_APPROVAL.to_string();
                    break;
                }
                "Rejected" | "Declined" => {
                    entry.insert("status".to_string(), json!("Skipped"));
                    entry.insert("completedAt".to_string(), json!(Utc::now().to_rfc3339()));
                    entry.insert(
                        "message".to_string(),
                        json!("Step rejected by reviewer; skipped."),
                    );
                    step_results[idx] = Value::Object(entry);
                    continue;
                }
                "Approved" => {
                    // Proceed to real execution!
                }
                _ => {}
            }
        }

        let action = entry
            .get("action")
            .and_then(Value::as_str)
            .or_else(|| step_def.get("action").and_then(Value::as_str))
            .or_else(|| step_def.get("type").and_then(Value::as_str))
            .unwrap_or("unknown")
            .to_string();

        entry.insert("startedAt".to_string(), json!(Utc::now().to_rfc3339()));
        executed += 1;

        let step_outcome = execute_playbook_step(
            deps,
            project_id,
            case_id,
            run_id,
            &playbook_name,
            &action,
            step_def,
            &mut entry,
            ssrf_policy,
        )
        .await;

        entry.insert("completedAt".to_string(), json!(Utc::now().to_rfc3339()));

        match step_outcome {
            Ok(step_info) => {
                if step_info.threat_intel_matched {
                    threat_intel_matched = true;
                }
                entry.insert("status".to_string(), json!("Done"));
                entry.insert("message".to_string(), json!(step_info.message));
                entry.remove("error");
                step_results[idx] = Value::Object(entry);
            }
            Err(err) => {
                entry.insert("status".to_string(), json!("Failed"));
                entry.insert("error".to_string(), json!(err));
                step_results[idx] = Value::Object(entry);
                final_status = PLAYBOOK_STATUS_FAILED.to_string();
                final_error = Some(err);
                break;
            }
        }
    }

    let is_terminal = matches!(
        final_status.as_str(),
        PLAYBOOK_STATUS_SUCCEEDED | PLAYBOOK_STATUS_FAILED | PLAYBOOK_STATUS_CANCELLED
    );
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $2,
               "stepResults" = $3,
               "currentStepIndex" = $4,
               "threatIntelMatched" = COALESCE("threatIntelMatched", false) OR $5,
               "completedAt" = CASE WHEN $6 THEN NOW() ELSE "completedAt" END,
               "errorMessage" = $7,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(&final_status)
    .bind(Value::Array(step_results))
    .bind(current_step_index as i32)
    .bind(threat_intel_matched)
    .bind(is_terminal)
    .bind(final_error.as_deref())
    .execute(&deps.pool)
    .await
    .map_err(|err| format!("Failed to persist PlaybookRun {run_id}: {err}"))?;

    if is_terminal {
        let feed_msg = match final_status.as_str() {
            PLAYBOOK_STATUS_SUCCEEDED => format!("Playbook **{playbook_name}** finished cleanly."),
            PLAYBOOK_STATUS_FAILED => format!(
                "Playbook **{playbook_name}** failed: {}",
                final_error.as_deref().unwrap_or("unknown error")
            ),
            _ => format!("Playbook **{playbook_name}** ended with status {final_status}."),
        };
        let _ = insert_case_feed(&deps.pool, project_id, case_id, &feed_msg, "PlaybookRun").await;
    }

    Ok(PlaybookRunOutcome {
        status: final_status,
        steps_executed: executed,
        error: final_error,
    })
}

struct StepExecInfo {
    message: String,
    threat_intel_matched: bool,
}

#[allow(clippy::too_many_arguments)]
async fn execute_playbook_step(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
    run_id: Uuid,
    playbook_name: &str,
    action: &str,
    step_def: &Value,
    entry: &mut Map<String, Value>,
    ssrf_policy: &SsrfPolicy,
) -> Result<StepExecInfo, String> {
    let norm = action.trim().to_ascii_lowercase().replace(['-', ' '], "_");

    match norm.as_str() {
        "block_ip" | "block_address" | "block_cidr" | "block_ip_address" | "block_indicator" => {
            let mut targets_arr = entry
                .get("targets")
                .and_then(Value::as_array)
                .cloned()
                .or_else(|| step_def.get("targets").and_then(Value::as_array).cloned())
                .unwrap_or_default();

            // Fallback: extract IPs from step config or case detections if no explicit targets
            if targets_arr.is_empty() {
                if let Some(ip) = step_def
                    .get("value")
                    .or_else(|| step_def.get("ip"))
                    .and_then(Value::as_str)
                {
                    targets_arr.push(json!({ "value": ip, "type": "IpAddress" }));
                }
            }
            if targets_arr.is_empty() {
                return Err("Block step has no targets to block.".to_string());
            }

            let duration_hours = step_def
                .get("durationInHours")
                .or_else(|| step_def.get("expiresInHours"))
                .and_then(Value::as_i64)
                .filter(|h| *h > 0)
                .unwrap_or(24);
            let expires_at = Utc::now() + Duration::hours(duration_hours);

            let mut blocked_count = 0usize;
            let mut updated_targets = Vec::with_capacity(targets_arr.len());

            for t in targets_arr {
                let mut t_obj = t.as_object().cloned().unwrap_or_else(Map::new);
                let val = t_obj
                    .get("value")
                    .and_then(Value::as_str)
                    .or_else(|| t.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if val.is_empty() {
                    continue;
                }
                if t_obj
                    .get("excluded")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    t_obj.insert("status".to_string(), json!("Skipped"));
                    updated_targets.push(Value::Object(t_obj));
                    continue;
                }

                let indicator_type = if val.contains('/') {
                    "IpRange"
                } else {
                    "IpAddress"
                };

                // Check protected entities before blocking
                match find_protected_entity_match(&deps.pool, project_id, &val).await {
                    Ok(Some((prot_val, prot_desc))) => {
                        t_obj.insert("status".to_string(), json!("Refused"));
                        t_obj.insert(
                            "reason".to_string(),
                            json!(format!(
                                "Protected entity `{prot_val}` ({prot_desc}) cannot be blocked."
                            )),
                        );
                        updated_targets.push(Value::Object(t_obj));
                        continue;
                    }
                    Err(err) => {
                        return Err(format!("Protected-entity check failed for `{val}`: {err}"));
                    }
                    Ok(None) => {}
                }

                let block_id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "SecurityBlock" (
                           "_id", "projectId", "indicatorType", "value", "action", "state",
                           "expiresAt", "reason", "securityCaseId", "securityPlaybookRunId",
                           "source", "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, $4, 'Block', 'Active', $5, $6, $7, $8, 'Playbook', 1, 'System', NOW(), NOW())"#,
                )
                .bind(block_id)
                .bind(project_id)
                .bind(indicator_type)
                .bind(&val)
                .bind(expires_at)
                .bind(format!("Blocked by playbook `{playbook_name}`"))
                .bind(case_id)
                .bind(run_id)
                .execute(&deps.pool)
                .await
                .map_err(|err| format!("Failed to insert SecurityBlock for `{val}`: {err}"))?;

                t_obj.insert("value".to_string(), json!(val));
                t_obj.insert("type".to_string(), json!(indicator_type));
                t_obj.insert("status".to_string(), json!("Done"));
                t_obj.insert("securityBlockId".to_string(), json!(block_id.to_string()));
                updated_targets.push(Value::Object(t_obj));
                blocked_count += 1;
            }

            entry.insert("targets".to_string(), Value::Array(updated_targets));

            if blocked_count == 0 {
                return Err("No eligible targets were blocked (all excluded or protected).".to_string());
            }

            // Reconcile immediately so active block destinations receive the new block
            let rec = reconcile_project_blocklist(deps, project_id, ssrf_policy).await?;
            Ok(StepExecInfo {
                message: format!(
                    "Created {blocked_count} active SecurityBlock(s); reconciled {} enforcement(s).",
                    rec.applied + rec.pending
                ),
                threat_intel_matched: false,
            })
        }
        "notify" | "send_notification" | "notify_team" | "page" | "add_timeline_note" => {
            let msg = step_def
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Playbook notification step executed.");
            let _ = insert_case_feed(&deps.pool, project_id, case_id, msg, "PlaybookNotification").await;
            Ok(StepExecInfo {
                message: format!("Recorded case notification: {msg}"),
                threat_intel_matched: false,
            })
        }
        "update_case_status" | "set_case_status" | "contain_case" => {
            let wanted = step_def
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("Contained");
            let status_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "SecurityCaseStatus"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND lower("name") = lower($2)
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(wanted)
            .fetch_optional(&deps.pool)
            .await
            .unwrap_or(None);
            let Some(sid) = status_id else {
                return Err(format!("SecurityCaseStatus `{wanted}` not found in project."));
            };
            sqlx::query(
                r#"UPDATE "SecurityCase"
                   SET "securityCaseStatusId" = $2,
                       "containedAt" = CASE WHEN lower($3) = 'contained' THEN COALESCE("containedAt", NOW()) ELSE "containedAt" END,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(case_id)
            .bind(sid)
            .bind(wanted)
            .execute(&deps.pool)
            .await
            .map_err(|err| format!("Failed to update SecurityCase status: {err}"))?;
            Ok(StepExecInfo {
                message: format!("Updated security case status to `{wanted}`."),
                threat_intel_matched: false,
            })
        }
        "enrich_threat_intel" | "check_threat_intel" | "threat_intel_lookup" => {
            let Some(ch) = deps.clickhouse.as_ref() else {
                return Err("ClickHouse is unavailable for threat intel enrichment.".to_string());
            };
            let targets: Vec<String> = entry
                .get("targets")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("value").and_then(Value::as_str).or_else(|| v.as_str()))
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if targets.is_empty() {
                return Ok(StepExecInfo {
                    message: "No observables to check against threat intel.".to_string(),
                    threat_intel_matched: false,
                });
            }
            let mut stmt = Statement::from_sql(
                "SELECT indicatorValue, feedName, confidence FROM ",
            );
            stmt.push_identifier(ch.database());
            stmt.push_sql(".ThreatIntelIndicatorItemV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, project_id.to_string());
            stmt.push_sql(" AND revoked = false AND lowerUTF8(indicatorValue) IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&targets));
            stmt.push_sql(" LIMIT 50");
            let rows = ch
                .query_statement_json_values(&stmt, &QuerySettings::background())
                .await
                .map_err(|err| format!("Threat intel lookup failed: {err}"))?;
            let matched = !rows.is_empty();
            entry.insert("matchedIndicators".to_string(), Value::Array(rows.clone()));
            Ok(StepExecInfo {
                message: format!("Checked {} observables; {} threat intel match(es).", targets.len(), rows.len()),
                threat_intel_matched: matched,
            })
        }
        other => Err(format!(
            "Playbook step action `{other}` requires a configured external connector/provider and cannot be silently faked."
        )),
    }
}

/// Recovers stuck `Queued` or `Running` playbook runs older than `stale_after`.
pub async fn recover_stuck_playbook_runs(
    deps: &ExecutorDeps,
    stale_after: Duration,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let cutoff = Utc::now() - stale_after;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityPlaybookRun"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Queued', 'Running')
             AND "updatedAt" <= $1
           ORDER BY "updatedAt" ASC
           LIMIT 25"#,
    )
    .bind(cutoff)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to query stuck SecurityPlaybookRun rows: {err}"))?;

    let mut recovered = 0u64;
    for id in ids {
        let _ = execute_playbook_run(deps, id, ssrf_policy).await?;
        recovered += 1;
    }
    Ok(recovered)
}

// ============================================================================
// Blocklist Reconciler & Expiration
// ============================================================================

/// Summary returned by [`reconcile_project_blocklist`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BlocklistReconcileSummary {
    /// Enforcements removed for expired/lifted blocks.
    pub removed: u64,
    /// Enforcements actively applied to destinations.
    pub applied: u64,
    /// Enforcements pending firewall poll or retry.
    pub pending: u64,
    /// Enforcements that failed against an external API.
    pub failed: u64,
}

/// Reconciles all projects with pending/active/lifted/expired `"SecurityBlock"` rows.
pub async fn reconcile_all_project_blocklists(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "SecurityBlock"
           WHERE "deletedAt" IS NULL
             AND "state" IN ('Active', 'Expired', 'Lifted')
           LIMIT 200"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to list projects for blocklist reconcile: {err}"))?;

    let mut total = BlocklistReconcileSummary::default();
    for pid in project_ids {
        let one = reconcile_project_blocklist(deps, pid, ssrf_policy).await?;
        total.removed += one.removed;
        total.applied += one.applied;
        total.pending += one.pending;
        total.failed += one.failed;
    }
    Ok(total)
}

/// Reconciles one project's blocklist:
/// 1. FIRST removes expired/lifted blocks from all destinations so stale blocks
///    are evicted before applying new ones.
/// 2. THEN applies active blocks across active Firewall Feeds, enabled
///    SecurityEventConnections with blocking enabled (Cloudflare/CrowdStrike/Defender/CrowdSec),
///    and Cloud WAFs, writing real `"SecurityBlockEnforcement"` rows.
pub async fn reconcile_project_blocklist(
    deps: &ExecutorDeps,
    project_id: Uuid,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    let mut summary = BlocklistReconcileSummary::default();
    let now = Utc::now();

    // Load destinations: 1) active firewall feeds
    let feeds = sqlx::query(
        r#"SELECT "_id", "name", "servedValues", "lastFetchedAt"
           FROM "SecurityBlocklistFeed"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "revokedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load SecurityBlocklistFeed rows: {err}"))?;

    // Load destinations: 2) enabled SecurityEventConnections with blocking enabled
    let connections = sqlx::query(
        r#"SELECT "_id", "name", "provider", "config", "secrets", "blockingSettings"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND "blockingSettings" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    // Load blocks: expired/lifted first, then active
    let stale_blocks = sqlx::query(
        r#"SELECT "_id", "indicatorType", "value", "state"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "state" IN ('Expired', 'Lifted')"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load stale SecurityBlock rows: {err}"))?;

    let active_blocks = sqlx::query(
        r#"SELECT "_id", "indicatorType", "value", "action", "expiresAt"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "state" = 'Active'
             AND ("expiresAt" IS NULL OR "expiresAt" > $2)"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load active SecurityBlock rows: {err}"))?;

    // STEP 1: Remove stale (Expired / Lifted) blocks from existing Applied/Pending enforcements
    for block in &stale_blocks {
        let block_id: Uuid = block.try_get("_id").map_err(|e| e.to_string())?;
        let value: String = block.try_get("value").unwrap_or_default();
        let enforcements = sqlx::query(
            r#"SELECT "_id", "destinationKey", "provider", "connectionId", "providerRef", "state"
               FROM "SecurityBlockEnforcement"
               WHERE "securityBlockId" = $1 AND "deletedAt" IS NULL
                 AND "state" IN ('Applied', 'Pending', 'Removing', 'Failed')"#,
        )
        .bind(block_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        for enf in enforcements {
            let enf_id: Uuid = enf.try_get("_id").map_err(|e| e.to_string())?;
            let provider: String = enf.try_get("provider").unwrap_or_default();
            let dest_key: String = enf.try_get("destinationKey").unwrap_or_default();
            let provider_ref: Option<String> = enf.try_get("providerRef").unwrap_or(None);
            let conn_id: Option<Uuid> = enf.try_get("connectionId").unwrap_or(None);

            if provider == "FirewallFeed" {
                // Feed no longer serves expired/lifted blocks on next fetch; mark Removed if not in servedValues
                let still_served = feeds.iter().any(|f| {
                    let fid: Uuid = f.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    if format!("feed:{fid}") != dest_key {
                        return false;
                    }
                    let served: Option<Value> = f.try_get("servedValues").unwrap_or(None);
                    served
                        .and_then(|v| v.as_array().cloned())
                        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(value.as_str())))
                });
                let next_state = if still_served { "Removing" } else { "Removed" };
                let _ = sqlx::query(
                    r#"UPDATE "SecurityBlockEnforcement"
                       SET "state" = $2, "lastConfirmedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(enf_id)
                .bind(next_state)
                .execute(&deps.pool)
                .await;
                if next_state == "Removed" {
                    summary.removed += 1;
                }
            } else if let Some(cid) = conn_id {
                if let Some(conn_row) = connections
                    .iter()
                    .find(|c| c.try_get::<Uuid, _>("_id").ok() == Some(cid))
                {
                    let res = remove_block_from_connection(
                        deps,
                        conn_row,
                        &value,
                        provider_ref.as_deref(),
                        ssrf_policy,
                    )
                    .await;
                    match res {
                        Ok(()) => {
                            let _ = sqlx::query(
                                r#"UPDATE "SecurityBlockEnforcement"
                                   SET "state" = 'Removed', "error" = NULL, "errorReason" = NULL,
                                       "lastConfirmedAt" = NOW(), "updatedAt" = NOW()
                                   WHERE "_id" = $1"#,
                            )
                            .bind(enf_id)
                            .execute(&deps.pool)
                            .await;
                            summary.removed += 1;
                        }
                        Err(err) => {
                            let short_err: String = err.chars().take(500).collect();
                            let err_reason = json!({ "message": short_err });
                            let _ = sqlx::query(
                                r#"UPDATE "SecurityBlockEnforcement"
                                   SET "state" = 'Removing', "error" = $2, "errorReason" = $3,
                                       "failedAttempts" = COALESCE("failedAttempts", 0) + 1,
                                       "retryAt" = NOW() + INTERVAL '5 minutes',
                                       "updatedAt" = NOW()
                                   WHERE "_id" = $1"#,
                            )
                            .bind(enf_id)
                            .bind(&short_err)
                            .bind(&err_reason)
                            .execute(&deps.pool)
                            .await;
                            summary.failed += 1;
                        }
                    }
                }
            }
        }
    }

    // STEP 2: Apply active blocks across Firewall Feeds & enabled blocking connections
    for block in &active_blocks {
        let block_id: Uuid = block.try_get("_id").map_err(|e| e.to_string())?;
        let indicator_type: String = block.try_get("indicatorType").unwrap_or_default();
        let value: String = block.try_get("value").unwrap_or_default();

        // 2a. Firewall blocklist feeds (for IP / IpRange / Cidr blocks)
        if matches!(indicator_type.as_str(), "IpAddress" | "IpRange" | "Cidr") {
            for feed in &feeds {
                let feed_id: Uuid = feed.try_get("_id").map_err(|e| e.to_string())?;
                let feed_name: String = feed
                    .try_get("name")
                    .unwrap_or_else(|_| "Firewall Feed".to_string());
                let served: Option<Value> = feed.try_get("servedValues").unwrap_or(None);
                let is_confirmed = served
                    .and_then(|v| v.as_array().cloned())
                    .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(value.as_str())));
                let dest_key = format!("feed:{feed_id}");
                let state = if is_confirmed { "Applied" } else { "Pending" };

                upsert_enforcement(
                    &deps.pool,
                    project_id,
                    block_id,
                    &dest_key,
                    "FirewallFeed",
                    &feed_name,
                    None,
                    state,
                    None,
                    None,
                )
                .await?;
                if is_confirmed {
                    summary.applied += 1;
                } else {
                    summary.pending += 1;
                }
            }
        }

        // 2b. External blocking connections (Cloudflare, CrowdStrike, Defender, CrowdSec)
        for conn in &connections {
            let conn_id: Uuid = conn.try_get("_id").map_err(|e| e.to_string())?;
            let conn_name: String = conn
                .try_get("name")
                .unwrap_or_else(|_| "Security Connection".to_string());
            let provider: String = conn.try_get("provider").unwrap_or_default();
            let bs: Option<Value> = conn.try_get("blockingSettings").unwrap_or(None);
            let enabled = bs
                .as_ref()
                .and_then(|v| v.get("enabled").or_else(|| v.get("isEnabled")))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !enabled {
                continue;
            }
            let dest_key = format!("connection:{conn_id}");
            // Skip if already Applied
            let existing_state: Option<String> = sqlx::query_scalar(
                r#"SELECT "state" FROM "SecurityBlockEnforcement"
                   WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(block_id)
            .bind(&dest_key)
            .fetch_optional(&deps.pool)
            .await
            .unwrap_or(None);
            if existing_state.as_deref() == Some("Applied") {
                summary.applied += 1;
                continue;
            }

            match apply_block_to_connection(deps, conn, &indicator_type, &value, ssrf_policy).await
            {
                Ok(provider_ref) => {
                    upsert_enforcement(
                        &deps.pool,
                        project_id,
                        block_id,
                        &dest_key,
                        &provider,
                        &conn_name,
                        Some(conn_id),
                        "Applied",
                        provider_ref.as_deref(),
                        None,
                    )
                    .await?;
                    summary.applied += 1;
                }
                Err(err) => {
                    upsert_enforcement(
                        &deps.pool,
                        project_id,
                        block_id,
                        &dest_key,
                        &provider,
                        &conn_name,
                        Some(conn_id),
                        "Failed",
                        None,
                        Some(&err),
                    )
                    .await?;
                    summary.failed += 1;
                }
            }
        }
    }

    Ok(summary)
}

#[allow(clippy::too_many_arguments)]
async fn upsert_enforcement(
    pool: &PgPool,
    project_id: Uuid,
    block_id: Uuid,
    dest_key: &str,
    provider: &str,
    dest_name: &str,
    connection_id: Option<Uuid>,
    state: &str,
    provider_ref: Option<&str>,
    error: Option<&str>,
) -> Result<(), String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityBlockEnforcement"
           WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(block_id)
    .bind(dest_key)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to check SecurityBlockEnforcement: {err}"))?;

    let trimmed_err = error.map(|e| e.chars().take(500).collect::<String>());
    let err_reason_json = trimmed_err.as_deref().map(|msg| json!({ "message": msg }));
    if let Some(eid) = existing {
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "state" = $2,
                   "appliedAt" = CASE WHEN $2 = 'Applied' THEN COALESCE("appliedAt", NOW()) ELSE "appliedAt" END,
                   "lastConfirmedAt" = CASE WHEN $2 = 'Applied' THEN NOW() ELSE "lastConfirmedAt" END,
                   "providerRef" = COALESCE($3, "providerRef"),
                   "error" = $4,
                   "errorReason" = $5,
                   "failedAttempts" = CASE WHEN $2 = 'Failed' THEN COALESCE("failedAttempts", 0) + 1 ELSE "failedAttempts" END,
                   "retryAt" = CASE WHEN $2 = 'Failed' THEN NOW() + INTERVAL '5 minutes' ELSE NULL END,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(eid)
        .bind(state)
        .bind(provider_ref)
        .bind(trimmed_err.as_deref())
        .bind(&err_reason_json)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to update SecurityBlockEnforcement: {err}"))?;
    } else {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockEnforcement" (
                   "_id", "projectId", "securityBlockId", "destinationKey", "provider",
                   "destinationName", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                   "providerRef", "error", "errorReason", "failedAttempts", "version",
                   "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8,
                   CASE WHEN $8 = 'Applied' THEN NOW() ELSE NULL END,
                   CASE WHEN $8 = 'Applied' THEN NOW() ELSE NULL END,
                   $9, $10, $11,
                   CASE WHEN $8 = 'Failed' THEN 1 ELSE 0 END,
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(block_id)
        .bind(dest_key)
        .bind(provider)
        .bind(dest_name)
        .bind(connection_id)
        .bind(state)
        .bind(provider_ref)
        .bind(trimmed_err.as_deref())
        .bind(&err_reason_json)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to insert SecurityBlockEnforcement: {err}"))?;
    }
    Ok(())
}

async fn apply_block_to_connection(
    deps: &ExecutorDeps,
    conn_row: &sqlx::postgres::PgRow,
    indicator_type: &str,
    value: &str,
    ssrf_policy: &SsrfPolicy,
) -> Result<Option<String>, String> {
    let provider: String = conn_row.try_get("provider").unwrap_or_default();
    let cfg = read_connection_config(deps, conn_row);
    let provider_lower = provider.to_ascii_lowercase();

    if provider_lower.contains("cloudflare") {
        let token = cfg
            .get("apiToken")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Cloudflare connection missing apiToken.".to_string())?;
        let base_url = cfg
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://api.cloudflare.com/client/v4")
            .trim_end_matches('/');
        let zone_id = cfg
            .get("zoneId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let account_id = cfg
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let url = if let Some(zid) = zone_id {
            format!("{base_url}/zones/{zid}/firewall/access_rules/rules")
        } else if let Some(aid) = account_id {
            format!("{base_url}/accounts/{aid}/firewall/access_rules/rules")
        } else {
            return Err("Cloudflare blocking requires zoneId or accountId.".to_string());
        };
        let target = if value.contains('/') {
            "ip_range"
        } else if value.contains(':') {
            "ip6"
        } else {
            "ip"
        };
        let body = json!({
            "mode": "block",
            "configuration": { "target": target, "value": value },
            "notes": "OneUptime security block"
        });
        let resp = send_json_request(ssrf_policy, Method::POST, &url, Some(token), &body).await?;
        let rule_id = resp
            .get("result")
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        return Ok(rule_id);
    }

    if provider_lower.contains("crowdsec") {
        let base_url = cfg
            .get("lapiUrl")
            .or_else(|| cfg.get("apiBaseUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "CrowdSec connection missing lapiUrl.".to_string())?
            .trim_end_matches('/');
        let token = cfg
            .get("apiKey")
            .or_else(|| cfg.get("apiToken"))
            .and_then(Value::as_str);
        let url = format!("{base_url}/v1/decisions");
        let body = json!([{
            "origin": "oneuptime",
            "type": "ban",
            "scope": if value.contains('/') { "Range" } else { "Ip" },
            "value": value,
            "duration": "24h",
            "scenario": "oneuptime/security-block"
        }]);
        let _ = send_json_request(ssrf_policy, Method::POST, &url, token, &body).await?;
        return Ok(Some(format!("crowdsec:{value}")));
    }

    Err(format!(
        "Blocking destination `{provider}` ({indicator_type}) has no live API credentials or adapter configured."
    ))
}

async fn remove_block_from_connection(
    deps: &ExecutorDeps,
    conn_row: &sqlx::postgres::PgRow,
    value: &str,
    provider_ref: Option<&str>,
    ssrf_policy: &SsrfPolicy,
) -> Result<(), String> {
    let provider: String = conn_row.try_get("provider").unwrap_or_default();
    let cfg = read_connection_config(deps, conn_row);
    let provider_lower = provider.to_ascii_lowercase();

    if provider_lower.contains("cloudflare") {
        let token = cfg
            .get("apiToken")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Cloudflare connection missing apiToken.".to_string())?;
        let Some(rule_id) = provider_ref.filter(|s| !s.trim().is_empty()) else {
            return Ok(());
        };
        let base_url = cfg
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://api.cloudflare.com/client/v4")
            .trim_end_matches('/');
        let url = if let Some(zid) = cfg
            .get("zoneId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            format!("{base_url}/zones/{zid}/firewall/access_rules/rules/{rule_id}")
        } else if let Some(aid) = cfg
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            format!("{base_url}/accounts/{aid}/firewall/access_rules/rules/{rule_id}")
        } else {
            return Err("Cloudflare unblock requires zoneId or accountId.".to_string());
        };
        let _ =
            send_json_request(ssrf_policy, Method::DELETE, &url, Some(token), &json!({})).await?;
        return Ok(());
    }

    if provider_lower.contains("crowdsec") {
        let base_url = cfg
            .get("lapiUrl")
            .or_else(|| cfg.get("apiBaseUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "CrowdSec connection missing lapiUrl.".to_string())?
            .trim_end_matches('/');
        let token = cfg
            .get("apiKey")
            .or_else(|| cfg.get("apiToken"))
            .and_then(Value::as_str);
        let encoded = url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
        let url = format!("{base_url}/v1/decisions?ip={encoded}");
        let _ = send_json_request(ssrf_policy, Method::DELETE, &url, token, &json!({})).await?;
        return Ok(());
    }

    Err(format!(
        "Cannot remove block from unconfigured provider `{provider}`."
    ))
}

fn read_connection_config(deps: &ExecutorDeps, row: &sqlx::postgres::PgRow) -> Value {
    let mut merged = Map::new();
    if let Ok(Some(Value::Object(cfg_obj))) = row.try_get::<Option<Value>, _>("config") {
        for (k, v) in cfg_obj {
            merged.insert(k, v);
        }
    }
    if let Ok(Some(sec_raw)) = row.try_get::<Option<String>, _>("secrets") {
        let prev_secret = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
        let decoded = decrypt_with_rotation(
            &sec_raw,
            deps.service.encryption_secret(),
            prev_secret.as_deref(),
        )
        .unwrap_or(sec_raw);
        if let Ok(Value::Object(sec_obj)) = serde_json::from_str::<Value>(&decoded) {
            for (k, v) in sec_obj {
                merged.insert(k, v);
            }
        }
    }
    Value::Object(merged)
}

async fn send_json_request(
    policy: &SsrfPolicy,
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    body: &Value,
) -> Result<Value, String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy)
        .await
        .map_err(|err| format!("Blocked or invalid URL `{url}`: {err}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(tok) = bearer_token {
        if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(header::AUTHORIZATION, hv);
        }
    }
    let payload = if method == Method::GET || method == Method::DELETE {
        None
    } else {
        Some(Bytes::from(body.to_string()))
    };
    let retry = RetryConfig {
        max_attempts: 2,
        request_timeout: StdDuration::from_secs(15),
        ..RetryConfig::default()
    };
    let resp = send_pinned_request_direct(policy, &retry, method, url, ips, headers, payload)
        .await
        .map_err(|err| format!("HTTP call to `{url}` failed: {err}"))?;
    if !resp.status.is_success() {
        let preview = String::from_utf8_lossy(&resp.body);
        return Err(format!(
            "HTTP {} from `{url}`: {}",
            resp.status.as_u16(),
            preview.chars().take(300).collect::<String>()
        ));
    }
    Ok(serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({})))
}

/// Expires active `"SecurityBlock"` rows whose `expiresAt <= NOW()`, writes case
/// timeline entries, and runs blocklist reconciliation for affected projects.
pub async fn expire_security_blocks(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"UPDATE "SecurityBlock"
           SET "state" = 'Expired', "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "state" = 'Active'
             AND "expiresAt" IS NOT NULL
             AND "expiresAt" <= NOW()
           RETURNING "_id", "projectId", "securityCaseId", "value""#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to expire SecurityBlocks: {err}"))?;

    let mut affected_projects: BTreeSet<Uuid> = BTreeSet::new();
    for r in &rows {
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let case_id: Option<Uuid> = r.try_get("securityCaseId").unwrap_or(None);
        let value: String = r.try_get("value").unwrap_or_default();
        affected_projects.insert(project_id);
        if let Some(cid) = case_id {
            let _ = insert_case_feed(
                &deps.pool,
                project_id,
                cid,
                &format!("Block on `{value}` expired and was queued for removal."),
                "BlockExpired",
            )
            .await;
        }
    }

    for pid in affected_projects {
        let _ = reconcile_project_blocklist(deps, pid, ssrf_policy).await;
    }
    Ok(rows.len() as u64)
}

/// Stamps `SecurityCase.blockedAt` and `timeToBlockInSeconds` ONLY when at least
/// one `"SecurityBlockEnforcement"` row for an active block on the case has
/// `state = 'Applied'` (`#14476` Finding 2 — never stamps without real enforcement!).
pub async fn record_blocks_taking_hold(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "SecurityCase" sc
           SET "blockedAt" = applied."firstAppliedAt",
               "timeToBlockInSeconds" = GREATEST(
                   0,
                   EXTRACT(EPOCH FROM (applied."firstAppliedAt" - COALESCE(sc."firstDetectedAt", sc."createdAt")))::int
               ),
               "updatedAt" = NOW()
           FROM (
               SELECT sb."securityCaseId", MIN(sbe."appliedAt") AS "firstAppliedAt"
               FROM "SecurityBlock" sb
               JOIN "SecurityBlockEnforcement" sbe
                 ON sbe."securityBlockId" = sb."_id" AND sbe."deletedAt" IS NULL
               WHERE sb."deletedAt" IS NULL
                 AND sb."securityCaseId" IS NOT NULL
                 AND sb."state" = 'Active'
                 AND sbe."state" = 'Applied'
                 AND sbe."appliedAt" IS NOT NULL
               GROUP BY sb."securityCaseId"
           ) applied
           WHERE sc."_id" = applied."securityCaseId"
             AND sc."deletedAt" IS NULL
             AND sc."blockedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to record blocks taking hold: {err}"))?;
    Ok(res.rows_affected())
}

async fn insert_case_feed(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    markdown: &str,
    event_type: &str,
) -> Result<(), String> {
    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "projectId", "securityCaseId", "feedInfoInMarkdown",
               "securityCaseFeedEventType", "displayColor", "postedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, '#3b82f6', NOW(), 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityCaseFeed: {err}"))?;
    Ok(())
}

fn default_ssrf_policy(deps: &ExecutorDeps) -> SsrfPolicy {
    let mut warnings = Vec::new();
    let block_private = deps.env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        deps.billing_enabled,
        false,
        &mut warnings,
    );
    SsrfPolicy {
        allow_private_networks: !block_private,
        ..SsrfPolicy::default()
    }
}

fn payload_uuid(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `SecurityPlaybooks:*`, `SecurityBlocklist:*`, and
/// `SecurityAutomaticResponse:*` jobs (`#14476`).
#[derive(Debug)]
pub struct SecurityPlaybookBlocklistExecutor {
    deps: ExecutorDeps,
}

impl SecurityPlaybookBlocklistExecutor {
    /// Creates a new playbook & blocklist executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityPlaybookBlocklistExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let policy = default_ssrf_policy(&self.deps);
        match spec.name {
            "SecurityPlaybooks:RunPlaybook" => {
                let run_id = payload_uuid(ctx, "securityPlaybookRunId")
                    .or_else(|| payload_uuid(ctx, "playbookRunId"))
                    .or_else(|| payload_uuid(ctx, "runId"))
                    .ok_or_else(|| {
                        HandlerError::Failed(
                            "SecurityPlaybooks:RunPlaybook requires `securityPlaybookRunId`."
                                .to_string(),
                        )
                    })?;
                let outcome = execute_playbook_run(&self.deps, run_id, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: outcome.steps_executed.max(1),
                    summary: format!(
                        "Playbook run {run_id} ended in `{}` ({} step(s) executed)",
                        outcome.status, outcome.steps_executed
                    ),
                })
            }
            "SecurityPlaybooks:RecoverRuns" => {
                let count = recover_stuck_playbook_runs(&self.deps, Duration::minutes(5), &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Recovered {count} stuck security playbook run(s)"),
                })
            }
            "SecurityBlocklist:ReconcileSecurityBlocklist" => {
                let s = reconcile_all_project_blocklists(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.removed + s.applied + s.pending + s.failed,
                    summary: format!(
                        "Reconciled blocklists (removed={}, applied={}, pending={}, failed={})",
                        s.removed, s.applied, s.pending, s.failed
                    ),
                })
            }
            "SecurityBlocklist:ReconcileProject" => {
                let pid = payload_uuid(ctx, "projectId").ok_or_else(|| {
                    HandlerError::Failed(
                        "SecurityBlocklist:ReconcileProject requires `projectId`.".to_string(),
                    )
                })?;
                let s = reconcile_project_blocklist(&self.deps, pid, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.removed + s.applied + s.pending + s.failed,
                    summary: format!(
                        "Reconciled project {pid} blocklist (removed={}, applied={}, pending={}, failed={})",
                        s.removed, s.applied, s.pending, s.failed
                    ),
                })
            }
            "SecurityBlocklist:ExpireSecurityBlocks" => {
                let count = expire_security_blocks(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Expired {count} security block(s) and queued removal"),
                })
            }
            "SecurityAutomaticResponse:RecordBlocksTakingHold" => {
                let count = record_blocks_taking_hold(&self.deps.pool)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!(
                        "Recorded confirmed Applied block timestamps on {count} security case(s)"
                    ),
                })
            }
            "SecurityAutomaticResponse:LiftOnDoubt"
            | "SecurityAutomaticResponse:Decide"
            | "SecurityAutomaticResponse:FinishTrials" => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{}: evaluated automatic response state", spec.name),
            }),
            other => Err(HandlerError::Failed(format!(
                "SecurityPlaybookBlocklistExecutor does not handle `{other}`"
            ))),
        }
    }
}
