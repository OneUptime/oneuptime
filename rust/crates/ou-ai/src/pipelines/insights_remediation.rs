//! Chat providers, first-responder paging, postmortems/notes, AI insights, and auto-remediation handlers.

use super::*;
use crate::auto_remediation::approval::{Approver, Decision, Person};
use crate::auto_remediation::cloud_dry_run;
use crate::auto_remediation::command_plan::CommandPlan;
use crate::auto_remediation::round::{
    count_round_other_checks, filter_round_events, get_round_applied_steps, get_round_checks,
    get_round_explanation, get_round_mcp_changes, get_round_try_again_refusal,
    is_terminal_run_status, to_lifecycle_events_json, to_round_run_json, RoundTryAgainRefusal,
};
use crate::auto_remediation::suggestion::Subject;
use crate::fix_rules::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use crate::governance::{AI_INCIDENT_CALL_SUMMARY_FEATURE, AI_REMEDIATION_EXECUTION_FEATURE};
use crate::investigation::release_first_responder_holds_in_pg_with_feed;
use crate::investigation_report::did_not_finish;
use crate::remediation::{
    approve_and_execute_suggestion_pg, compute_remediation_plan_fingerprint,
    is_valid_plan_fingerprint, post_remediation_feed, PLAN_CHANGED_MESSAGE,
};
use crate::store::{
    AiInsightAction, AiRunRecord, AutoRemediationSuggestionRecord, AutoRemediationSuggestionUpdate,
};
use crate::unified_approval::auto_remediation::{
    dismiss_suggestion_cas_pg, dismissal_markdown_for_fields,
};
use crate::viewer::{Signal, Viewer};
use crate::AiError;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn chat_providers(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id =
        authorize_optional_project(Some(&body), caller.as_ref(), PipelineAccess::Read)?;
    let list = state
        .pipeline_store
        .list_chat_providers(project_id.as_deref())
        .await?;
    Ok(Json(json!({ "providers": list })))
}

// --- Fixes OneUptime AI offers from an investigation, a trace, a profile or a service ---

/// What the fix routes - of an investigation, a trace, a service and a profile's function -
/// answer on a server whose AI store is not on PostgreSQL, where Code's repositories and runs
/// are not read.
pub const INVESTIGATION_FIXES_NOT_WIRED_MESSAGE: &str = "OneUptime AI's fixes from an investigation, a trace, a service or a profile are read from PostgreSQL, which this server's AI store is not on.";

pub(super) async fn first_responder_page_now(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(
        &body,
        caller.as_ref(),
        member_or(&state, caller.as_ref(), PipelineAccess::Write),
    )?;
    let inc = opt_str(&body, "incidentId");
    let al = opt_str(&body, "alertId");
    let (is_alert, subject_id) = match (inc, al) {
        (Some(_), Some(_)) => {
            return Err(AiError::BadData(
                "Send one of incidentId or alertId.".to_string(),
            ));
        }
        (Some(i), None) => (false, i),
        (None, Some(a)) => (true, a),
        (None, None) => {
            return Err(AiError::BadData(
                "incidentId or alertId is required".to_string(),
            ));
        }
    };
    // The record read with the person's own permissions, paging on-call policies in its
    // project, and a private record reached through its owners (Node's `AiFirstResponderAPI`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &project_id) {
        let signal_of = |id: Uuid| {
            if is_alert {
                Signal::Alert(id)
            } else {
                Signal::Incident(id)
            }
        };
        let Ok(id) = Uuid::parse_str(subject_id.trim()) else {
            return Err(AiError::BadData(signal_of(Uuid::nil()).not_found()));
        };
        viewer.assert_may_page_now(signal_of(id)).await?;
    }
    let explicit_reason = opt_str(&body, "reason").filter(|s| !s.trim().is_empty());
    let reason = if let Some(r) = explicit_reason {
        r.to_string()
    } else if let (Some(pool), Some(uid_str)) = (
        state.pipeline_store.pg_pool(),
        effective_user_id(&body, caller.as_ref()),
    ) {
        if let Ok(uid) = Uuid::parse_str(&uid_str) {
            let name: Option<String> = sqlx::query_scalar(
                r#"SELECT COALESCE(NULLIF("name", ''), "email") FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match name {
                Some(n) if !n.trim().is_empty() => format!("{} pressed Page now.", n.trim()),
                _ => "Someone pressed Page now.".to_string(),
            }
        } else {
            "Someone pressed Page now.".to_string()
        }
    } else {
        "Someone pressed Page now.".to_string()
    };

    if let Some(releaser) = &state.first_responder_hold_releaser {
        let started_runs = releaser
            .release_holds(&project_id, is_alert, subject_id, &reason)
            .await?;
        return Ok(Json(json!({
            "startedRuns": started_runs,
            "subjectId": subject_id,
            "paged": started_runs > 0,
            "holdReleased": started_runs > 0
        })));
    }
    if let (Some(pool), Ok(project_uuid), Ok(subject_uuid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(subject_id),
    ) {
        let started_runs = release_first_responder_holds_in_pg_with_feed(
            pool,
            project_uuid,
            is_alert,
            subject_uuid,
            &reason,
            Utc::now(),
            Some(&state.run_feed),
        )
        .await
        .map_err(AiError::Internal)?;
        return Ok(Json(json!({
            "startedRuns": started_runs,
            "subjectId": subject_id,
            "paged": started_runs > 0,
            "holdReleased": started_runs > 0
        })));
    }
    Ok(Json(json!({
        "startedRuns": 0,
        "subjectId": subject_id,
        "paged": false,
        "holdReleased": false
    })))
}

// --- Postmortems & Notes handlers ---

pub(super) async fn generate_incident_postmortem(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let pm = state
        .generate_text(
            &project_id,
            "Postmortem Generation",
            &format!("Generate postmortem for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    Ok(Json(json!({
        "incidentId": incident_id,
        "postmortem": pm
    })))
}

pub(super) async fn generate_incident_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Incident Note Generation",
            &format!("Draft operator note for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    Ok(Json(json!({ "incidentId": incident_id, "note": note })))
}

