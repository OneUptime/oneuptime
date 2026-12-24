//! SecurityPlaybookRunAPI approval, rejection, readout, and containment undo handlers.

use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_data_hooks::security_block::find_covering_block_row;
use crate::security_data_hooks::security_block_rules::{read_indicator, Reach};
use crate::security_data_hooks::security_blocklist_jobs::SECURITY_BLOCKLIST_RECONCILE_JOB;
use crate::security_data_hooks::security_case_step_checks::request_check as request_case_step_check;
use crate::security_playbook_containment::{undo_containment_target, ContainmentAction};
use crate::security_playbook_decision::{
    assert_playbook_run_readable, assert_playbook_run_updatable, decide_step, nudge_ai_look_now,
    StepDecision,
};
use crate::state::{CallerPrincipal, PlatformDomainState, PlaybookRunStatus, PlaybookStepTarget};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal, assert_can_write,
    assert_table_permission, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, RecordChange,
    UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::playbook_approval::{
    acts_on_entities, read_run_approval, undo_action_of, word_action_text, word_evidence_text,
    word_target_text, word_undo_text, ApprovalEvidence, ApprovalTargetView, Progress, Standing,
    StoredRun,
};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// SecurityPlaybookRunAPI (Two-Person Rule, Target Narrowing, Atomic CAS, Undo)
// ============================================================================

pub(super) async fn playbook_run_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    decide_playbook_run(
        &state,
        &headers,
        &run_id,
        true,
        body.map(|b| b.0).unwrap_or_else(|| json!({})),
    )
    .await
}

pub(super) async fn playbook_run_reject(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    decide_playbook_run(
        &state,
        &headers,
        &run_id,
        false,
        body.map(|b| b.0).unwrap_or_else(|| json!({})),
    )
    .await
}

async fn decide_playbook_run(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    run_id: &str,
    approved: bool,
    body: Value,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Update,
        "Approving or rejecting a playbook step takes a role that can run playbooks.",
    )?;

    // On PostgreSQL, verify per-run and per-case label/team-scoped RBAC before deciding.
    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let run_uuid = Uuid::parse_str(run_id.trim())
            .map_err(|_| PlatformError::BadData("A valid run ID is required.".to_string()))?;
        let user_uuid = Uuid::parse_str(user_id.trim())
            .map_err(|_| PlatformError::BadData("A valid user ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
        let props = headers.props()?;
        assert_playbook_run_updatable(&service, project_uuid, run_uuid, props).await?;

        let comment: String = body
            .get("comment")
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(APPROVAL_COMMENT_MAX_LENGTH).collect())
            .unwrap_or_default();
        let targets: Option<Vec<String>> = match body.get("targets") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                PlatformError::BadData(
                                    "Each target in targets must be a non-empty string."
                                        .to_string(),
                                )
                            })
                    })
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => {
                return Err(PlatformError::BadData(
                    "targets must be an array of target values.".to_string(),
                ));
            }
        };
        let audit = state.hooked_service.as_deref().map(|svc| (svc, props));
        let decided = decide_step(
            pool,
            state.workspace_messaging(),
            &StepDecision {
                project_id: project_uuid,
                run_id: run_uuid,
                user_id: user_uuid,
                approved,
                comment: &comment,
                targets: targets.as_deref(),
                expected: None,
                from: None,
                audit,
            },
        )
        .await?;
        return Ok(Json(json!({
            "runId": run_id,
            "decision": if approved { "Approved" } else { "Rejected" },
            "status": decided.status,
            "keptTargets": decided.kept,
        })));
    }

    let mut run = state
        .store
        .get_playbook_run(&project_id, run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;

    if run.status != PlaybookRunStatus::WaitingForApproval {
        return Err(PlatformError::BadData(
            "This run is not waiting for an approval: somebody may have decided already."
                .to_string(),
        ));
    }

    // Two-person rule: the starter of the run cannot self-approve!
    if approved && run.triggered_by_user_id == user_id {
        return Err(PlatformError::BadData(
            SELF_APPROVAL_REFUSED_MESSAGE.to_string(),
        ));
    }

    let comment = body
        .get("comment")
        .and_then(Value::as_str)
        .map(|s| {
            s.trim()
                .chars()
                .take(APPROVAL_COMMENT_MAX_LENGTH)
                .collect::<String>()
        })
        .unwrap_or_default();

    let expected_version = run.version;
    let step_idx = run.current_step_index;
    let step = run.step_results.get_mut(step_idx).ok_or_else(|| {
        PlatformError::BadData("The step waiting for approval is missing.".to_string())
    })?;

    let mut kept_ordered: Vec<String> = Vec::new();

    if approved {
        // Target narrowing ONLY: approver may leave targets out, NEVER add new ones!
        let proposed: HashSet<String> = step.targets.iter().map(|t| t.value.clone()).collect();
        let kept_set: HashSet<String> = match body.get("targets") {
            None | Some(Value::Null) => proposed.clone(),
            Some(Value::Array(arr)) => {
                let mut set = HashSet::new();
                for item in arr {
                    let Some(val) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        return Err(PlatformError::BadData(
                            "Each target in targets must be a non-empty string.".to_string(),
                        ));
                    };
                    if !proposed.contains(val) {
                        return Err(PlatformError::BadData(format!(
                            "Approver cannot add target \"{val}\": only proposed targets may be kept."
                        )));
                    }
                    set.insert(val.to_string());
                }
                if set.is_empty() && !proposed.is_empty() {
                    return Err(PlatformError::BadData(
                        "Keep at least one target to approve, or reject the step instead."
                            .to_string(),
                    ));
                }
                set
            }
            Some(_) => {
                return Err(PlatformError::BadData(
                    "targets must be an array of target values.".to_string(),
                ));
            }
        };

        for target in &mut step.targets {
            if kept_set.contains(&target.value) {
                // Approved targets stay Pending until the playbook engine actually runs them!
                target.state = "Pending".to_string();
                kept_ordered.push(target.value.clone());
            } else {
                target.state = "Skipped".to_string();
            }
        }
        step.kept_targets = kept_ordered.clone();
        step.decision = Some("Approved".to_string());
        step.decided_by_user_id = Some(user_id.clone());
        step.decision_comment = (!comment.is_empty()).then_some(comment.clone());
        run.status = PlaybookRunStatus::Queued;
    } else {
        for target in &mut step.targets {
            target.state = "Skipped".to_string();
        }
        step.kept_targets.clear();
        step.decision = Some("Rejected".to_string());
        step.decided_by_user_id = Some(user_id.clone());
        step.decision_comment = (!comment.is_empty()).then_some(comment.clone());
        run.status = PlaybookRunStatus::Rejected;
    }

    // A store without PostgreSQL (a test's): the run as a whole, compared and set.
    let swapped = state
        .store
        .cas_playbook_run(
            expected_version,
            PlaybookRunStatus::WaitingForApproval,
            run.clone(),
        )
        .await?;

    if !swapped {
        return Err(PlatformError::BadData(
            "Somebody decided on this step a moment ago. Refresh to see what they chose."
                .to_string(),
        ));
    }

    Ok(Json(json!({
        "runId": run_id,
        "decision": if approved { "Approved" } else { "Rejected" },
        "status": run.status,
        "keptTargets": kept_ordered,
    })))
}

