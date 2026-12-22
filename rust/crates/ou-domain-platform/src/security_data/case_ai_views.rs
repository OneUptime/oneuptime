//! Live PostgreSQL read & evidence-rerun views for Security Case AI Triage and AI Response
//! (`POST /security-case/:caseId/{ai-triage, ai-triage/evidence, ai-response}`).
//!
//! Matches Node's `SecurityCaseTriageStatus`, `SecurityCaseResponseStatus`, and
//! `rerunInvestigationEvidence` contracts consumed by Dashboard AI cards (`#16397`).

use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_case_ai_response::{
    get_case_not_started_reason, get_not_started_reason as get_response_not_started_reason,
};
use crate::security_case_triage::get_not_started_reason as get_triage_not_started_reason;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::ask_ai::tools::{all_tools, offered_tool_names};
use ou_ai::investigation_report::{
    build_investigation_evidence, citation_number, collect_investigation_tool_calls,
    is_rerunnable_evidence_tool, iso_date, pin_evidence_arguments_to_investigation_time,
    InvestigationEvent,
};
use ou_ai::redaction::{RedactionOptions, ToolResultSerializer};
use ou_ai::telemetry_read_scope::reads_company_ai_chats;
use ou_ai::toolbox::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const MAX_TRIAGE_EVENTS: i64 = 500;
const ANALYSIS_SETTLEMENT_TIMEOUT_MINS: i64 = 10;
const REPORT_CLOCK_SKEW_SECS: i64 = 60;
const MAX_EVIDENCE_TEXT_LENGTH: usize = 12_000;
const AI_ACTION_LOG_LIMIT: i64 = 100;

/// Checks whether the caller represented by `props` may read `case_uuid` in `project_id`.
pub(super) async fn reads_security_case_with_props(
    service: &PgService,
    props: &InteractionProps,
    project_id: &str,
    case_uuid: Uuid,
) -> Result<bool, PlatformError> {
    let Some(table) = find_table("SecurityCase") else {
        return Ok(false);
    };
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
    ]);
    let row = service
        .find_one_by_id(table, case_uuid, Some(&select), props)
        .await
        .map_err(crate::dashboards_integrations::map_db_error)?;
    Ok(row.as_ref().is_some_and(|r| {
        r.get("projectId")
            .and_then(Value::as_str)
            .is_some_and(|pid| pid.eq_ignore_ascii_case(project_id))
    }))
}

fn read_ai_mode(raw: Option<&str>) -> &'static str {
    match raw {
        Some("Ask") => "Ask",
        Some("OnItsOwn") => "OnItsOwn",
        _ => "Off",
    }
}

fn parse_tool_arguments(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

fn parse_json_object(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

async fn load_ai_run_events(
    pool: &PgPool,
    project_uuid: Uuid,
    run_id: Uuid,
    with_arguments: bool,
) -> Result<Vec<InvestigationEvent>, PlatformError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "sequence", "eventType", "toolName", "resultSummary",
                  "createdAt", "citationId", "toolArguments"
           FROM "AIRunEvent"
           WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "sequence" ASC
           LIMIT $3"#,
    )
    .bind(run_id)
    .bind(project_uuid)
    .bind(MAX_TRIAGE_EVENTS)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut events = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let sequence: i32 = row
            .try_get::<Option<i32>, _>("sequence")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<i64>, _>("sequence")
                    .ok()
                    .flatten()
                    .and_then(|v| i32::try_from(v).ok())
            })
            .unwrap_or(0);
        let event_type: String = row
            .try_get::<Option<String>, _>("eventType")
            .ok()
            .flatten()
            .unwrap_or_default();
        let tool_name: Option<String> = row.try_get("toolName").ok().flatten();
        let result_summary: Option<Value> = row.try_get("resultSummary").ok().flatten();
        let created_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or_else(Utc::now);
        let citation_id: Option<String> = if with_arguments {
            row.try_get("citationId").ok().flatten()
        } else {
            None
        };
        let tool_arguments = if with_arguments {
            let parsed = parse_tool_arguments(row.try_get("toolArguments").ok().flatten());
            (!parsed.is_empty()).then_some(Value::Object(parsed))
        } else {
            None
        };
        events.push(InvestigationEvent {
            id,
            sequence,
            event_type,
            tool_name,
            tool_arguments,
            result_summary,
            citation_id,
            created_at,
        });
    }
    Ok(events)
}