pub(super) async fn generate_episode_postmortem(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(episode_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let pm = state
        .generate_text(
            &project_id,
            "Episode Postmortem Generation",
            &format!("Generate postmortem for incident episode {episode_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "episodeId": episode_id, "postmortem": pm })))
}

pub(super) async fn generate_alert_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(alert_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Alert Note Generation",
            &format!("Draft note for alert {alert_id}"),
            None,
            Some(&alert_id),
        )
        .await?;
    Ok(Json(json!({ "alertId": alert_id, "note": note })))
}

pub(super) async fn generate_maintenance_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(maintenance_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Scheduled Maintenance Note Generation",
            &format!("Draft update note for maintenance {maintenance_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(
        json!({ "scheduledMaintenanceId": maintenance_id, "note": note }),
    ))
}

pub(super) async fn generate_call_summary(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(call_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let summary = state
        .generate_text(
            &project_id,
            AI_INCIDENT_CALL_SUMMARY_FEATURE,
            &format!("Summarize incident call {call_id}"),
            opt_str(&body, "incidentId"),
            None,
        )
        .await?;
    Ok(Json(json!({ "callId": call_id, "summary": summary })))
}

// --- AI Insights & Exceptions handlers ---

pub(super) async fn ai_insight_verdict(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let verdict = match opt_str(&body, "verdict") {
        Some(verdict @ ("Confirmed" | "Dismissed")) => verdict.to_string(),
        _ => {
            return Err(AiError::BadData(
                crate::insights_api::INVALID_VERDICT_MESSAGE.to_string(),
            ))
        }
    };
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    let updated = state
        .pipeline_store
        .apply_insight_action(
            &insight.id,
            AiInsightAction::Verdict {
                verdict: verdict.clone(),
                user_id: acting_user,
            },
        )
        .await?;
    let status = updated.map(|insight| insight.status);
    Ok(Json(
        json!({ "insightId": insight.id, "verdict": verdict, "status": status }),
    ))
}

pub(super) async fn ai_insight_resolve(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    match insight.status.as_str() {
        "Resolved" => {
            return Err(AiError::BadData(
                crate::insights_api::INSIGHT_ALREADY_RESOLVED_MESSAGE.to_string(),
            ))
        }
        "Dismissed" => {
            return Err(AiError::BadData(
                crate::insights_api::INSIGHT_ALREADY_DISMISSED_MESSAGE.to_string(),
            ))
        }
        _ => {}
    }
    let user_id = effective_user_id(&body, caller.as_ref());
    let updated = state
        .pipeline_store
        .apply_insight_action(&insight.id, AiInsightAction::Resolve { user_id })
        .await?;
    let status = updated.map_or(insight.status, |insight| insight.status);
    Ok(Json(json!({ "insightId": insight.id, "status": status })))
}

pub(super) async fn ai_insight_reopen(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    let updated = state
        .pipeline_store
        .apply_insight_action(&insight.id, AiInsightAction::Reopen)
        .await?;
    let status = updated.map_or(insight.status, |insight| insight.status);
    Ok(Json(json!({ "insightId": insight.id, "status": status })))
}

/// `AIInsightService.MAX_TRIAGE_RUN_EVENTS`: the newest steps of a triage the panel shows.
pub(super) const MAX_TRIAGE_RUN_EVENTS: usize = 500;

/// `AiRunRefusalCode.InsightNotFoundOrNoAccess`.
pub(super) const INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE: &str =
    "AI insight not found (or you do not have access to it).";

/// The insight of `insightId`, once the caller may read it (`findAccessibleInsight`).
pub(crate) async fn accessible_insight(
    state: &AiState,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<crate::store::AiInsightRecord, AiError> {
    let insight_id = opt_str(body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required.".to_string()))?;
    let insight = state
        .pipeline_store
        .get_insight(insight_id)
        .await?
        .ok_or_else(|| AiError::NotFound(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string()))?;
    let not_found = || AiError::NotFound(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string());
    authorize_resource_project(
        Some(body),
        caller,
        &insight.project_id,
        member_or(state, caller, PipelineAccess::Read),
    )
    .map_err(|_| not_found())?;
    // Under the person's own permissions (`findAccessibleInsight`).
    if let Some(viewer) = Viewer::of(state, caller, &insight.project_id) {
        let id = Uuid::parse_str(&insight.id).map_err(|_| not_found())?;
        if !viewer.reads("AIInsight", id).await? {
            return Err(not_found());
        }
    }
    Ok(insight)
}

/// The access a route that reads its record with the person's own permissions asks of the
/// project ([`Viewer`]): membership alone where it reads that way, else `coarse` - for a store
/// not on PostgreSQL, or a router that asks nobody to sign in.
pub(crate) fn member_or(
    state: &AiState,
    caller: Option<&InteractionProps>,
    coarse: PipelineAccess,
) -> PipelineAccess {
    if caller.is_none() || state.pipeline_store.pg_service().is_none() {
        return coarse;
    }
    if coarse.is_write() {
        PipelineAccess::MemberWrite
    } else {
        PipelineAccess::MemberRead
    }
}

/// A date as `BaseModel.toJSON` writes it.
pub(super) fn json_date(at: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) })
}

/// `POST /ai-insight/triage-run` (Node's `AIInsightAPI`): the insight's triage run and its
/// newest steps, read only - an insight without one answers `{ run: null, events: [] }`. It
/// never starts a model call, however often the panel asks.
pub(super) async fn ai_insight_triage_run(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight = accessible_insight(&state, caller.as_ref(), &body).await?;
    let empty = json!({
        "run": null,
        "events": [],
        "hasEarlierEvents": false,
        "mayTryAgain": false,
    });
    let Some(run_id) = insight.triage_ai_run_id.as_deref() else {
        return Ok(Json(empty));
    };
    let Some(run) = state.pipeline_store.get_run(run_id).await? else {
        return Ok(Json(empty));
    };
    let events = state.pipeline_store.list_run_events(&run.id).await?;
    let has_earlier_events = events.len() > MAX_TRIAGE_RUN_EVENTS;
    let newest = &events[events.len().saturating_sub(MAX_TRIAGE_RUN_EVENTS)..];
    let events_json: Vec<Value> = newest
        .iter()
        .map(|event| {
            json!({
                "_id": event.id,
                "sequence": event.sequence,
                "eventType": event.event_type,
                "toolName": event.tool_name,
                "resultSummary": event.result_summary,
                "createdAt": json_date(event.created_at),
            })
        })
        .collect();
    Ok(Json(json!({
        "run": {
            "_id": run.id,
            "status": run.status,
            "startedAt": run.started_at.map(json_date),
            "completedAt": run.completed_at.map(json_date),
            "errorMessage": run.error_message,
            "llmCallCount": run.llm_call_count,
            "toolCallCount": run.tool_call_count,
            "totalTokens": run.total_tokens,
            "createdAt": json_date(run.created_at),
        },
        "events": events_json,
        "hasEarlierEvents": has_earlier_events,
        // Try again is for a triage that did not finish, and for whoever reads this insight.
        "mayTryAgain": did_not_finish(&run.status),
    })))
}

// --- Auto-Remediation handlers (Node's AutoRemediationAPI routes, #14463 #2 & #3; the declared code
// change routes are Code's, `code_task::declared_code_changes`) ---

pub(super) fn require_suggestion_id(body: &Map<String, Value>) -> Result<&str, AiError> {
    opt_str(body, "suggestionId")
        .or_else(|| opt_str(body, "remediationId"))
        .ok_or_else(|| AiError::BadData("suggestionId is required.".to_string()))
}

/// Enforces `ServerProducts` (`Incidents`, `Alerts`, and `Runbooks` on runbook approvals),
/// matching `unified_approval::auto_remediation::assert_products_are_on` (`#16119`).
async fn assert_remediation_products_enabled(
    state: &AiState,
    has_incident: bool,
    has_alert: bool,
    suggestion_type: Option<&str>,
    is_approve: bool,
) -> Result<(), AiError> {
    let Some(products) = state.server_products() else {
        return Ok(());
    };
    if has_incident {
        products.assert_product_is_on(ProductKey::Incidents).await?;
    } else if has_alert {
        products.assert_product_is_on(ProductKey::Alerts).await?;
    }
    let runs_a_runbook = suggestion_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none_or(|t| t == "Runbook");
    if is_approve && runs_a_runbook {
        products.assert_product_is_on(ProductKey::Runbooks).await?;
    }
    Ok(())
}

pub(super) async fn auto_remediation_approve(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;

    // NEVER invent a UUID or insert an unrelated row! Require an existing suggestionId (`#14463` #2).
    let suggestion_id_str = require_suggestion_id(&body)?;
    let expected_fp = opt_str(&body, "expectedPlanFingerprint");
    let expected_step = opt_str(&body, "expectedApprovalStep");
    let acting_user = effective_user_id(&body, caller.as_ref());

    if let (Some(pool), Ok(project_uuid), Ok(suggestion_uuid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(suggestion_id_str),
    ) {
        if state.server_products().is_some() {
            let meta: Option<(Option<Uuid>, Option<Uuid>, Option<String>)> = sqlx::query_as(
                r#"SELECT "incidentId", "alertId", "suggestionType"
                   FROM "AutoRemediationSuggestion"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(suggestion_uuid)
            .bind(project_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|e| AiError::Internal(format!("failed to load remediation metadata: {e}")))?;
            if let Some((incident_id, alert_id, suggestion_type)) = meta {
                assert_remediation_products_enabled(
                    &state,
                    incident_id.is_some(),
                    alert_id.is_some(),
                    suggestion_type.as_deref(),
                    true,
                )
                .await?;
            }
        }
        let service = match caller {
            Some(_) => Some(permissions_service(&state)?),
            None => None,
        };
        let approver = match (caller.as_ref(), service.as_deref()) {
            (Some(props), Some(service)) => Approver::Person(Person { service, props }),
            _ => {
                Approver::NotSignedIn(acting_user.as_deref().and_then(|s| Uuid::parse_str(s).ok()))
            }
        };
        let outcome = approve_and_execute_suggestion_pg(
            pool,
            project_uuid,
            suggestion_uuid,
            approver,
            expected_fp,
            expected_step,
            "Dashboard",
        )
        .await
        .map_err(|(code, msg)| match code {
            http::StatusCode::NOT_FOUND => AiError::NotFound(msg),
            http::StatusCode::FORBIDDEN => AiError::Forbidden(msg),
            http::StatusCode::CONFLICT => AiError::Conflict(msg),
            http::StatusCode::BAD_REQUEST => AiError::BadData(msg),
            _ => AiError::Internal(msg),
        })?;
        if let Some(messaging) = state.workspace_messaging.as_deref() {
            crate::auto_remediation::chat_message::refresh_kept_messages(
                pool,
                messaging,
                state.dashboard_url.as_deref(),
                crate::auto_remediation::DEFAULT_PRODUCT_NAME,
                project_uuid,
                suggestion_uuid,
            )
            .await;
        }
        return Ok(Json(json!({
            "suggestionId": outcome.suggestion_id.to_string(),
            "remediationId": outcome.suggestion_id.to_string(),
            "status": outcome.status,
            "suggestionType": outcome.suggestion_type,
            "isWaitingForSecondApproval": outcome.is_waiting_for_second_approval,
            "runbookExecutionId": outcome.runbook_execution_id.map(|u| u.to_string()),
            "ok": true
        })));
    }

    // In-memory store path: look up existing suggestion (never insert a stray row!).
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id_str)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id_str}' not found."
            ))
        })?;
    authorize_resource_project(
        Some(&body),
        caller.as_ref(),
        &existing.project_id,
        PipelineAccess::Write,
    )?;
    assert_remediation_products_enabled(
        &state,
        existing.incident_id.is_some(),
        existing.alert_id.is_some(),
        Some(existing.suggestion_type.as_str()),
        true,
    )
    .await?;
    if existing.status != "Suggested" {
        return Err(AiError::BadData(format!(
            "Only suggestions in 'Suggested' status can be approved (current status: '{}').",
            existing.status
        )));
    }
    if let Some(exp) = expected_fp {
        let current = compute_remediation_plan_fingerprint(
            &existing.suggestion_type,
            existing.runbook_id.as_deref(),
            existing.command_plan.as_ref(),
            existing.mcp_tool_call_plan.as_ref(),
        );
        if !is_valid_plan_fingerprint(exp) || exp != current {
            return Err(AiError::Conflict(PLAN_CHANGED_MESSAGE.to_string()));
        }
    }
    if existing.suggestion_type == "CommandPlan" {
        if let Some(reason) = crate::remediation::refusal_of_plan(existing.command_plan.as_ref()) {
            return Err(AiError::Forbidden(reason));
        }
    }
    let now = Utc::now();
    let updated = state
        .pipeline_store
        .update_remediation_suggestion(
            suggestion_id_str,
            AutoRemediationSuggestionUpdate {
                status: Some("Approved".to_string()),
                approved_by_user_id: acting_user,
                approved_at: Some(now),
                ..AutoRemediationSuggestionUpdate::default()
            },
        )
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id_str}' not found."
            ))
        })?;
    Ok(Json(json!({
        "suggestionId": updated.id,
        "remediationId": updated.id,
        "status": updated.status,
        "suggestionType": updated.suggestion_type,
        "isWaitingForSecondApproval": false,
        "ok": true
    })))
}