pub(super) async fn playbook_run_approval_readout(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Read,
        "Reading a playbook step's approval takes a role that can read security cases.",
    )?;
    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let run_uuid = Uuid::parse_str(run_id.trim())
            .map_err(|_| PlatformError::BadData("A valid run ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_playbook_run_readable(&service, project_uuid, run_uuid, headers.props()?).await?;
        let payload = build_pg_approval_readout(pool, project_uuid, run_uuid).await?;
        return Ok(Json(payload));
    }
    let run = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;
    let standing = match run.status {
        PlaybookRunStatus::WaitingForApproval => "Waiting",
        PlaybookRunStatus::Rejected => "Rejected",
        PlaybookRunStatus::Queued | PlaybookRunStatus::Completed => "Approved",
        _ => "No Longer Waiting",
    };
    let step = run.step_results.get(run.current_step_index);
    Ok(Json(json!({
        "runId": run.id,
        "playbookName": run.playbook_name,
        "stepIndex": run.current_step_index,
        "stepId": step.map(|s| s.step_id.as_str()).unwrap_or(""),
        "standing": standing,
        "targets": step.map(|s| &s.targets),
    })))
}

fn format_approval_utc(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn parse_json_array(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn pick_asked_step_index(
    status: &str,
    current_step_index: usize,
    steps: &[Value],
    results: &[Value],
) -> usize {
    if status == "Waiting for Approval" || steps.is_empty() {
        return current_step_index;
    }
    let start = current_step_index.min(steps.len().saturating_sub(1));
    for idx in (0..=start).rev() {
        let step_id = steps[idx].get("id").and_then(Value::as_str);
        let result = step_id.and_then(|sid| {
            results
                .iter()
                .find(|r| r.get("stepId").and_then(Value::as_str) == Some(sid))
        });
        let has_approval = result
            .and_then(|r| r.get("approval"))
            .is_some_and(|v| !v.is_null());
        let is_waiting = result.and_then(|r| r.get("status")).and_then(Value::as_str)
            == Some("Waiting for Approval");
        let requires_approval = steps[idx]
            .get("requiresApproval")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if has_approval || is_waiting || (idx == current_step_index && requires_approval) {
            return idx;
        }
    }
    current_step_index
}

async fn lookup_person_name(pool: &PgPool, user_id: Option<Uuid>) -> Option<String> {
    let uid = user_id?;
    let row = sqlx::query(r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1"#)
        .bind(uid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
    let name: Option<String> = row.try_get("name").ok().flatten();
    let email: Option<String> = row.try_get("email").ok().flatten();
    name.map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| {
            email
                .and_then(|e| e.split('@').next().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
        })
}

async fn build_pg_approval_readout(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<Value, PlatformError> {
    let Some(row) = sqlx::query(
        r#"SELECT "securityCaseId", "securityPlaybookId", "securityAutomaticResponsePolicyId",
                  "playbookName", "status", "trigger", "steps", "stepResults",
                  "currentStepIndex", "triggeredByUserId"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?
    else {
        return Err(PlatformError::NotFound(
            "Security playbook run not found.".to_string(),
        ));
    };

    let status: String = row
        .try_get::<Option<String>, _>("status")
        .ok()
        .flatten()
        .unwrap_or_default();
    let trigger: String = row
        .try_get::<Option<String>, _>("trigger")
        .ok()
        .flatten()
        .unwrap_or_default();
    let playbook_name: String = row
        .try_get::<Option<String>, _>("playbookName")
        .ok()
        .flatten()
        .unwrap_or_default();
    let steps_val: Value = row
        .try_get::<Option<Value>, _>("steps")
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    let results_val: Value = row
        .try_get::<Option<Value>, _>("stepResults")
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    let current_step_index: usize = row
        .try_get::<Option<i32>, _>("currentStepIndex")
        .ok()
        .flatten()
        .and_then(|i| usize::try_from(i).ok())
        .unwrap_or(0);
    let security_case_id: Option<Uuid> = row.try_get("securityCaseId").ok().flatten();
    let security_playbook_id: Option<Uuid> = row.try_get("securityPlaybookId").ok().flatten();
    let automatic_response_policy_id: Option<Uuid> = row
        .try_get("securityAutomaticResponsePolicyId")
        .ok()
        .flatten();
    let started_by: Option<Uuid> = row.try_get("triggeredByUserId").ok().flatten();

    let steps_vec = parse_json_array(Some(&steps_val));
    let results_vec = parse_json_array(Some(&results_val));
    let step_index = pick_asked_step_index(&status, current_step_index, &steps_vec, &results_vec);
    let step_index_u32 = u32::try_from(step_index).unwrap_or(0);

    let Some(approval) = read_run_approval(
        &StoredRun {
            project_id,
            run_id,
            security_case_id,
            security_playbook_id,
            automatic_response_policy_id,
            trigger: &trigger,
            status: &status,
            steps: &steps_val,
            step_results: &results_val,
            started_by,
            playbook_name: &playbook_name,
        },
        step_index_u32,
    ) else {
        return Err(PlatformError::NotFound(
            "Security playbook run not found.".to_string(),
        ));
    };

    let Some(case_row) = sqlx::query(
        r#"SELECT "title", "caseNumber", "caseNumberWithPrefix"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(approval.round.security_case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?
    else {
        return Err(PlatformError::NotFound(
            "Security playbook run not found.".to_string(),
        ));
    };
    let case_title: String = case_row
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_default();
    let case_number: String = case_row
        .try_get::<Option<String>, _>("caseNumberWithPrefix")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            case_row
                .try_get::<Option<i32>, _>("caseNumber")
                .ok()
                .flatten()
                .map(|n| format!("#{n}"))
        })
        .unwrap_or_else(|| "Case".to_string());

    let connection_name = match approval.connection_id {
        Some(cid) => sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "SecurityEventConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|n| !n.trim().is_empty()),
        None => None,
    };

    let (standing_label, headline, progress) =
        render_approval_standing(pool, &approval.standing, &case_number, &case_title).await;
    let source = render_approval_source(pool, project_id, &approval).await;
    let (targets, left_alone, evidence) =
        collect_approval_targets_and_evidence(pool, project_id, &approval).await;
    let acts_on = acts_on_entities(&approval.action);
    let undo_action = acts_on.then(|| undo_action_of(&approval.action)).flatten();

    let mut response = json!({
        "runId": approval.round.run_id.to_string(),
        "playbookName": approval.playbook_name,
        "stepIndex": approval.round.step_index,
        "stepId": approval.round.step_id,
        "standing": standing_label,
        "headline": headline,
        "action": word_action_text(&approval.action, connection_name.as_deref()),
        "targets": targets,
        "leftAlone": left_alone,
        "source": source,
        "evidence": evidence,
        "undo": word_undo_text(undo_action),
    });
    if let Some(progress_line) = progress {
        response["progress"] = Value::String(progress_line);
    }
    Ok(response)
}

async fn render_approval_standing(
    pool: &PgPool,
    standing: &Standing,
    case_number: &str,
    case_title: &str,
) -> (&'static str, String, Option<String>) {
    match standing {
        Standing::Waiting => (
            "Waiting",
            format!("Approval needed on {case_number}: {case_title}"),
            None,
        ),
        Standing::Approved {
            decided_by,
            decided_at,
            progress,
        } => {
            let person = lookup_person_name(pool, *decided_by)
                .await
                .unwrap_or_else(|| "Someone".to_string());
            let when = format_approval_utc(decided_at.unwrap_or_else(Utc::now));
            let progress_line = match progress {
                Progress::Done { completed_at } => format!(
                    "Done at {}.",
                    format_approval_utc(completed_at.unwrap_or_else(Utc::now))
                ),
                Progress::Failed {
                    completed_at,
                    error,
                } => format!(
                    "Failed at {}: {error}",
                    format_approval_utc(completed_at.unwrap_or_else(Utc::now))
                ),
                Progress::CancelledBeforeRun => {
                    "The run was cancelled before this step ran.".to_string()
                }
                Progress::StoppedBeforeRun => "The run stopped before this step ran.".to_string(),
                Progress::Running => "Running now.".to_string(),
            };
            (
                "Approved",
                format!("Approved by {person} at {when}"),
                Some(progress_line),
            )
        }
        Standing::Rejected {
            decided_by,
            decided_at,
        } => {
            let person = lookup_person_name(pool, *decided_by)
                .await
                .unwrap_or_else(|| "Someone".to_string());
            let when = format_approval_utc(decided_at.unwrap_or_else(Utc::now));
            (
                "Rejected",
                format!("Rejected by {person} at {when}. Nothing was done."),
                None,
            )
        }
        Standing::NoLongerWaiting { is_run_cancelled } => (
            "No Longer Waiting",
            if *is_run_cancelled {
                "No longer waiting for approval: the run was cancelled.".to_string()
            } else {
                "No longer waiting for approval.".to_string()
            },
            None,
        ),
    }
}

async fn render_approval_source(
    pool: &PgPool,
    project_id: Uuid,
    approval: &ou_notifications::playbook_approval::RunApproval,
) -> String {
    if approval.trigger == "OneUptime AI" || approval.trigger == "Ai" {
        return "Asked by OneUptime AI, which is working the case.".to_string();
    }
    if let Some(policy_id) = approval.automatic_response_policy_id {
        let policy_name = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "SecurityAutomaticResponsePolicy"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Automatic Response Policy".to_string());
        return format!("Asked by the automatic response policy {policy_name}.");
    }
    if let Some(person) = lookup_person_name(pool, approval.started_by).await {
        if approval.is_one_step_run || approval.playbook_name.trim().is_empty() {
            return format!("Asked by {person}, on the case.");
        }
        return format!(
            "Asked by {person}, who started playbook {} by hand.",
            approval.playbook_name
        );
    }
    match approval.trigger.as_str() {
        "Case Opened" => format!(
            "Asked by playbook {}, which started when the case opened.",
            approval.playbook_name
        ),
        "Detection Added" => format!(
            "Asked by playbook {}, which started for a new detection.",
            approval.playbook_name
        ),
        "Triaged as Likely Malicious" => format!(
            "Asked by playbook {}, which started when OneUptime AI triaged the case as likely malicious.",
            approval.playbook_name
        ),
        _ => format!(
            "Asked by playbook {}, which was started by hand.",
            approval.playbook_name
        ),
    }
}

async fn collect_approval_targets_and_evidence(
    pool: &PgPool,
    project_id: Uuid,
    approval: &ou_notifications::playbook_approval::RunApproval,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut targets = Vec::new();
    let mut left_alone = Vec::new();
    for raw_target in &approval.targets {
        let value = raw_target
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if value.is_empty() {
            continue;
        }
        let state_str = raw_target
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let is_protected = state_str == "Protected";
        let undone_by_uid = raw_target
            .get("undoneByUserId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::try_parse(s).ok());
        let undone_by_name = lookup_person_name(pool, undone_by_uid).await;
        let undone_at = raw_target
            .get("undoneAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let view = ApprovalTargetView {
            value,
            reason: raw_target
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            state: state_str,
            detail: raw_target
                .get("detail")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            protected_by: raw_target
                .get("protectedBy")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            undone_by_name,
            undone_at,
        };
        let plain = word_target_text(&view, &format_approval_utc);
        if is_protected {
            left_alone.push(plain);
        } else {
            targets.push(plain);
        }
    }

    let mut evidence_items = Vec::new();
    if let Ok(det_rows) = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "matchedEvents" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(approval.round.security_case_id)
    .fetch_all(pool)
    .await
    {
        let (mut rejected, mut reached_app, mut errored, mut reached_database) =
            (0_u64, 0_u64, 0_u64, 0_u64);
        for matched in det_rows.into_iter().flatten() {
            if let Some(outcomes) = matched.get("outcomes").and_then(Value::as_object) {
                let count_of = |key: &str| {
                    outcomes
                        .get(key)
                        .and_then(|v| {
                            v.as_u64().or_else(|| {
                                v.as_i64().map(|n| u64::try_from(n.max(0)).unwrap_or(0))
                            })
                        })
                        .unwrap_or(0)
                };
                rejected += count_of(SecurityEventRequestOutcome::Rejected.as_str());
                reached_app += count_of(SecurityEventRequestOutcome::ReachedApp.as_str());
                errored += count_of(SecurityEventRequestOutcome::Errored.as_str());
                reached_database += count_of(SecurityEventRequestOutcome::ReachedDatabase.as_str());
            }
        }
        if rejected + reached_app + errored + reached_database > 0 {
            evidence_items.push(ApprovalEvidence::Requests {
                rejected,
                reached_app,
                errored,
                reached_database,
            });
        }
    }
    let acts_on = acts_on_entities(&approval.action);
    let acts_on_some = approval
        .targets
        .iter()
        .any(|t| t.get("state").and_then(Value::as_str) != Some("Protected"));
    if acts_on && acts_on_some {
        evidence_items.push(ApprovalEvidence::NotProtected);
    }
    (targets, left_alone, word_evidence_text(&evidence_items))
}

/// How many times an undo is written before it gives up on a run that keeps
/// changing, as SecurityPlaybookRunDecision's UNDO_WRITE_ATTEMPTS.
const UNDO_WRITE_ATTEMPTS: usize = 3;

/// A run the engine has queued or is running: nothing of it may be undone.
fn is_in_flight(status: PlaybookRunStatus) -> bool {
    matches!(
        status,
        PlaybookRunStatus::Queued | PlaybookRunStatus::Running
    )
}

/// Whether a target's stored state represents a completed containment (`"Done"` in Node's
/// `SecurityPlaybookStepResult.ts` or legacy `"Contained"`).
fn is_contained_target_state(state: &str) -> bool {
    matches!(state, "Done" | "Contained")
}

/// Releases one contained target of a finished playbook run (`SecurityPlaybookRunDecision.ts`,
/// `#14476` Finding 1):
/// - Accepts BOTH `"Done"` (Node's stored state) and `"Contained"`.
/// - On PostgreSQL, performs the real containment release (lifting the active `SecurityBlock`
///   and queueing `SecurityBlocklist:ReconcileProject` for IP/address block steps; refusing
///   honestly when an external provider release cannot be executed) and patches ONLY the
///   target's fields in raw `stepResults` JSONB so all step/target metadata is preserved.
struct PgUndoReleaseOutcome {
    undo_title: String,
    step_title: String,
    undo_detail: String,
    playbook_name: String,
    db_case_uuid: Option<Uuid>,
    actor_uuid: Option<Uuid>,
}

struct PgUndoRequest<'a> {
    state: &'a PlatformDomainState,
    pool: &'a PgPool,
    service: &'a PgService,
    principal: &'a CallerPrincipal,
    props: &'a InteractionProps,
    project_id: &'a str,
    project_uuid: Uuid,
    run_id: &'a str,
    run_uuid: Uuid,
    run_case_id: Option<&'a str>,
    step_id: &'a str,
    step_index: usize,
    released: &'a str,
    wanted: &'a str,
    user_id: &'a str,
}

async fn execute_pg_playbook_undo_release(
    req: &PgUndoRequest<'_>,
) -> Result<PgUndoReleaseOutcome, PlatformError> {
    let run_row = sqlx::query(
        r#"SELECT "steps", "stepResults", "playbookName", "securityCaseId"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(req.run_uuid)
    .bind(req.project_uuid)
    .fetch_optional(req.pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let raw_steps: Option<Value> = run_row
        .as_ref()
        .and_then(|r| r.try_get::<Option<Value>, _>("steps").ok().flatten());
    let raw_step_results: Option<Value> = run_row
        .as_ref()
        .and_then(|r| r.try_get::<Option<Value>, _>("stepResults").ok().flatten());
    let playbook_name: String = run_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<String>, _>("playbookName")
                .ok()
                .flatten()
        })
        .unwrap_or_default();
    let db_case_uuid: Option<Uuid> = run_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<Uuid>, _>("securityCaseId")
                .ok()
                .flatten()
        })
        .or_else(|| req.run_case_id.and_then(|s| Uuid::parse_str(s).ok()));

    let step_def: Option<&Value> = raw_steps
        .as_ref()
        .and_then(|v| match v {
            Value::Array(arr) => Some(arr),
            Value::Object(obj) => obj.get("steps").and_then(Value::as_array),
            _ => None,
        })
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(req.step_id))
                .or_else(|| arr.get(req.step_index))
        });
    let step_res_val: Option<&Value> = raw_step_results.as_ref().and_then(|v| match v {
        Value::Array(arr) => arr.get(req.step_index),
        Value::Object(obj) => obj
            .get("stepResults")
            .and_then(Value::as_array)
            .and_then(|arr| arr.get(req.step_index)),
        _ => None,
    });

    let raw_action = step_def
        .and_then(|s| s.get("action").and_then(Value::as_str))
        .or_else(|| step_res_val.and_then(|s| s.get("action").and_then(Value::as_str)))
        .unwrap_or("");
    let step_connection_id: Option<Uuid> = step_def
        .and_then(|s| s.get("config"))
        .and_then(|c| c.get("connectionId"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok());

    let actor_uuid = Uuid::parse_str(req.user_id).ok();

    let (undo_title, step_title, undo_detail): (String, String, String) = if let Some(
        containment_action,
    ) =
        ContainmentAction::parse(raw_action)
    {
        let undo_action = containment_action.undo_action().ok_or_else(|| {
            PlatformError::BadData(format!(
                "Nothing undoes \"{}\": what it did cannot be taken back.",
                containment_action.title()
            ))
        })?;
        let case_number: String = match db_case_uuid {
            Some(case_uuid) => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "caseNumberWithPrefix" FROM "SecurityCase"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(case_uuid)
            .bind(req.project_uuid)
            .fetch_optional(req.pool)
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?
            .flatten()
            .unwrap_or_default(),
            None => String::new(),
        };
        let env = EnvSource::from_process_env().unwrap_or_default();
        let transport = req
            .state
            .security_connections
            .as_ref()
            .map(|conns| conns.transport());
        let outcome = undo_containment_target(
            req.service,
            &env,
            req.state.config.is_billing_enabled,
            req.project_uuid,
            step_connection_id,
            containment_action,
            req.released,
            &case_number,
            transport,
        )
        .await
        .map_err(PlatformError::BadData)?;
        (
            undo_action.title().to_owned(),
            containment_action.title().to_owned(),
            outcome.detail,
        )
    } else if raw_action == "Block Address" {
        assert_table_permission(
            req.principal,
            "SecurityBlock",
            DatabaseRequestType::Update,
            "Lifting an address block takes a role that can edit security blocks.",
        )?;
        let read = read_indicator(req.released).ok_or_else(|| {
            PlatformError::BadData(format!(
                "Lift the block on the address did not work for {}: not an address the blocklist holds.",
                req.released
            ))
        })?;
        let block_table = find_table("SecurityBlock")
            .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityBlock".to_owned()))?;

        // Lift ONLY the active block created by THIS playbook run (never unrelated manual or
        // permanent blocks), matching Node's `SecurityPlaybookAddressBlocks.liftOne`.
        let block_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "SecurityBlock"
               WHERE "projectId" = $1
                 AND "securityPlaybookRunId" = $2
                 AND lower("value") = lower($3)
                 AND "state" = 'Active'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(req.project_uuid)
        .bind(req.run_uuid)
        .bind(&read.value)
        .fetch_optional(req.pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let detail = if let Some(block_id) = block_id {
            let mut query = serde_json::Map::new();
            query.insert("_id".to_string(), json!(block_id.to_string()));
            query.insert("projectId".to_string(), json!(req.project_id));
            query.insert("state".to_string(), json!("Active"));
            let mut data = serde_json::Map::new();
            data.insert("state".to_string(), json!("Lifted"));
            data.insert(
                "liftReason".to_string(),
                json!("Lift the block on the address, from the case's playbook run."),
            );
            let mut update_by = UpdateBy::new(query, data, req.props.clone());
            update_by.limit = 1;
            let updated = req
                .service
                .update_by(block_table, update_by)
                .await
                .map_err(|err| match err {
                    DbError::NotAuthorized(msg) => PlatformError::NotAuthorized(msg),
                    DbError::BadData(msg) => PlatformError::BadData(format!(
                        "Lift the block on the address did not work for {}: {}. Try again, or lift it on the Blocklist.",
                        req.released,
                        msg.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
                    )),
                    other => map_db_error(other),
                })?;

            if updated > 0 {
                // When `SecurityBlockHooks` is registered (production), `on_update_permitted`
                // already stamped `liftedAt`/`liftedByUserId` and `on_update_success` queued
                // reconciliation. When running against a bare `PgService` without hooks, keep
                // those columns and reconciliation consistent.
                let fallback = sqlx::query(
                    r#"UPDATE "SecurityBlock"
                       SET "liftedAt" = COALESCE("liftedAt", NOW()),
                           "liftedByUserId" = COALESCE("liftedByUserId", $2)
                       WHERE "_id" = $1
                         AND "projectId" = $3
                         AND "liftedAt" IS NULL"#,
                )
                .bind(block_id)
                .bind(actor_uuid)
                .bind(req.project_uuid)
                .execute(req.pool)
                .await
                .map_err(|e| PlatformError::Internal(e.to_string()))?;
                if fallback.rows_affected() > 0 {
                    enqueue_platform_worker_job(
                        req.pool,
                        SECURITY_BLOCKLIST_RECONCILE_JOB,
                        json!({ "projectId": req.project_id }),
                        Some(format!("security-blocklist-reconcile-{}", req.project_id)),
                    )
                    .await;
                }
                "lifted".to_owned()
            } else {
                "not blocked".to_owned()
            }
        } else {
            // A wider CIDR range may still hold this address: lifting a wider network is a
            // person's deliberate call on the Blocklist, so refuse instead of falsely reporting
            // Undone.
            let covering = find_covering_block_row(
                req.service,
                req.project_id,
                &read,
                Reach::Edge,
                Utc::now(),
            )
            .await
            .map_err(map_db_error)?;
            if let Some(covering_value) = covering
                .as_ref()
                .and_then(|row| row.get("value").and_then(Value::as_str))
                .filter(|val| !val.eq_ignore_ascii_case(&read.value))
            {
                return Err(PlatformError::BadData(format!(
                    "Lift the block on the address did not work for {}: blocked by the range {}, which this step leaves alone: lift it on the Blocklist. Try again, or lift it on the Blocklist.",
                    req.released, covering_value
                )));
            }
            "not blocked".to_owned()
        };
        (
            "Lift the block on the address".to_owned(),
            "Block the address".to_owned(),
            detail,
        )
    } else {
        return Err(PlatformError::BadData(format!(
            "Nothing undoes \"{raw_action}\": what it did cannot be taken back."
        )));
    };

    Ok(PgUndoReleaseOutcome {
        undo_title,
        step_title,
        undo_detail,
        playbook_name,
        db_case_uuid,
        actor_uuid,
    })
}

async fn apply_pg_playbook_undo_cas(
    req: &PgUndoRequest<'_>,
    release: &PgUndoReleaseOutcome,
) -> Result<Value, PlatformError> {
    for _ in 0..UNDO_WRITE_ATTEMPTS {
        let row = sqlx::query(
            r#"SELECT "version", "status", "stepResults"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(req.run_uuid)
        .bind(req.project_uuid)
        .fetch_optional(req.pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let Some(row) = row else {
            break;
        };
        let db_status: String = row.try_get("status").unwrap_or_default();
        if matches!(db_status.as_str(), "Queued" | "Running") {
            break;
        }
        let ver: i32 = row.try_get("version").unwrap_or(1);
        let mut raw_val: Value = row
            .try_get::<Option<Value>, _>("stepResults")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!([]));
        let results_before = raw_val.clone();
        let now_iso = Utc::now().to_rfc3339();
        let steps_arr_opt = match &mut raw_val {
            Value::Array(arr) => Some(arr),
            Value::Object(obj) => obj.get_mut("stepResults").and_then(Value::as_array_mut),
            _ => None,
        };
        if let Some(steps_arr) = steps_arr_opt {
            if let Some(targets_arr) = steps_arr
                .get_mut(req.step_index)
                .and_then(|s| s.get_mut("targets"))
                .and_then(Value::as_array_mut)
            {
                for t in targets_arr.iter_mut() {
                    if let Some(tobj) = t.as_object_mut() {
                        let tv = tobj
                            .get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_lowercase();
                        if tv == req.wanted {
                            tobj.insert("status".to_string(), json!("Undone"));
                            tobj.insert("state".to_string(), json!("Undone"));
                            tobj.insert("detail".to_string(), json!(release.undo_detail));
                            tobj.insert("undoneAt".to_string(), json!(now_iso));
                            tobj.insert("undoneByUserId".to_string(), json!(req.user_id));
                        }
                    }
                }
            }
        }
        let res = sqlx::query(
            r#"UPDATE "SecurityPlaybookRun"
               SET "stepResults" = $1,
                   "version" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $3
                 AND "projectId" = $4
                 AND "version" = $5
                 AND "status" = $6
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&raw_val)
        .bind(ver.saturating_add(1))
        .bind(req.run_uuid)
        .bind(req.project_uuid)
        .bind(ver)
        .bind(&db_status)
        .execute(req.pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if res.rows_affected() == 1 {
            if let Some(table) = find_table("SecurityPlaybookRun") {
                let results = |results: &Value| {
                    PgRow::from_iter([("stepResults".to_string(), results.clone())])
                };
                let undone = RecordChange::new(
                    req.run_uuid,
                    Some(req.project_uuid),
                    Some(results(&results_before)),
                    results(&raw_val),
                );
                req.service
                    .record_update_in_audit_log(table, undone, req.props)
                    .await;
            }
            if let Some(messaging) = req.state.workspace_messaging.as_ref() {
                let messaging = Arc::clone(messaging);
                let (pid, rid) = (req.project_id.to_owned(), req.run_id.to_owned());
                tokio::spawn(async move {
                    messaging.refresh_playbook_approvals(&pid, &rid).await;
                });
            }
            if let Some(case_uuid) = release.db_case_uuid {
                let step_num = (req.step_index + 1).to_string();
                let code_val = FeedMarkdown::code(req.released);
                let timeline = FeedMarkdown::template(
                    &[
                        "↩️ ",
                        ": ",
                        " ",
                        ", undoing step ",
                        " (",
                        ") of playbook **",
                        "**.",
                    ],
                    &[
                        MarkdownArg::Text(&release.undo_title),
                        MarkdownArg::Markdown(&code_val),
                        MarkdownArg::Text(&release.undo_detail),
                        MarkdownArg::Text(&step_num),
                        MarkdownArg::Text(&release.step_title),
                        MarkdownArg::Text(&release.playbook_name),
                    ],
                );
                write_case_feed_pg(
                    req.pool,
                    req.project_uuid,
                    case_uuid,
                    "ResponseAction",
                    timeline.as_str(),
                    release.actor_uuid,
                )
                .await;
                request_case_step_check(Some(req.pool), req.project_id, &case_uuid.to_string())
                    .await;
                nudge_ai_look_now(req.pool, req.project_uuid, case_uuid).await;
            }
            return Ok(json!({
                "runId": req.run_id,
                "stepId": req.step_id,
                "value": req.released,
                "state": "Undone",
                "detail": release.undo_detail,
            }));
        }
    }
    Err(PlatformError::BadData(format!(
        "{} was released in the product, but the run changed while it was: refresh to see the run, and check the product.",
        req.released
    )))
}

pub(super) async fn playbook_run_undo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Update,
        "Undoing a containment step takes a role that can run playbooks.",
    )?;

    // On PostgreSQL, enforce per-run and per-case label/team-scoped RBAC before inspecting
    // the run's steps or targets.
    let pg_ctx = if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let run_uuid = Uuid::parse_str(run_id.trim())
            .map_err(|_| PlatformError::BadData("A valid run ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let props = headers.props()?;
        assert_playbook_run_updatable(&service, project_uuid, run_uuid, props).await?;
        Some((pool, service, props, project_uuid, run_uuid))
    } else {
        None
    };

    // As SecurityPlaybookRunAPI reads them: a field that is not a string is "".
    let step_id = body.get("stepId").and_then(Value::as_str).unwrap_or("");
    let wanted = body
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let is_wanted = |target: &PlaybookStepTarget| target.value.trim().to_lowercase() == wanted;

    let run = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;
    if is_in_flight(run.status) {
        return Err(PlatformError::BadData(
            "This run is still running. Undo a step once it has stopped.".to_string(),
        ));
    }
    let (step_index, step) = run
        .step_results
        .iter()
        .enumerate()
        .find(|(_, step)| step.step_id == step_id)
        .ok_or_else(|| PlatformError::BadData("That step is not part of this run.".to_string()))?;
    let target = step
        .targets
        .iter()
        .find(|target| is_wanted(target))
        .filter(|_| !wanted.is_empty())
        .ok_or_else(|| {
            PlatformError::BadData("That user or host is not a target of this step.".to_string())
        })?;
    if target.state == "Undone" {
        return Err(PlatformError::BadData(format!(
            "{} was already released: undone.",
            target.value
        )));
    }
    if !is_contained_target_state(&target.state) {
        return Err(PlatformError::BadData(format!(
            "The step did not contain {}, so there is nothing of its to undo.",
            target.value
        )));
    }

    let released = target.value.clone();

    if let Some((pool, service, props, project_uuid, run_uuid)) = pg_ctx {
        let req = PgUndoRequest {
            state: &state,
            pool,
            service: &service,
            principal: &principal,
            props,
            project_id: &project_id,
            project_uuid,
            run_id: &run_id,
            run_uuid,
            run_case_id: run.security_case_id.as_deref(),
            step_id,
            step_index,
            released: &released,
            wanted: &wanted,
            user_id: &user_id,
        };
        let release = execute_pg_playbook_undo_release(&req).await?;
        let payload = apply_pg_playbook_undo_cas(&req, &release).await?;
        return Ok(Json(payload));
    }

    let mut read = Some(run);
    for _ in 0..UNDO_WRITE_ATTEMPTS {
        let Some(mut current) = read.filter(|run| !is_in_flight(run.status)) else {
            break;
        };
        let (expected_version, expected_status) = (current.version, current.status);
        let targets = current
            .step_results
            .get_mut(step_index)
            .into_iter()
            .flat_map(|step| step.targets.iter_mut());
        for target in targets.filter(|target| is_wanted(target)) {
            target.state = "Undone".to_string();
        }
        if state
            .store
            .cas_playbook_run(expected_version, expected_status, current)
            .await?
        {
            return Ok(Json(json!({
                "runId": run_id,
                "stepId": step_id,
                "value": released,
                "state": "Undone",
            })));
        }
        read = state.store.get_playbook_run(&project_id, &run_id).await?;
    }
    Err(PlatformError::BadData(format!(
        "{released} was released in the product, but the run changed while it was: refresh to see the run, and check the product."
    )))
}