/// Reads the full `SecurityCaseTriageStatusView` payload from PostgreSQL
/// (`SecurityCaseTriageStatus.read`).
pub(super) async fn read_case_ai_triage_pg(
    state: &PlatformDomainState,
    pool: &PgPool,
    headers: &RequestHeaders,
    project_id: &str,
    project_uuid: Uuid,
    case_uuid: Uuid,
) -> Result<Value, PlatformError> {
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let props = headers.props()?;
    if !reads_security_case_with_props(&service, props, project_id, case_uuid).await? {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    }

    let now = state.config.now();
    let run_row = sqlx::query(
        r#"SELECT "_id", "status", "createdAt", "startedAt", "completedAt",
                  "toolCallCount", "totalTokens", "errorMessage"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'Investigation'
             AND "triggeredBySecurityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .bind(case_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut is_active = false;
    let mut is_report_pending = false;
    let mut finished_without_report = false;
    let mut steps: Vec<Value> = Vec::new();
    let mut evidence: Vec<Value> = Vec::new();
    let mut run_json = Value::Null;

    if let Some(ref row) = run_row {
        let run_id: Uuid = row
            .try_get("_id")
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        let status: Option<String> = row.try_get("status").ok().flatten();
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
        let started_at: Option<DateTime<Utc>> = row.try_get("startedAt").ok().flatten();
        let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();
        let tool_call_count: i64 = row
            .try_get::<Option<i32>, _>("toolCallCount")
            .ok()
            .flatten()
            .map(i64::from)
            .or_else(|| {
                row.try_get::<Option<i64>, _>("toolCallCount")
                    .ok()
                    .flatten()
            })
            .unwrap_or(0)
            .max(0);
        let total_tokens: i64 = row
            .try_get::<Option<i32>, _>("totalTokens")
            .ok()
            .flatten()
            .map(i64::from)
            .or_else(|| row.try_get::<Option<i64>, _>("totalTokens").ok().flatten())
            .unwrap_or(0)
            .max(0);
        let raw_error: Option<String> = row.try_get("errorMessage").ok().flatten();
        let status_str = status.as_deref().unwrap_or("");
        let is_completed = status_str == "Completed";
        let show_error = matches!(status_str, "Error" | "Cancelled" | "Stale");

        run_json = json!({
            "_id": run_id.to_string(),
            "status": status,
            "createdAt": created_at.map(|d| d.to_rfc3339()),
            "startedAt": started_at.map(|d| d.to_rfc3339()),
            "completedAt": completed_at.map(|d| d.to_rfc3339()),
            "toolCallCount": tool_call_count,
            "totalTokens": total_tokens,
            "errorMessage": if show_error { raw_error } else { None },
        });

        let case_row = sqlx::query(
            r#"SELECT "aiTriagedAt", "aiTriageReport"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let ai_triaged_at: Option<DateTime<Utc>> = case_row
            .as_ref()
            .and_then(|r| r.try_get("aiTriagedAt").ok().flatten());
        let ai_triage_report: Option<String> = case_row
            .as_ref()
            .and_then(|r| r.try_get("aiTriageReport").ok().flatten());

        let events = load_ai_run_events(pool, project_uuid, run_id, is_completed).await?;

        is_active = matches!(status_str, "Queued" | "Running");
        let is_report_from_latest_run = if is_completed {
            let from_latest = ai_triaged_at.is_some_and(|triaged| {
                completed_at
                    .is_none_or(|done| triaged >= done - Duration::seconds(REPORT_CLOCK_SKEW_SECS))
            });
            let has_settled_event = events
                .iter()
                .any(|ev| matches!(ev.event_type.as_str(), "RunCompleted" | "RunFailed"));
            let is_past_settlement = completed_at.is_some_and(|done| {
                now - done > Duration::minutes(ANALYSIS_SETTLEMENT_TIMEOUT_MINS)
            });
            let is_settled = has_settled_event || is_past_settlement;
            is_report_pending = !from_latest && !is_settled;
            finished_without_report = !from_latest && is_settled;
            from_latest
        } else {
            false
        };

        let is_on_its_way = is_active || is_report_pending;
        if is_on_its_way {
            for ev in &events {
                if !matches!(
                    ev.event_type.as_str(),
                    "ToolCallCompleted" | "ToolCallFailed"
                ) {
                    continue;
                }
                let Some(tool_name) = ev.tool_name.as_deref().filter(|n| !n.is_empty()) else {
                    continue;
                };
                let mut step = json!({
                    "toolName": tool_name,
                    "failed": ev.event_type == "ToolCallFailed",
                });
                if let Some(rc) = ev
                    .result_summary
                    .as_ref()
                    .and_then(|s| s.get("rowCount"))
                    .and_then(Value::as_i64)
                {
                    step["rowCount"] = json!(rc);
                }
                steps.push(step);
            }
        }

        if is_report_from_latest_run {
            if let Some(report) = ai_triage_report.as_deref().filter(|r| !r.trim().is_empty()) {
                evidence = build_investigation_evidence(&events, report);
            }
        }
    }

    let is_on_its_way = is_active || is_report_pending;
    let not_started_reason = if is_on_its_way {
        Value::Null
    } else {
        match get_triage_not_started_reason(pool, state.project_llm.as_deref(), project_uuid, false)
            .await
        {
            Some(code) => json!({
                "code": code.as_str(),
                "message": code.message(),
            }),
            None => Value::Null,
        }
    };

    let is_automatic_triage_on: bool = sqlx::query_scalar(
        r#"SELECT "enableAutomaticSecurityCaseTriage"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(false);

    Ok(json!({
        "run": run_json,
        "steps": steps,
        "isReportPending": is_report_pending,
        "finishedWithoutReport": finished_without_report,
        "evidence": evidence,
        "notStartedReason": not_started_reason,
        "isAutomaticTriageOn": is_automatic_triage_on,
    }))
}

fn build_clickhouse_query_client(
    state: &PlatformDomainState,
) -> Option<Arc<dyn ClickHouseQueryClient>> {
    let ch_cfg = state.config.clickhouse.as_ref()?;
    let client = HttpClickHouseQueryClient::new(
        ch_cfg.url.clone(),
        ch_cfg.username.clone(),
        ch_cfg.password.clone(),
        ch_cfg.database.clone(),
    )
    .ok()?;
    let client = match ClickHouseClient::new(ch_cfg.clone()) {
        Ok(native) => client.with_native_client(native),
        Err(_) => client,
    };
    Some(Arc::new(client))
}

/// Re-runs one cited read-only investigation tool under the viewer's own permissions
/// (`POST /security-case/:caseId/ai-triage/evidence`, matching `rerunInvestigationEvidence`).
pub(super) async fn rerun_case_ai_triage_evidence_pg(
    state: &PlatformDomainState,
    pool: &PgPool,
    headers: &RequestHeaders,
    project_id: &str,
    project_uuid: Uuid,
    case_uuid: Uuid,
    body: &Value,
) -> Result<Value, PlatformError> {
    let run_id_text = body
        .get("runId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let run_uuid = Uuid::parse_str(run_id_text)
        .map_err(|_| PlatformError::BadData("runId must be a valid ID.".to_string()))?;

    let citation_id = body
        .get("citationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if citation_number(&citation_id).is_none() {
        return Err(PlatformError::BadData(
            r#"citationId must be a citation marker such as "C1"."#.to_string(),
        ));
    }

    let mut viewer_props = headers.props()?.clone();
    viewer_props.is_multi_tenant_request = false;
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    if !reads_security_case_with_props(&service, &viewer_props, project_id, case_uuid).await? {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    }

    let run_exists: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIRun"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "runType" = 'Investigation'
             AND "triggeredBySecurityCaseId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_uuid)
    .bind(project_uuid)
    .bind(case_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;
    if run_exists.is_none() {
        return Err(PlatformError::BadData(
            "This triage was not found for this case.".to_string(),
        ));
    }

    let events = load_ai_run_events(pool, project_uuid, run_uuid, true).await?;
    let tool_call = collect_investigation_tool_calls(&events, None)
        .into_iter()
        .find(|record| record.citation_id == citation_id)
        .ok_or_else(|| {
            PlatformError::BadData("This evidence is no longer available.".to_string())
        })?;
    if !is_rerunnable_evidence_tool(&tool_call.tool_name) {
        return Err(PlatformError::BadData(
            "This evidence can't be re-run.".to_string(),
        ));
    }

    if all_tools().any(|tool| tool.name == tool_call.tool_name) {
        let permitted = offered_tool_names(&viewer_props, true);
        if !permitted.iter().any(|name| name == &tool_call.tool_name) {
            return Err(PlatformError::BadData(format!(
                "Permission denied for tool: {}",
                tool_call.tool_name
            )));
        }
    }

    let (args, is_pinned) = pin_evidence_arguments_to_investigation_time(
        &tool_call.tool_name,
        &tool_call.raw_arguments,
        tool_call.started_at.or(tool_call.executed_at),
    );

    let caller = ToolCallerContext {
        project_id: project_uuid,
        user_id: viewer_props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok()),
        ai_run_id: None,
        allow_mutations: false,
        shared_report_of: None,
    };
    let clickhouse = build_clickhouse_query_client(state);
    let mut executor = PgClickHouseToolExecutor::new(pool.clone(), clickhouse, caller)
        .with_viewer_resource_access(service, viewer_props.clone());
    if reads_company_ai_chats(&viewer_props, project_uuid) {
        executor = executor.reading_company_ai_chats();
    }

    let outcome = executor
        .execute_observability_tool(&project_uuid.to_string(), &tool_call.tool_name, &args)
        .await
        .map_err(|msg| {
            PlatformError::BadData(if msg.is_empty() {
                "This evidence could not be loaded.".to_string()
            } else {
                msg
            })
        })?;
    if !outcome.success {
        return Err(PlatformError::BadData(
            outcome
                .error_message
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "This evidence could not be loaded.".to_string()),
        ));
    }

    let mut text = ToolResultSerializer::redact_and_omit_embedded_data(
        &outcome.text,
        RedactionOptions::default(),
    )
    .text;
    let mut is_truncated = false;
    if text.encode_utf16().count() > MAX_EVIDENCE_TEXT_LENGTH {
        let units: Vec<u16> = text.encode_utf16().take(MAX_EVIDENCE_TEXT_LENGTH).collect();
        text = String::from_utf16_lossy(&units);
        is_truncated = true;
    }

    let mut answer = Map::new();
    answer.insert("citationId".to_string(), Value::String(citation_id));
    answer.insert(
        "toolName".to_string(),
        Value::String(tool_call.tool_name.clone()),
    );
    answer.insert("label".to_string(), Value::String(tool_call.label.clone()));
    answer.insert(
        "rowCount".to_string(),
        Value::from(u64::try_from(outcome.row_count.unwrap_or(0)).unwrap_or(u64::MAX)),
    );
    answer.insert("isTruncated".to_string(), Value::Bool(is_truncated));
    answer.insert(
        "executedAt".to_string(),
        Value::String(iso_date(state.config.now())),
    );
    answer.insert(
        "isPinnedToInvestigationTime".to_string(),
        Value::Bool(is_pinned),
    );
    answer.insert("text".to_string(), Value::String(text));
    if let Some(executed_at) = tool_call.executed_at {
        answer.insert(
            "investigatedAt".to_string(),
            Value::String(iso_date(executed_at)),
        );
    }
    Ok(Value::Object(answer))
}

async fn load_user_display_names(pool: &PgPool, ids: &[Uuid]) -> HashMap<Uuid, String> {
    if ids.is_empty() {
        return HashMap::new();
    }
    let rows = sqlx::query(r#"SELECT "_id", "name", "email" FROM "User" WHERE "_id" = ANY($1)"#)
        .bind(ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let mut map = HashMap::new();
    for row in rows {
        let Ok(uid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: Option<String> = row.try_get("name").ok().flatten();
        let email: Option<String> = row.try_get("email").ok().flatten();
        let display = name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .or_else(|| {
                email
                    .and_then(|e| e.split('@').next().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
            });
        if let Some(display) = display {
            map.insert(uid, display);
        }
    }
    map
}

/// Reads the full `SecurityCaseAiResponseView` payload from PostgreSQL
/// (`SecurityCaseResponseStatus.read`).
pub(super) async fn read_case_ai_response_pg(
    state: &PlatformDomainState,
    pool: &PgPool,
    headers: &RequestHeaders,
    project_id: &str,
    project_uuid: Uuid,
    case_uuid: Uuid,
) -> Result<Value, PlatformError> {
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let props = headers.props()?;
    if !reads_security_case_with_props(&service, props, project_id, case_uuid).await? {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    }

    let case_row = sqlx::query(
        r#"SELECT "aiResponseState", "aiHandOffReason", "aiTookCaseAt", "aiNextLookAt",
                  "aiClosedAt", "aiHoldOutcome", "aiHoldUntil", "aiHoldEndedAt",
                  "aiHoldEndedByUserId"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let project_row = sqlx::query(
        r#"SELECT "enableAutomaticSecurityCaseResponse",
                  "securityCaseAiCaseMode", "securityCaseAiEdgeMode",
                  "securityCaseAiAccountsMode", "securityCaseAiHostsMode",
                  "securityCaseAiCodeMode", "securityCaseAiCloseMode"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let action_rows = sqlx::query(
        r#"SELECT "_id", "kind", "status", "reason", "handOffReason",
                  "area", "mode", "stepKey", "target", "evidence", "report",
                  "securityPlaybookRunId", "detectionRuleId",
                  "askedAt", "decidedAt", "decidedByUserId",
                  "doneAt", "undoneAt", "undoneByUserId", "createdAt"
           FROM "SecurityCaseAiAction"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_uuid)
    .bind(case_uuid)
    .bind(AI_ACTION_LOG_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let run_row = sqlx::query(
        r#"SELECT "_id", "status", "createdAt", "completedAt", "errorMessage"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'SecurityCaseResponse'
             AND "triggeredBySecurityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .bind(case_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    let mut user_ids: HashSet<Uuid> = HashSet::new();
    let hold_ended_by: Option<Uuid> = case_row
        .as_ref()
        .and_then(|r| r.try_get("aiHoldEndedByUserId").ok().flatten());
    if let Some(uid) = hold_ended_by {
        user_ids.insert(uid);
    }
    for row in &action_rows {
        if let Ok(Some(uid)) = row.try_get::<Option<Uuid>, _>("decidedByUserId") {
            user_ids.insert(uid);
        }
        if let Ok(Some(uid)) = row.try_get::<Option<Uuid>, _>("undoneByUserId") {
            user_ids.insert(uid);
        }
    }
    let user_id_list: Vec<Uuid> = user_ids.into_iter().collect();
    let names = load_user_display_names(pool, &user_id_list).await;

    let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
    let mut not_started = get_response_not_started_reason(
        pool,
        &service,
        &env,
        state.project_llm.as_deref(),
        project_uuid,
    )
    .await;
    if not_started.is_none() {
        not_started = get_case_not_started_reason(pool, project_uuid, case_uuid).await;
    }

    let is_on: bool = project_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<bool>, _>("enableAutomaticSecurityCaseResponse")
                .ok()
                .flatten()
        })
        .unwrap_or(false);
    let col_str = |col: &str| -> Option<String> {
        project_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<String>, _>(col).ok().flatten())
    };
    let modes = json!({
        "Case": read_ai_mode(col_str("securityCaseAiCaseMode").as_deref()),
        "Edge": read_ai_mode(col_str("securityCaseAiEdgeMode").as_deref()),
        "Accounts": read_ai_mode(col_str("securityCaseAiAccountsMode").as_deref()),
        "Hosts": read_ai_mode(col_str("securityCaseAiHostsMode").as_deref()),
        "Code": read_ai_mode(col_str("securityCaseAiCodeMode").as_deref()),
        "Close": read_ai_mode(col_str("securityCaseAiCloseMode").as_deref()),
    });

    let actions: Vec<Value> = action_rows
        .iter()
        .map(|row| {
            let id: String = row
                .try_get::<Uuid, _>("_id")
                .map(|u| u.to_string())
                .unwrap_or_default();
            let kind: Option<String> = row.try_get("kind").ok().flatten();
            let status: Option<String> = row.try_get("status").ok().flatten();
            let playbook_run_id: Option<Uuid> =
                row.try_get("securityPlaybookRunId").ok().flatten();
            let detection_rule_id: Option<Uuid> = row.try_get("detectionRuleId").ok().flatten();
            let decided_by: Option<Uuid> = row.try_get("decidedByUserId").ok().flatten();
            let undone_by: Option<Uuid> = row.try_get("undoneByUserId").ok().flatten();
            let report: Option<String> = if kind.as_deref() == Some("CloseCase") {
                row.try_get("report").ok().flatten()
            } else {
                None
            };
            let iso = |col: &str| -> Option<String> {
                row.try_get::<Option<DateTime<Utc>>, _>(col)
                    .ok()
                    .flatten()
                    .map(|d| d.to_rfc3339())
            };
            let is_decided_on_card = status.as_deref() == Some("Asked") && playbook_run_id.is_none();
            json!({
                "_id": id,
                "kind": kind,
                "status": status,
                "reason": row.try_get::<Option<String>, _>("reason").ok().flatten(),
                "handOffReason": row.try_get::<Option<String>, _>("handOffReason").ok().flatten(),
                "area": row.try_get::<Option<String>, _>("area").ok().flatten(),
                "mode": row.try_get::<Option<String>, _>("mode").ok().flatten(),
                "stepKey": row.try_get::<Option<String>, _>("stepKey").ok().flatten(),
                "target": row.try_get::<Option<String>, _>("target").ok().flatten(),
                "evidence": Value::Object(parse_json_object(row.try_get("evidence").ok().flatten())),
                "report": report,
                "securityPlaybookRunId": playbook_run_id.map(|u| u.to_string()),
                "detectionRuleId": detection_rule_id.map(|u| u.to_string()),
                "askedAt": iso("askedAt"),
                "decidedAt": iso("decidedAt"),
                "decidedByName": decided_by.and_then(|u| names.get(&u).cloned()),
                "doneAt": iso("doneAt"),
                "undoneAt": iso("undoneAt"),
                "undoneByName": undone_by.and_then(|u| names.get(&u).cloned()),
                "createdAt": iso("createdAt"),
                "isDecidedOnCard": is_decided_on_card,
            })
        })
        .collect();

    let run_json = match run_row {
        Some(ref row) => json!({
            "_id": row.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
            "status": row.try_get::<Option<String>, _>("status").ok().flatten(),
            "createdAt": row.try_get::<Option<DateTime<Utc>>, _>("createdAt").ok().flatten().map(|d| d.to_rfc3339()),
            "completedAt": row.try_get::<Option<DateTime<Utc>>, _>("completedAt").ok().flatten().map(|d| d.to_rfc3339()),
            "errorMessage": row.try_get::<Option<String>, _>("errorMessage").ok().flatten(),
        }),
        None => Value::Null,
    };

    let hold_outcome: Option<String> = case_row
        .as_ref()
        .and_then(|r| r.try_get("aiHoldOutcome").ok().flatten());
    let hold_json = match hold_outcome {
        Some(outcome) if !outcome.is_empty() => json!({
            "outcome": outcome,
            "until": case_row.as_ref().and_then(|r| r.try_get::<Option<DateTime<Utc>>, _>("aiHoldUntil").ok().flatten()).map(|d| d.to_rfc3339()),
            "endedAt": case_row.as_ref().and_then(|r| r.try_get::<Option<DateTime<Utc>>, _>("aiHoldEndedAt").ok().flatten()).map(|d| d.to_rfc3339()),
            "endedByName": hold_ended_by.and_then(|u| names.get(&u).cloned()),
        }),
        _ => Value::Null,
    };

    let case_str = |col: &str| -> Option<String> {
        case_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<String>, _>(col).ok().flatten())
    };
    let case_iso = |col: &str| -> Option<String> {
        case_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<DateTime<Utc>>, _>(col).ok().flatten())
            .map(|d| d.to_rfc3339())
    };

    Ok(json!({
        "isOn": is_on,
        "modes": modes,
        "state": case_str("aiResponseState"),
        "handOffReason": case_str("aiHandOffReason"),
        "tookCaseAt": case_iso("aiTookCaseAt"),
        "nextLookAt": case_iso("aiNextLookAt"),
        "closedAt": case_iso("aiClosedAt"),
        "run": run_json,
        "actions": actions,
        "notStartedReason": not_started.map(|code| json!({
            "code": code.as_str(),
            "message": code.message(),
        })),
        "hold": hold_json,
    }))
}