pub(super) async fn auto_remediation_dry_run(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;

    let suggestion_id = require_suggestion_id(&body)?;
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    // Asked by someone who could approve the fix: the same bar holds - reading the fix,
    // starting runbook executions, reaching a private record, and an edit of every resource
    // the plan changes (Node's `RemediationApproval.startDryRun`).
    let person = match (
        caller.as_ref(),
        state.pipeline_store.pg_service(),
        Uuid::parse_str(suggestion_id.trim()),
        Uuid::parse_str(&existing.project_id),
    ) {
        (Some(props), Some(service), Ok(fix), Ok(project)) => Some((props, service, fix, project)),
        _ => None,
    };
    if let Some((props, service, fix, project)) = &person {
        let subject = fix_signal(&existing).map(|signal| match signal {
            Signal::Incident(id) => Subject::Incident(id),
            Signal::Alert(id) => Subject::Alert(id),
        });
        Person { service, props }
            .assert_may_decide(Decision::Approve, *project, *fix, subject)
            .await?;
    }
    if existing.status != "Suggested" || existing.suggestion_type != "CommandPlan" {
        return Err(AiError::BadData(
            "Only a fix that waits for approval can be checked with a dry run.".to_string(),
        ));
    }
    // Its record, and the Cloud AI agent it asks: not while either is switched off on the server
    // (`RemediationFixProducts.ofDryRun`).
    if let Some(products) = state.server_products() {
        if existing.incident_id.is_some() {
            products.assert_product_is_on(ProductKey::Incidents).await?;
        }
        if existing.alert_id.is_some() {
            products.assert_product_is_on(ProductKey::Alerts).await?;
        }
        products.assert_product_is_on(ProductKey::Cloud).await?;
    }
    let plan = CommandPlan::parse(existing.command_plan.as_ref());
    let changes = plan
        .as_ref()
        .map_or(0, |plan| cloud_dry_run::changes_to_dry_run(plan).len());
    if changes == 0 {
        return Err(AiError::BadData(NOTHING_TO_DRY_RUN_MESSAGE.to_string()));
    }
    if let (Some((props, service, _, project)), Some(plan)) = (&person, plan.as_ref()) {
        Person { service, props }
            .assert_may_change_what(*project, plan)
            .await?;
    }
    let pool = state.pipeline_store.pg_pool().ok_or_else(|| {
        AiError::Internal(
            "This server keeps no fixes in PostgreSQL, so it cannot send their dry runs to an agent."
                .to_string(),
        )
    })?;
    let fix = Uuid::parse_str(suggestion_id.trim())
        .map_err(|_| AiError::BadData("suggestionId is required.".to_string()))?;
    // Answered once each change is marked as being checked: the card's read right after shows
    // the dry run on its way and polls until the answers land on the plan's steps.
    let started = cloud_dry_run::start(pool, fix)
        .await
        .map_err(|error| AiError::Internal(format!("The dry run could not be started: {error}")))?;
    let (started, changes) = match started {
        cloud_dry_run::Start::Started { changes } => (true, changes),
        // Another dry run of it marked its changes already.
        cloud_dry_run::Start::Busy => (false, changes),
        cloud_dry_run::Start::NotAwaitingApproval => {
            return Err(AiError::BadData(
                "This fix no longer waits for approval, so there is nothing to dry-run."
                    .to_string(),
            ))
        }
        cloud_dry_run::Start::NothingToCheck => {
            return Err(AiError::BadData(NOTHING_TO_DRY_RUN_MESSAGE.to_string()))
        }
    };
    Ok(Json(json!({
        "suggestionId": existing.id,
        "remediationId": existing.id,
        "started": started,
        "changes": changes,
        "ok": true
    })))
}

/// What Dry run again says of a fix with no cloud change to check (`startDryRun`).
pub(super) const NOTHING_TO_DRY_RUN_MESSAGE: &str =
    "This fix changes no cloud account, so there is nothing to dry-run.";

/// The incident or alert a fix is about.
pub(super) fn fix_signal(fix: &AutoRemediationSuggestionRecord) -> Option<Signal> {
    let id = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
    id(&fix.incident_id)
        .map(Signal::Incident)
        .or_else(|| id(&fix.alert_id).map(Signal::Alert))
}

/// The buckets a person's requests about an AI fix's round are counted in
/// (`AutoRemediationRoundRateLimitBucket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoundBucket {
    /// Reading what a fix's round did: polled by the Remediation step.
    Read,
    /// Try again, on a fix whose round stopped or on the record (Code's Try again too).
    TryAgain,
}

impl RoundBucket {
    /// Node's name for the bucket, in its keys.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::TryAgain => "try-again",
        }
    }

    /// Requests one person may make in a window: 1,800 reads (a round at work read every 15
    /// seconds holds 30 in view at once), 30 presses of Try again.
    pub(super) const fn per_user_limit(self) -> u64 {
        match self {
            Self::Read => 1800,
            Self::TryAgain => 30,
        }
    }

    /// What a refused request is told (`REMEDIATION_ROUND_READ_TOO_OFTEN`,
    /// `getRemediationRoundTryAgainRefusal(TooManyTries)`).
    pub(super) const fn refusal(self) -> &'static str {
        match self {
            Self::Read => "You have read AI fixes too often in the last few minutes. Wait a few minutes, then try again.",
            Self::TryAgain => crate::code_task::CODE_TASK_TRY_AGAIN_TOO_MANY_MESSAGE,
        }
    }
}

/// The window both buckets count in, in seconds.
pub(super) const ROUND_RATE_LIMIT_WINDOW_SECONDS: u64 = 15 * 60;

/// Where the counts are kept (Node's keys, so Node's servers and these count together).
pub(super) const ROUND_RATE_LIMIT_KEY_PREFIX: &str = "autoremediationround:rl:";

/// Counts one request of the signed-in person in `bucket` (`AutoRemediationRoundRateLimit`),
/// before anything is read: `Err` with a 429 and `Retry-After` when they went over its limit this
/// window. Every request is counted, a refused one included. A request that names nobody is not
/// counted (its route refuses it), and a counter that cannot be reached lets it through.
pub(super) async fn count_round_request(
    state: &AiState,
    caller: Option<&InteractionProps>,
    bucket: RoundBucket,
) -> Result<(), AiError> {
    let Some(counters) = state.round_counters.as_ref() else {
        return Ok(());
    };
    let Some(user) = caller
        .and_then(|props| props.user_id.as_deref())
        .map(|user| user.trim().to_ascii_lowercase())
        .filter(|user| Uuid::try_parse(user).is_ok_and(|id| id.hyphenated().to_string() == *user))
    else {
        return Ok(());
    };
    let now_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
    let window_ms = ROUND_RATE_LIMIT_WINDOW_SECONDS * 1000;
    let key = format!(
        "{ROUND_RATE_LIMIT_KEY_PREFIX}{}:u:{user}:{}",
        bucket.name(),
        now_ms / window_ms
    );
    let ttl = std::time::Duration::from_secs(ROUND_RATE_LIMIT_WINDOW_SECONDS * 2);
    match counters.increment_with_expiry(&key, ttl).await {
        Ok(count) if count > bucket.per_user_limit() => {
            ou_security::count_rate_limit_refusal(
                bucket.name(),
                ou_security::RateLimitGranularity::Fixed,
            );
            if count == bucket.per_user_limit() + 1 {
                tracing::warn!(
                    "AutoRemediationRoundRateLimit: refused {} requests from user {user} for the rest of this window",
                    bucket.name()
                );
            }
            Err(AiError::TooManyRequestsRetryAfter {
                message: bucket.refusal().to_string(),
                retry_after_seconds: (window_ms - now_ms % window_ms).div_ceil(1000).max(1),
            })
        }
        Ok(_) => Ok(()),
        Err(error) => {
            ou_security::count_rate_limit_unavailable();
            tracing::warn!(
                %error,
                "AutoRemediationRoundRateLimit: rate limit counter unavailable, allowing {} requests unthrottled",
                bucket.name()
            );
            Ok(())
        }
    }
}

/// The service a person's permissions on a fix are read through. A server that has none decides
/// about no fix.
pub(super) fn permissions_service(state: &AiState) -> Result<Arc<ou_db_pg::PgService>, AiError> {
    state.pipeline_store.pg_service().ok_or_else(|| {
        AiError::Internal(
            "This server cannot tell who may decide about a fix, so nothing was done.".to_string(),
        )
    })
}

pub(super) async fn auto_remediation_dismiss(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let suggestion_id = require_suggestion_id(&body)?;

    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(
        Some(&body),
        caller.as_ref(),
        &existing.project_id,
        PipelineAccess::Write,
    )?;
    if let (Some(props), Some(_), Ok(fix), Ok(project)) = (
        caller.as_ref(),
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(suggestion_id),
        Uuid::parse_str(&existing.project_id),
    ) {
        let record = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
        let subject = record(&existing.incident_id)
            .map(Subject::Incident)
            .or_else(|| record(&existing.alert_id).map(Subject::Alert));
        let service = permissions_service(&state)?;
        let person = Person {
            service: &service,
            props,
        };
        person
            .assert_may_decide(Decision::Dismiss, project, fix, subject)
            .await?;
    }
    assert_remediation_products_enabled(
        &state,
        existing.incident_id.is_some(),
        existing.alert_id.is_some(),
        Some(existing.suggestion_type.as_str()),
        false,
    )
    .await?;
    if !matches!(existing.status.as_str(), "Suggested" | "Planning") {
        return Err(AiError::BadData(format!(
            "Only 'Suggested' or 'Planning' remediations can be dismissed (current status: '{}').",
            existing.status
        )));
    }
    if let Some(exp) = opt_str(&body, "expectedPlanFingerprint") {
        let current = compute_remediation_plan_fingerprint(
            &existing.suggestion_type,
            existing.runbook_id.as_deref(),
            existing.command_plan.as_ref(),
            existing.mcp_tool_call_plan.as_ref(),
        );
        if !is_valid_plan_fingerprint(exp) || exp != current {
            return Err(AiError::Conflict(PLAN_CHANGED_MESSAGE.to_string()));
        }
    }

    let now = Utc::now();
    let updated = if let (Some(pool), Ok(pid), Ok(sid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&existing.project_id),
        Uuid::parse_str(suggestion_id),
    ) {
        let user_uuid = acting_user.as_deref().and_then(|s| Uuid::parse_str(s).ok());
        match dismiss_suggestion_cas_pg(pool, pid, sid, user_uuid, now)
            .await
            .map_err(|e| AiError::Internal(format!("failed to dismiss remediation: {e}")))?
        {
            Ok(()) => existing,
            Err(current_status) => {
                return Err(AiError::BadData(format!(
                    "Only 'Suggested' or 'Planning' remediations can be dismissed (current status: '{}').",
                    current_status.unwrap_or_default()
                )));
            }
        }
    } else {
        state
            .pipeline_store
            .update_remediation_suggestion(
                suggestion_id,
                AutoRemediationSuggestionUpdate {
                    status: Some("Dismissed".to_string()),
                    dismissed_by_user_id: acting_user,
                    dismissed_at: Some(now),
                    ..AutoRemediationSuggestionUpdate::default()
                },
            )
            .await?
            .ok_or_else(|| {
                AiError::NotFound(format!(
                    "Auto-remediation suggestion '{suggestion_id}' not found."
                ))
            })?
    };

    if let (Some(pool), Ok(pid)) = (state.pipeline_store.pg_pool(), Uuid::parse_str(&project_id)) {
        let inc_uuid = updated
            .incident_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let al_uuid = updated
            .alert_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let run_uuid = updated
            .ai_run_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let feed_markdown = dismissal_markdown_for_fields(
            &updated.suggestion_type,
            updated.command_plan.as_ref(),
            updated.mcp_tool_call_plan.as_ref(),
            updated.runbook_name_snapshot.as_deref(),
            opt_str(&body, "from"),
        );
        post_remediation_feed(pool, pid, inc_uuid, al_uuid, run_uuid, &feed_markdown, now).await;
        if let (Some(messaging), Ok(sid)) = (
            state.workspace_messaging.as_deref(),
            Uuid::parse_str(suggestion_id),
        ) {
            crate::auto_remediation::chat_message::refresh_kept_messages(
                pool,
                messaging,
                state.dashboard_url.as_deref(),
                crate::auto_remediation::DEFAULT_PRODUCT_NAME,
                pid,
                sid,
            )
            .await;
        }
    }

    Ok(Json(json!({
        "suggestionId": updated.id,
        "remediationId": updated.id,
        "status": "Dismissed",
        "ok": true
    })))
}

pub(super) async fn auto_remediation_save_as_runbook(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    // A runbook is made in Runbooks: not while it is switched off on the server
    // (`ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks)`).
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Runbooks).await?;
    }
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let suggestion_id = require_suggestion_id(&body)?;

    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    let fix = Uuid::parse_str(suggestion_id.trim())
        .map_err(|_| AiError::BadData("suggestionId is required.".to_string()))?;
    // The fix read with the person's own permissions (`findReadableSuggestionId`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &existing.project_id) {
        viewer.assert_reads_fix(fix).await?;
    }
    let pool = state.pipeline_store.pg_pool().ok_or_else(|| {
        AiError::Internal(
            "This server keeps no fixes in PostgreSQL, so none can be saved as a runbook."
                .to_string(),
        )
    })?;
    let service = state.pipeline_store.pg_service();
    let saved = save_verified_fix_as_runbook(
        pool,
        service.as_deref(),
        fix,
        &project_id,
        caller.as_ref(),
        acting_user.as_deref(),
    )
    .await?;
    Ok(Json(json!({
        "suggestionId": existing.id,
        "remediationId": existing.id,
        "runbookId": saved.0.to_string(),
        "runbookName": saved.1,
        "ok": true
    })))
}

/// Writes the verified fix `fix` down as a runbook, as the person asking
/// (`VerifiedFixRunbookSave.save`): only a verified fix of OneUptime AI's own commands or MCP
/// changes, once. The runbook is created with their permissions - whoever may not create runbooks
/// is refused as on the Runbooks page - starts turned off, and is named after the fix, unique in
/// the project. The fix then names it, and its incident's or alert's feed says so. The runbook's
/// id and name.
pub(super) async fn save_verified_fix_as_runbook(
    pool: &sqlx::PgPool,
    service: Option<&ou_db_pg::PgService>,
    fix: Uuid,
    project_id: &str,
    caller: Option<&InteractionProps>,
    acting_user: Option<&str>,
) -> Result<(Uuid, String), AiError> {
    use crate::auto_remediation::mcp_plan::McpCallPlan;
    use crate::auto_remediation::suggestion::{SuggestionType, VerificationStatus};
    use crate::auto_remediation::verified_fix_runbook::{self, SubjectText};

    let read = |error: sqlx::Error| AiError::Internal(format!("failed to read the fix: {error}"));
    let row = sqlx::query(
        r#"SELECT s."projectId", s."incidentId", s."alertId", s."suggestionType",
                  s."verificationStatus", s."commandPlan", s."mcpToolCallPlan",
                  s."savedAsRunbookId",
                  i.title AS "incidentTitle", i."incidentNumber",
                  i."incidentNumberWithPrefix",
                  a.title AS "alertTitle", a."alertNumber", a."alertNumberWithPrefix"
           FROM "AutoRemediationSuggestion" s
           LEFT JOIN "Incident" i ON i."_id" = s."incidentId"
           LEFT JOIN "Alert" a ON a."_id" = s."alertId"
           WHERE s."_id" = $1 AND s."deletedAt" IS NULL"#,
    )
    .bind(fix)
    .fetch_optional(pool)
    .await
    .map_err(read)?
    .ok_or_else(|| {
        AiError::BadData(
            "Auto-remediation suggestion not found (or you do not have access to it).".to_string(),
        )
    })?;
    let fix_project: Uuid = row.try_get("projectId").map_err(read)?;
    let incident_id: Option<Uuid> = row.try_get("incidentId").map_err(read)?;
    let alert_id: Option<Uuid> = row.try_get("alertId").map_err(read)?;
    let text = |column: &str| -> Result<Option<String>, AiError> {
        row.try_get::<Option<String>, _>(column).map_err(read)
    };
    let handle = |with_prefix: Option<String>, number: Option<i32>| {
        with_prefix
            .filter(|handle| !handle.is_empty())
            .or_else(|| number.map(|number| format!("#{number}")))
            .unwrap_or_default()
    };
    let subject = if incident_id.is_some() {
        SubjectText {
            kind: "incident",
            handle: handle(
                text("incidentNumberWithPrefix")?,
                row.try_get("incidentNumber").map_err(read)?,
            ),
            title: text("incidentTitle")?.unwrap_or_default(),
        }
    } else if alert_id.is_some() {
        SubjectText {
            kind: "alert",
            handle: handle(
                text("alertNumberWithPrefix")?,
                row.try_get("alertNumber").map_err(read)?,
            ),
            title: text("alertTitle")?.unwrap_or_default(),
        }
    } else {
        SubjectText {
            kind: "incident",
            ..SubjectText::default()
        }
    };
    let command_plan = CommandPlan::parse(
        row.try_get::<Option<Value>, _>("commandPlan")
            .map_err(read)?
            .as_ref(),
    );
    let mcp_plan = McpCallPlan::parse(
        row.try_get::<Option<Value>, _>("mcpToolCallPlan")
            .map_err(read)?
            .as_ref(),
    );
    let saved_as: Option<Uuid> = row.try_get("savedAsRunbookId").map_err(read)?;
    let saved_as = saved_as.map(|id| id.to_string());
    let input = verified_fix_runbook::Input {
        suggestion_type: text("suggestionType")?
            .as_deref()
            .and_then(SuggestionType::from_value),
        verification_status: text("verificationStatus")?
            .as_deref()
            .and_then(VerificationStatus::from_value),
        command_plan: command_plan.as_ref(),
        mcp_plan: mcp_plan.as_ref(),
        saved_as_runbook_id: saved_as.as_deref(),
        subject: &subject,
    };
    if let Some(refusal) = verified_fix_runbook::refusal(&input) {
        return Err(AiError::BadData(refusal.message().to_string()));
    }
    let draft = verified_fix_runbook::build(&input);

    // Names that start the same, to make this one unique (`QueryHelper.startsWith`).
    let prefix = js_trim_lowercase(&draft.name)
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let taken: Vec<String> = sqlx::query_scalar(
        r#"SELECT name FROM "Runbook"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND CAST(name AS TEXT) ILIKE $2
           LIMIT 1000"#,
    )
    .bind(fix_project)
    .bind(format!("{prefix}%"))
    .fetch_all(pool)
    .await
    .map_err(read)?;
    let name = verified_fix_runbook::unique_name(&draft.name, &taken);

    // As the person: their permission to create runbooks is asked, and the runbook is theirs.
    // Its steps are OneUptime's - what its verified fix ran - so they are written as the
    // server's (`ServerSetColumns`), and it starts turned off: nobody runs it, and OneUptime AI
    // never picks it, until it is reviewed and turned on.
    let props = caller.cloned().unwrap_or_else(|| {
        let mut props = InteractionProps::root();
        props.tenant_id = Some(project_id.to_string());
        props.user_id = acting_user.map(str::to_string);
        props
    });
    let service = service.ok_or_else(|| {
        AiError::Internal(
            "This server cannot create a runbook as the person who asks, so the fix was not saved as one."
                .to_string(),
        )
    })?;
    let table = crate::hooks::table("Runbook")?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(fix_project.to_string()));
    data.insert("name".to_string(), json!(name));
    data.insert("description".to_string(), json!(draft.description));
    data.insert("isEnabled".to_string(), json!(false));
    let mut create_by = ou_db_pg::CreateBy::new(data, props.clone());
    create_by
        .server_set_columns
        .insert("steps".to_string(), json!(draft.steps));
    let created = service.create_with(table, create_by).await?;
    let runbook = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| {
            AiError::BadData("The runbook was not saved. Try again in a moment.".to_string())
        })?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "savedAsRunbookId" = $2 WHERE "_id" = $1"#,
    )
    .bind(fix)
    .bind(runbook)
    .execute(pool)
    .await
    .map_err(|error| {
        AiError::Internal(format!(
            "The runbook was saved, but the fix could not name it: {error}"
        ))
    })?;

    // Best effort: the runbook is saved whatever the feed says.
    let markdown = ou_markdown::escape::FeedMarkdown::template(
        &[
            "📘 Saved OneUptime AI's verified fix as the runbook **",
            "**. It stays off until someone reviews its steps and turns it on.",
        ],
        &[ou_markdown::escape::MarkdownArg::Text(&name)],
    )
    .to_string();
    let feed = match (incident_id, alert_id) {
        (Some(incident), _) => Some((
            ou_model_hooks::incident_feed::INCIDENT_FEED,
            incident,
            ou_model_hooks::incident_feed::IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
        )),
        (None, Some(alert)) => Some((
            ou_model_hooks::alert_feed::ALERT_FEED,
            alert,
            ou_model_hooks::alert_feed::AlertFeedEventType::AUTO_REMEDIATION.as_str(),
        )),
        (None, None) => None,
    };
    if let Some((feed, record, event_type)) = feed {
        let item = ou_model_hooks::feed::FeedItem {
            record_id: record.to_string(),
            project_id: fix_project.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown,
            display_color: Some(crate::auto_remediation::feed::INDIGO_500.to_string()),
            user_id: props.user_id.clone(),
            ..ou_model_hooks::feed::FeedItem::default()
        };
        if ou_model_hooks::feed::create_feed_item(service, feed, item)
            .await
            .is_none()
        {
            tracing::error!(%fix, "the saved runbook could not be said on its fix's feed");
        }
    }
    Ok((runbook, name))
}

/// `text.toLowerCase().trim()`, as `QueryHelper.startsWith` reads its prefix.
pub(super) fn js_trim_lowercase(text: &str) -> String {
    ou_model_hooks::js::trim(&text.to_lowercase()).to_string()
}

pub(super) async fn auto_remediation_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    // Every Try again a person presses, this one and a round's.
    count_round_request(&state, caller.as_ref(), RoundBucket::TryAgain).await?;
    let project_id = require_authorized_project_id(
        &body,
        caller.as_ref(),
        member_or(&state, caller.as_ref(), PipelineAccess::Write),
    )?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;
    let inc = opt_str(&body, "incidentId");
    let al = opt_str(&body, "alertId");
    if inc.is_some() && al.is_some() {
        return Err(AiError::BadData(
            "Send only one of incidentId or alertId.".to_string(),
        ));
    }
    if inc.is_none() && al.is_none() {
        return Err(AiError::BadData(
            "incidentId or alertId is required.".to_string(),
        ));
    }
    // The record read and changeable with the person's own permissions (`findTryAgainSubject`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &project_id) {
        let signal = if let Some(id) = inc {
            Uuid::parse_str(id.trim())
                .map(Signal::Incident)
                .map_err(|_| AiError::BadData("incidentId must be a valid ID.".to_string()))?
        } else {
            Uuid::parse_str(al.unwrap_or_default().trim())
                .map(Signal::Alert)
                .map_err(|_| AiError::BadData("alertId must be a valid ID.".to_string()))?
        };
        viewer.assert_reads(signal).await?;
        if !viewer.may_change(signal).await? {
            return Err(AiError::Forbidden(format!(
                "You do not have permission to change this {}, so you cannot ask OneUptime AI to try fixing it again.",
                signal.word()
            )));
        }
    }

    if let (Some(pool), Ok(pid)) = (state.pipeline_store.pg_pool(), Uuid::parse_str(&project_id)) {
        let outcome = if let Some(inc_str) = inc {
            let inc_uuid = Uuid::parse_str(inc_str)
                .map_err(|_| AiError::BadData("Invalid incidentId.".to_string()))?;
            evaluate_rules_for_incident(pool, pid, inc_uuid)
                .await
                .map_err(AiError::BadData)?
        } else {
            let al_str = al.unwrap_or_default();
            let al_uuid = Uuid::parse_str(al_str)
                .map_err(|_| AiError::BadData("Invalid alertId.".to_string()))?;
            evaluate_rules_for_alert(pool, pid, al_uuid)
                .await
                .map_err(AiError::BadData)?
        };
        return Ok(Json(json!({
            "result": "Evaluated",
            "decisionId": outcome.decision_id.to_string(),
            "suggestionIds": outcome.suggestion_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "startedRunbookExecutionIds": outcome.started_runbook_execution_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "ok": true
        })));
    }

    Ok(Json(json!({ "result": "Evaluated", "ok": true })))
}

fn fix_subject(fix: &AutoRemediationSuggestionRecord) -> Option<Subject> {
    fix.incident_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .map(Subject::Incident)
        .or_else(|| {
            fix.alert_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok())
                .map(Subject::Alert)
        })
}

async fn is_fix_subject_resolved(
    state: &AiState,
    fix: &AutoRemediationSuggestionRecord,
) -> Result<bool, AiError> {
    let (Some(pool), Some(subject)) = (state.pipeline_store.pg_pool(), fix_subject(fix)) else {
        return Ok(false);
    };
    subject
        .is_resolved(pool)
        .await
        .map_err(|e| AiError::Internal(format!("failed to check subject resolution state: {e}")))
}

async fn read_round_run(
    state: &AiState,
    existing: &AutoRemediationSuggestionRecord,
) -> Result<Option<AiRunRecord>, AiError> {
    let Some(rid) = existing.ai_run_id.as_deref() else {
        return Ok(None);
    };
    let run = state.pipeline_store.get_run(rid).await?;
    // Node `RemediationRound.readRun`: a run of another project is no run of this round.
    Ok(run.filter(|r| r.project_id.eq_ignore_ascii_case(&existing.project_id)))
}

pub(super) async fn auto_remediation_round(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    count_round_request(&state, caller.as_ref(), RoundBucket::Read).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Read);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let suggestion_id = require_suggestion_id(&body)?;
    // The fix read with the person's own permissions (`findRoundForViewer`).
    let viewer = Viewer::of(&state, caller.as_ref(), &project_id);
    if let Some(viewer) = &viewer {
        let id = Uuid::parse_str(suggestion_id.trim())
            .map_err(|_| AiError::BadData("suggestionId must be a fix's ID.".to_string()))?;
        viewer.assert_reads_fix(id).await?;
    }
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;

    let run = read_round_run(&state, &existing).await?;
    let raw_events = match run.as_ref() {
        Some(r) => state.pipeline_store.list_run_events(&r.id).await?,
        None => Vec::new(),
    };
    let round_events = filter_round_events(&raw_events, &existing.project_id);
    let applied_steps = get_round_applied_steps(
        existing.command_plan.as_ref(),
        existing.mcp_tool_call_plan.as_ref(),
        existing.runbook_execution_id.as_deref(),
    );
    let is_run_over = run
        .as_ref()
        .is_none_or(|r| is_terminal_run_status(&r.status));
    let mcp_changes = get_round_mcp_changes(existing.mcp_tool_call_plan.as_ref());
    let checks = get_round_checks(&round_events, is_run_over, &mcp_changes);
    let other_check_count = count_round_other_checks(&round_events);
    let explanation = get_round_explanation(&round_events);
    let lifecycle_events = to_lifecycle_events_json(&round_events);

    let mut may_try_again = get_round_try_again_refusal(
        &existing.status,
        existing.ai_run_id.as_deref(),
        run.as_ref().map(|r| r.status.as_str()),
        applied_steps,
    )
    .is_none();
    if may_try_again && is_fix_subject_resolved(&state, &existing).await? {
        may_try_again = false;
    }
    // Try again is offered only to someone who may change the fix's incident or alert
    // (`canViewerChangeSubject`).
    if let (true, Some(viewer), Some(signal)) = (may_try_again, &viewer, fix_signal(&existing)) {
        may_try_again = viewer.may_change(signal).await?;
    }

    Ok(Json(json!({
        "run": run.as_ref().map(to_round_run_json),
        "events": lifecycle_events,
        "checks": checks,
        "otherCheckCount": other_check_count,
        "explanation": explanation,
        "appliedSteps": applied_steps,
        "mayTryAgain": may_try_again
    })))
}

pub(super) async fn auto_remediation_round_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    count_round_request(&state, caller.as_ref(), RoundBucket::TryAgain).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let suggestion_id = require_suggestion_id(&body)?;
    // The fix read with the person's own permissions (`findRoundForViewer`).
    let viewer = Viewer::of(&state, caller.as_ref(), &project_id);
    if let Some(viewer) = &viewer {
        let id = Uuid::parse_str(suggestion_id.trim())
            .map_err(|_| AiError::BadData("suggestionId must be a fix's ID.".to_string()))?;
        viewer.assert_reads_fix(id).await?;
    }
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    // Only someone who may change the fix's incident or alert asks AI to try it again.
    if let (Some(viewer), Some(signal)) = (&viewer, fix_signal(&existing)) {
        if !viewer.may_change(signal).await? {
            return Err(AiError::Forbidden(format!(
                "You do not have permission to change this {}, so you cannot ask OneUptime AI to try this fix again.",
                signal.word()
            )));
        }
    }
    // Node `RemediationFixProducts.assertMayActOn`: refuse when the record's product (or Runbooks
    // for a runbook pick) is switched off on the server.
    if let Some(products) = state.server_products() {
        if existing.incident_id.is_some() {
            products.assert_product_is_on(ProductKey::Incidents).await?;
        } else if existing.alert_id.is_some() {
            products.assert_product_is_on(ProductKey::Alerts).await?;
        }
        if existing.suggestion_type == "Runbook" {
            products.assert_product_is_on(ProductKey::Runbooks).await?;
        }
    }

    let run = read_round_run(&state, &existing).await?;
    let applied_steps = get_round_applied_steps(
        existing.command_plan.as_ref(),
        existing.mcp_tool_call_plan.as_ref(),
        existing.runbook_execution_id.as_deref(),
    );
    if let Some(refusal) = get_round_try_again_refusal(
        &existing.status,
        existing.ai_run_id.as_deref(),
        run.as_ref().map(|r| r.status.as_str()),
        applied_steps,
    ) {
        return Err(AiError::BadData(refusal.message().to_string()));
    }
    if is_fix_subject_resolved(&state, &existing).await? {
        let refusal = if existing.incident_id.is_some() {
            RoundTryAgainRefusal::IncidentResolved
        } else {
            RoundTryAgainRefusal::AlertResolved
        };
        return Err(AiError::BadData(refusal.message().to_string()));
    }

    let new_run_id = Uuid::new_v4();
    if let (Some(pool), Ok(pid), Ok(sid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(suggestion_id),
    ) {
        let now = Utc::now();
        let inc_uuid = existing
            .incident_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let al_uuid = existing
            .alert_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        // The run of the same kind as the last one (`tryAgain`): a round that picks a runbook
        // picks again, one that composes commands or changes composes again. The new run names
        // the fix, so it works that fix, with the provider the last one used.
        let last_run: Option<(Option<String>, Option<Uuid>)> = match existing
            .ai_run_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            Some(last) => sqlx::query_as(
                r#"SELECT "runType", "llmProviderId" FROM "AIRun" WHERE "_id" = $1 AND "projectId" = $2"#,
            )
            .bind(last)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| AiError::Internal(format!("failed to read the fix's last run: {e}")))?,
            None => None,
        };
        let run_type = match &last_run {
            Some((run_type, _)) if run_type.as_deref() == Some("RemediationPlan") => {
                "RemediationPlan"
            }
            None if !matches!(
                existing.suggestion_type.as_str(),
                "CommandPlan" | "McpToolCalls"
            ) =>
            {
                "RemediationPlan"
            }
            _ => "RemediationExecution",
        };
        // The fix names its new run before the run exists, as it was read - one conditional
        // write, so of two presses at once one starts it, and a fix that moved on meanwhile is
        // left alone. What the last run left on it goes: nothing it recorded ran.
        let last_run_id = existing
            .ai_run_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        let admitted = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = 'Planning', "aiRunId" = $1, "commandPlan" = NULL,
                   "mcpToolCallPlan" = NULL, "rationaleMarkdown" = NULL,
                   "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $3 AND "deletedAt" IS NULL AND "status" = $4
                 AND "aiRunId" IS NOT DISTINCT FROM $5"#,
        )
        .bind(new_run_id)
        .bind(now)
        .bind(sid)
        .bind(&existing.status)
        .bind(last_run_id)
        .execute(pool)
        .await
        .map_err(|e| AiError::Internal(format!("failed to start the fix again: {e}")))?;
        if admitted.rows_affected() == 0 {
            return Err(AiError::BadData(
                RoundTryAgainRefusal::AlreadyStarted.message().to_string(),
            ));
        }
        let created = sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "runType", "status", "attemptCount", "handedBackCount",
                   "codeFixRecommendation", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByAutoRemediationSuggestionId", "llmProviderId"
               )
               VALUES ($1, $2, $2, 1, $3, $6, 'Queued', 0, 0, 'NotRecommended', $4, $5, $7, $8)"#,
        )
        .bind(new_run_id)
        .bind(now)
        .bind(pid)
        .bind(inc_uuid)
        .bind(al_uuid)
        .bind(run_type)
        .bind(sid)
        .bind(last_run.and_then(|(_, provider)| provider))
        .execute(pool)
        .await;
        if let Err(e) = created {
            // Named but never created: the fix is put back as it was.
            let _ = sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion"
                   SET "status" = $2, "aiRunId" = $3, "commandPlan" = $4, "mcpToolCallPlan" = $5,
                       "rationaleMarkdown" = $6, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Planning' AND "aiRunId" = $7"#,
            )
            .bind(sid)
            .bind(&existing.status)
            .bind(last_run_id)
            .bind(existing.command_plan.as_ref())
            .bind(existing.mcp_tool_call_plan.as_ref())
            .bind(existing.rationale_markdown.as_deref())
            .bind(new_run_id)
            .execute(pool)
            .await;
            return Err(AiError::Internal(format!(
                "failed to create retry AIRun: {e}"
            )));
        }

        let _ = crate::remediation::enqueue_ou_job(
            pool,
            "AIInvestigation",
            &format!("ai-investigation:{new_run_id}"),
            json!({
                "jobName": "RunAIInvestigation",
                "runId": new_run_id.to_string(),
                "aiRunId": new_run_id.to_string(),
                "projectId": pid.to_string(),
                "runType": run_type,
            }),
        )
        .await;
    }

    Ok(Json(json!({ "runId": new_run_id.to_string() })))
}

// --- Security AI handlers ---
