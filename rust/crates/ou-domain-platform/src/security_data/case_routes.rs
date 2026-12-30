//! SecurityCaseAPI overview, incident declaration, AI triage/response, and evidence handlers.

use super::case_ai_views::{
    read_case_ai_response_pg, read_case_ai_triage_pg, rerun_case_ai_triage_evidence_pg,
};
use super::case_overview::{
    build_calendar_window, empty_ai_measures_json, empty_riskiest_entities_json,
    load_pg_security_case_overview, resolve_overview_timezone, PgOverviewRequest,
    OVERVIEW_CASE_WINDOW_DAYS, OVERVIEW_DETECTION_WINDOW_DAYS,
};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::file_response::attachment_response;
use crate::security_case_ai_hold::{end_hold, AiHoldOutcome};
use crate::security_case_ai_response::take_over_case;
use crate::security_case_incident_links::{
    declare_incident_for_case, DeclareIncidentError, DeclareIncidentForCase,
};
use crate::state::{PlatformDomainState, StoredFile};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    caller_reads_in_project, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use ou_config::EnvSource;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::stored_files::{hold_for_files, size_of_files, COPIES_WHILE_SENT};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, PgHookRegistry, PgService, PgServiceConfig,
    RbacEngine, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// Exact 404 message returned by `GET /security-case-evidence/file/{projectId}/{evidenceId}`
/// (`SecurityCaseEvidenceAPI.EVIDENCE_FILE_NOT_FOUND_MESSAGE`).
const EVIDENCE_FILE_NOT_FOUND_MESSAGE: &str = "Evidence not found";

/// Computes Security > Overview metrics matching Node's `SecurityCaseAPI.ts:1586` &
/// `SecurityOverviewMetrics.ts` (`#14475` Finding 8, `#16398`).
pub(super) async fn security_case_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading security cases takes a Security role, or Project Owner or Project Admin.",
    )?;

    let now = state.config.now();
    let tz = resolve_overview_timezone(body.as_ref().map(|b| &b.0));

    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(project_id.trim()))
    {
        let payload = load_pg_security_case_overview(&PgOverviewRequest {
            state: &state,
            pool,
            headers: &headers,
            project_id: &project_id,
            project_uuid,
            caller_user_id: principal.user_id.as_deref(),
            now,
            tz,
        })
        .await?;
        return Ok(Json(payload));
    }

    let (case_day_keys, _) = build_calendar_window(now, OVERVIEW_CASE_WINDOW_DAYS, tz);
    let (detection_day_keys, _) = build_calendar_window(now, OVERVIEW_DETECTION_WINDOW_DAYS, tz);

    // In-memory store fallback (unit tests): still return the full Node overview shape.
    let cases = state.store.list_security_cases(&project_id).await?;
    let open_cases = cases
        .iter()
        .filter(|c| !c.status.eq_ignore_ascii_case("closed"))
        .count();
    let cases_opened_per_day: Vec<Value> = case_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();
    let detections_per_day: Vec<Value> = detection_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();

    Ok(Json(json!({
        "projectId": project_id,
        "generatedAt": now.to_rfc3339(),
        "caseWindowInDays": OVERVIEW_CASE_WINDOW_DAYS,
        "detectionWindowInDays": OVERVIEW_DETECTION_WINDOW_DAYS,
        "myOpenCases": 0,
        "runsWaitingForApproval": 0,
        "isTruncated": false,
        "totalCases": cases.len(),
        "cases": cases,
        "metrics": {
            "openCases": open_cases,
            "unassignedOpenCases": open_cases,
            "openByPriority": {},
            "openByStatus": {},
            "criticalOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("critical")).count(),
            "highOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("high")).count(),
            "casesOpenedInWindow": cases.len(),
            "casesClosedInWindow": cases.len().saturating_sub(open_cases),
            "verdictsInWindow": {},
            "meanTimeToAcknowledgeInMinutes": null,
            "meanTimeToContainInMinutes": null,
            "meanTimeToCloseInMinutes": null,
            "casesOpenedPerDay": cases_opened_per_day,
            "detectionsPerDay": detections_per_day,
            "detectionsInWindow": 0,
            "topRules": [],
            "topTactics": [],
        },
        "aiMeasures": empty_ai_measures_json(),
        "riskiestEntities": empty_riskiest_entities_json(),
        "priorities": [],
        "statuses": [],
    })))
}

fn incident_hooked_pg_service(
    pool: &PgPool,
    state: &PlatformDomainState,
) -> Result<PgService, PlatformError> {
    let mut hooks = PgHookRegistry::new();
    let deps = IncidentsHookDeps::new(state.config.is_billing_enabled).with_postgres(pool.clone());
    register_incident_hooks(&mut hooks, &deps)
        .map_err(|e| PlatformError::Internal(e.to_string()))?;
    let config = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        rbac: RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled),
        hooks,
        ..PgServiceConfig::without_key()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

fn parse_optional_policy_ids(body: &Value) -> Result<Vec<Uuid>, PlatformError> {
    let Some(raw) = body.get("onCallDutyPolicies").filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(PlatformError::BadData(
            "onCallDutyPolicies must be an array of policy IDs.".to_string(),
        ));
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item
            .as_str()
            .map(str::trim)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Err(PlatformError::BadData(
                "Each on-call duty policy ID must be a valid UUID.".to_string(),
            ));
        };
        ids.push(id);
    }
    Ok(ids)
}

fn map_declare_incident_error(err: DeclareIncidentError) -> PlatformError {
    match err {
        DeclareIncidentError::BadData(msg) => PlatformError::BadData(msg),
        DeclareIncidentError::NotAuthorized(msg) => PlatformError::NotAuthorized(msg),
        DeclareIncidentError::Internal(msg) => PlatformError::Internal(msg),
        DeclareIncidentError::Failed(code, message) => PlatformError::Refused { code, message },
    }
}

/// Declares a real `Incident` from a `SecurityCase` (`SecurityCaseAPI.ts:704`, `#14475` Finding 2,
/// `#16354`). Enforces per-case label/team-scoped RBAC via `assert_case_updatable_by_caller`,
/// validates `onCallDutyPolicies` belong to the case's project, and creates the `Incident`
/// through `PgService::create` so all `Incident` model hooks fire.
pub(super) async fn security_case_declare_incident(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Declaring an incident for a case takes a role that can work security cases.",
    )?;
    assert_table_permission(
        &principal,
        "Incident",
        DatabaseRequestType::Create,
        "Declaring an incident takes a role that can create incidents in this project.",
    )?;

    let body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    let parse_severity_uuid = || -> Result<Uuid, PlatformError> {
        body.get("incidentSeverityId")
            .and_then(Value::as_str)
            .map(str::trim)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| PlatformError::BadData("Choose the incident's severity.".to_string()))
    };

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let severity_uuid = parse_severity_uuid()?;
        let policy_ids = parse_optional_policy_ids(&body)?;

        let service = match state.hooked_service.clone() {
            Some(svc) => svc,
            None => Arc::new(incident_hooked_pg_service(pool, &state)?),
        };
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let case_row = sqlx::query(
            r#"SELECT "_id", "title", "description", "incidentId", "caseNumberWithPrefix"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| PlatformError::NotFound("This case could not be found.".to_string()))?;

        if case_row
            .try_get::<Option<Uuid>, _>("incidentId")
            .ok()
            .flatten()
            .is_some()
        {
            return Err(PlatformError::BadData(
                "An incident is already declared for this case.".to_string(),
            ));
        }

        let sev_row = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("isArchived", FALSE) AS "isArchived"
               FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(severity_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| {
            PlatformError::BadData("That incident severity does not exist.".to_string())
        })?;

        if sev_row.try_get::<bool, _>("isArchived").unwrap_or(false) {
            return Err(PlatformError::BadData(
                "That incident severity is archived. Choose an active severity.".to_string(),
            ));
        }

        let case_title: String = case_row.try_get("title").unwrap_or_default();
        let case_desc: String = case_row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let case_num: String = case_row
            .try_get::<Option<String>, _>("caseNumberWithPrefix")
            .ok()
            .flatten()
            .unwrap_or_default();
        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let env = EnvSource::from_process_env().unwrap_or_default();
        let messaging: Arc<dyn WorkspaceMessaging> =
            state.workspace_messaging.clone().ok_or_else(|| {
                PlatformError::Internal("Workspace messaging is not configured.".to_string())
            })?;
        let declared = declare_incident_for_case(&DeclareIncidentForCase {
            pool,
            service: service.as_ref(),
            clickhouse: state.store.clickhouse_client(),
            workspace_messaging: messaging,
            dashboard_url: DashboardUrl::from_env(&env),
            project_id: project_uuid,
            case_id: case_uuid,
            case_number: &case_num,
            case_title: &case_title,
            case_description: &case_desc,
            incident_severity_id: severity_uuid,
            on_call_duty_policy_ids: &policy_ids,
            declared_by: Some(headers.props()?),
            actor_user_id,
            timeline_by: None,
        })
        .await
        .map_err(map_declare_incident_error)?;

        return Ok(Json(json!({
            "caseId": case_id,
            "incidentId": declared.incident_id.to_string(),
            "incidentNumber": declared.incident_number,
        })));
    }

    // In-memory store path (unit tests): enforce duplicate refusal & severity requirement.
    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    if case.declared_incident_id.is_some() {
        return Err(PlatformError::BadData(
            "An incident is already declared for this case.".to_string(),
        ));
    }
    let _severity_uuid = parse_severity_uuid()?;
    let _policy_ids = parse_optional_policy_ids(&body)?;
    let incident_id = Uuid::new_v4().to_string();
    case.declared_incident_id = Some(incident_id.clone());
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({
        "caseId": case_id,
        "incidentId": incident_id,
        "incidentNumber": "#1",
    })))
}

/// Node's refusal of a case's AI triage, its evidence and its run to somebody who may not read
/// security cases.
const READING_CASE_TRIAGE_REFUSED: &str =
    "Reading a case's AI triage takes a Security role, or Project Owner or Project Admin.";

/// Node's refusal of a case's AI work to somebody who may not change security cases
/// (`SecurityCaseAPI.readCaseToWorkWithAi`).
const WORKING_CASE_WITH_AI_REFUSED: &str =
    "Asking OneUptime AI to work a case takes a role that can work security cases.";

pub(super) async fn security_case_ai_triage(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let payload =
            read_case_ai_triage_pg(&state, pool, &headers, &project_id, project_uuid, case_uuid)
                .await?;
        return Ok(Json(payload));
    }
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_triage_status,
        "run": null,
        "steps": [],
        "isReportPending": false,
        "finishedWithoutReport": false,
        "evidence": [],
        "notStartedReason": null,
        "isAutomaticTriageOn": false,
    })))
}

/// Verifies the caller may change `case_uuid` inside `project_uuid`
/// (`SecurityCaseAPI.readCaseToChange`):
/// - Held to `PgService::find_one_updatable_by_id` (update permissions, team blocks, label scopes).
/// - A case the caller cannot read is answered 404 (`"This case could not be found."`).
/// - A case the caller can read but not change is answered 403 (`"You do not have permission to change this security case."`).
async fn assert_case_updatable_by_caller(
    service: &ou_db_pg::PgService,
    headers: &RequestHeaders,
    project_uuid: Uuid,
    case_uuid: Uuid,
) -> Result<(), PlatformError> {
    let table = find_table("SecurityCase")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityCase".to_string()))?;
    let props = headers.props()?;
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
    ]);
    let updatable = service
        .find_one_updatable_by_id(table, case_uuid, &select, props)
        .await
        .map_err(crate::dashboards_integrations::map_db_error)?;
    if let Some(row) = updatable {
        let row_project = row
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        if row_project != Some(project_uuid) {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }
        return Ok(());
    }
    let readable = service
        .find_one_by_id(table, case_uuid, Some(&select), props)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            row.get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        == Some(project_uuid);
    if readable {
        return Err(PlatformError::NotAuthorized(
            "You do not have permission to change this security case.".to_string(),
        ));
    }
    Err(PlatformError::NotFound(
        "This case could not be found.".to_string(),
    ))
}

fn map_ai_action_error(err: crate::security_case_ai_response::AiActionError) -> PlatformError {
    match err {
        crate::security_case_ai_response::AiActionError::NotFound(msg) => {
            PlatformError::NotFound(msg)
        }
        crate::security_case_ai_response::AiActionError::BadData(msg) => {
            PlatformError::BadData(msg)
        }
        crate::security_case_ai_response::AiActionError::NotAuthorized(msg) => {
            PlatformError::NotAuthorized(msg)
        }
        crate::security_case_ai_response::AiActionError::Internal(msg) => {
            PlatformError::Internal(msg)
        }
    }
}

/// Starts OneUptime AI triage for a security case (`POST /api/security-case/:caseId/ai-triage/start`).
pub(super) async fn security_case_ai_triage_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Asking OneUptime AI to triage a case takes a role that can work security cases.",
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        return match crate::security_case_triage::start_triage(
            pool,
            state.project_llm.as_deref(),
            project_uuid,
            case_uuid,
            false,
        )
        .await
        {
            crate::security_case_triage::TriageStartResult::Started { run_id } => {
                Ok(Json(json!({ "runId": run_id.to_string() })))
            }
            crate::security_case_triage::TriageStartResult::NotStarted { code } => {
                Err(PlatformError::BadData(code.message().to_string()))
            }
        };
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "OneUptime AI could not start the triage right now. Try again in a few minutes."
            .to_string(),
    ))
}

pub(super) async fn security_case_ai_triage_evidence(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let payload_body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
        let payload = rerun_case_ai_triage_evidence_pg(
            &state,
            pool,
            &headers,
            &project_id,
            project_uuid,
            case_uuid,
            &payload_body,
        )
        .await?;
        return Ok(Json(payload));
    }
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "evidenceCount": case.evidence_files.len(),
        "events": case.attached_events,
    })))
}

pub(super) async fn security_case_ai_response(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading what OneUptime AI did on a case takes a Security role, or Project Owner or Project Admin.",
    )?;
    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let payload =
            read_case_ai_response_pg(&state, pool, &headers, &project_id, project_uuid, case_uuid)
                .await?;
        return Ok(Json(payload));
    }
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_response_status,
        "isOn": false,
        "modes": {
            "Case": "Off",
            "Edge": "Off",
            "Accounts": "Off",
            "Hosts": "Off",
            "Code": "Off",
            "Close": "Off",
        },
        "state": null,
        "handOffReason": null,
        "tookCaseAt": null,
        "nextLookAt": null,
        "closedAt": null,
        "run": null,
        "actions": [],
        "notStartedReason": null,
        "hold": null,
    })))
}

/// Starts OneUptime AI response on a security case (`POST /api/security-case/:caseId/ai-response/start`).
pub(super) async fn security_case_ai_response_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
        return match crate::security_case_ai_response::start_for_person(
            &crate::security_case_ai_response::StartLookRequest {
                pool,
                service: &service,
                env: &env,
                project_llm: state.project_llm.as_deref(),
                project_id: project_uuid,
                case_id: case_uuid,
                ai_name: "OneUptime AI",
                now: Utc::now(),
            },
        )
        .await
        {
            crate::security_case_ai_response::ResponseStartResult::Started { run_id } => {
                Ok(Json(json!({ "runId": run_id.to_string() })))
            }
            crate::security_case_ai_response::ResponseStartResult::NotStarted { code } => {
                Err(PlatformError::BadData(code.message().to_string()))
            }
        };
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "OneUptime AI could not start right now. Try again in a few minutes.".to_string(),
    ))
}

/// Hands a case from AI back to people via `security_case_ai_response::take_over_case`
/// (`aiHandOffReason = 'TakenOver'`, gated on active AI state `'Working'`/`'WaitingForPeople'`,
/// returning 400 when AI is not working the case) (`#14475`, `#16399`).
pub(super) async fn security_case_ai_response_take_over(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let is_taken_over = take_over_case(
            pool,
            &service,
            project_uuid,
            case_uuid,
            actor_user_id,
            "OneUptime AI",
            state.config.now(),
        )
        .await
        .map_err(PlatformError::Internal)?;

        if !is_taken_over {
            return Err(PlatformError::BadData(
                "OneUptime AI is not working this case.".to_string(),
            ));
        }

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "HandedToPeople",
        })));
    }

    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_response_status = "HandedToPeople".to_string();
    state.store.upsert_security_case(case).await?;
    Ok(Json(
        json!({ "caseId": case_id, "status": "HandedToPeople" }),
    ))
}

/// Ends an active AI hold on the case via `security_case_ai_hold::end_hold` (`PageNow`),
/// returning 400 when the case is not currently held (`#14475`, `#16399`).
pub(super) async fn security_case_ai_response_page_now(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Alerting people about a case OneUptime AI is on takes a role that can work security cases.",
    )?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;

        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let is_paged = end_hold(
            pool,
            &service,
            project_uuid,
            case_uuid,
            AiHoldOutcome::PageNow,
            actor_user_id,
            false,
            state.config.now(),
        )
        .await;

        if !is_paged {
            return Err(PlatformError::BadData(
                "OneUptime AI is not holding this case's alerts any more, so there is nobody left to alert."
                    .to_string(),
            ));
        }

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "PageNow",
            "notificationQueued": true,
        })));
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Paging the security team requires a live database and notification queue.".to_string(),
    ))
}

/// Approves or declines a waiting AI action on a security case
/// (`POST /api/security-case/:caseId/ai-response/actions/:actionId/{approve,decline}`).
async fn security_case_ai_response_decide(
    state: Arc<PlatformDomainState>,
    headers: RequestHeaders,
    case_id: String,
    action_id: String,
    is_approve: bool,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    // A caller who can neither update SecurityCase nor create DetectionRuleException cannot decide
    // any AI action on a case.
    if !principal.may("SecurityCase", DatabaseRequestType::Update)
        && !principal.may("DetectionRuleException", DatabaseRequestType::Create)
    {
        return Err(PlatformError::NotAuthorized(
            WORKING_CASE_WITH_AI_REFUSED.to_string(),
        ));
    }

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("A valid project ID is required.".to_string()))?;
        let action_uuid = Uuid::parse_str(action_id.trim())
            .map_err(|_| PlatformError::BadData("A valid action ID is required.".to_string()))?;
        let case_uuid = Uuid::parse_str(case_id.trim())
            .map_err(|_| PlatformError::BadData("A valid case ID is required.".to_string()))?;

        if !reads_security_case(&state, &headers, &project_id, case_uuid).await? {
            return Err(PlatformError::NotFound(
                "This case could not be found.".to_string(),
            ));
        }

        let action = crate::security_case_ai_response::read_asked_action(
            pool,
            project_uuid,
            case_uuid,
            action_uuid,
        )
        .await
        .map_err(map_ai_action_error)?;

        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        if action.kind == "OfferRuleException" {
            assert_table_permission(
                &principal,
                "DetectionRuleException",
                DatabaseRequestType::Create,
                "Accepting or dismissing a rule's exception takes a role that can edit detection rules.",
            )?;
        } else {
            assert_table_permission(
                &principal,
                "SecurityCase",
                DatabaseRequestType::Update,
                WORKING_CASE_WITH_AI_REFUSED,
            )?;
            assert_case_updatable_by_caller(&service, &headers, project_uuid, case_uuid).await?;
        }

        let decided_by = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let now = Utc::now();
        let decision = crate::security_case_ai_response::AiActionDecision {
            pool,
            service: &service,
            project_id: project_uuid,
            case_id: case_uuid,
            action: &action,
            decided_by_user_id: decided_by,
            ai_name: "OneUptime AI",
            now,
        };
        if is_approve {
            let props = headers.props()?;
            crate::security_case_ai_response::approve_action(&decision, props)
                .await
                .map_err(map_ai_action_error)?;
        } else {
            crate::security_case_ai_response::decline_action(&decision)
                .await
                .map_err(map_ai_action_error)?;
        }
        return Ok(Json(json!({})));
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        crate::security_case_ai_response::ACTION_NOT_WAITING_MESSAGE.to_string(),
    ))
}

pub(super) async fn security_case_ai_response_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    security_case_ai_response_decide(state, headers, case_id, action_id, true).await
}

pub(super) async fn security_case_ai_response_decline(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    security_case_ai_response_decide(state, headers, case_id, action_id, false).await
}

pub(super) async fn security_case_evidence_file(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((project_id, evidence_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    // Read as the person asking: evidence they cannot read is not there.
    if !caller_reads_in_project(&headers, &project_id, "SecurityCaseEvidence")? {
        return Err(PlatformError::NotFound(
            EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
        ));
    }

    if let Some(pool) = state.store.pg_pool() {
        let (Ok(project_uuid), Ok(evidence_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(evidence_id.trim()),
        ) else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let evidence_table = find_table("SecurityCaseEvidence").ok_or_else(|| {
            PlatformError::Internal("Unknown table: SecurityCaseEvidence".to_string())
        })?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let props = headers.props()?;
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("securityCaseId".to_string(), Value::Bool(true)),
            ("kind".to_string(), Value::Bool(true)),
            ("fileId".to_string(), Value::Bool(true)),
            ("fileName".to_string(), Value::Bool(true)),
            ("fileType".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
        ]);
        let evidence = match service
            .find_one_by_id(evidence_table, evidence_uuid, Some(&select), props)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None)
            | Err(
                DbError::NotAuthorized(_)
                | DbError::Forbidden(_)
                | DbError::NotFound(_)
                | DbError::TenantNotFound(_),
            ) => {
                return Err(PlatformError::NotFound(
                    EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
                ));
            }
            Err(err) => return Err(map_db_error(err)),
        };

        let row_project = evidence
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        if row_project != Some(project_uuid) {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }

        // Defense-in-depth: verify the parent SecurityCase is readable under caller props.
        if let Some(case_uuid) = evidence
            .get("securityCaseId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            let case_table = find_table("SecurityCase").ok_or_else(|| {
                PlatformError::Internal("Unknown table: SecurityCase".to_string())
            })?;
            let case_sel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]);
            let case_visible = match service
                .find_one_by_id(case_table, case_uuid, Some(&case_sel), props)
                .await
            {
                Ok(Some(row)) => {
                    row.get("projectId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                        == Some(project_uuid)
                }
                Ok(None)
                | Err(
                    DbError::NotAuthorized(_)
                    | DbError::Forbidden(_)
                    | DbError::NotFound(_)
                    | DbError::TenantNotFound(_),
                ) => false,
                Err(err) => return Err(map_db_error(err)),
            };
            if !case_visible {
                return Err(PlatformError::NotFound(
                    EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
                ));
            }
        }

        let kind = evidence
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let file_uuid = evidence
            .get("fileId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let (Some(file_uuid), true) = (file_uuid, kind == "File") else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };

        let size = size_of_files(pool, &[file_uuid])
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
        hold_for_files(size.saturating_mul(COPIES_WHILE_SENT)).map_err(map_db_error)?;
        // FileOwnership.findProjectAttachment: File MUST belong to the evidence's project!
        let file_row = sqlx::query(
            r#"SELECT "name", "fileType", "file"
               FROM "File"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(file_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let Some(file_row) = file_row else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let Some(bytes) = file_row
            .try_get::<Option<Vec<u8>>, _>("file")
            .map_err(|e| PlatformError::Internal(e.to_string()))?
        else {
            return Err(PlatformError::NotFound(
                EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
            ));
        };
        let stored_name = file_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                evidence
                    .get("fileName")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                evidence
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "download".to_string());
        let stored_type = file_row
            .try_get::<Option<String>, _>("fileType")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                evidence
                    .get("fileType")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let stored = StoredFile {
            id: file_uuid.to_string(),
            project_id: Some(project_uuid.to_string()),
            name: stored_name,
            file_type: stored_type,
            bytes,
        };
        return Ok(attachment_response(&stored, &headers));
    }

    // In-memory store fallback (unit tests):
    for case in state.store.list_security_cases(&project_id).await? {
        if let Some((file_name, bytes)) = case.evidence_files.get(&evidence_id) {
            let stored = StoredFile {
                id: evidence_id,
                project_id: Some(project_id),
                name: file_name.clone(),
                file_type: "application/octet-stream".to_string(),
                bytes: bytes.clone(),
            };
            return Ok(attachment_response(&stored, &headers));
        }
    }
    Err(PlatformError::NotFound(
        EVIDENCE_FILE_NOT_FOUND_MESSAGE.to_string(),
    ))
}

/// Attaches copies of real ClickHouse `SecurityEventItemV1` rows to a `SecurityCase`
/// WITHOUT ever deleting or modifying existing event or file evidence (`#14475` Finding 3).
/// Returns Node's exact `{ added, alreadyOnCase, notFound }` response.
/// What keeping events on a case answers for a case that is not there and for one the person
/// asking cannot read: the same (`SECURITY_CASE_EVENTS_CASE_NOT_FOUND`).
pub const SECURITY_CASE_EVENTS_CASE_NOT_FOUND: &str =
    "This case was not found. It may have been deleted, or be one you cannot see.";

/// Whether the person asking reads the case `case_id` of the project, as any read of a case
/// asks (`SecurityCaseService.findOneBy` with their props): a case the person cannot read is
/// answered as one that is not there.
pub(crate) async fn reads_security_case(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    case_id: Uuid,
) -> Result<bool, PlatformError> {
    match (state.store.pg_pool(), find_table("SecurityCase")) {
        (Some(pool), Some(table)) => {
            // The read is the project's: its props name the project as their tenant.
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            Ok(dashboard_pg_service(pool, state)
                .find_one_by_id(table, case_id, Some(&select), headers.props()?)
                .await
                .map_err(PlatformError::thrown)?
                .is_some())
        }
        _ => Ok(headers
            .principal()
            .is_some_and(|caller| caller.may("SecurityCase", DatabaseRequestType::Read))
            && state
                .store
                .get_security_case(project_id, &case_id.to_string())
                .await?
                .is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::case_overview::normalize_overview_detection_source;

    #[test]
    fn overview_detection_source_falls_back_to_canonical_detection_rule() {
        assert_eq!(normalize_overview_detection_source(None), "Detection Rule");
        assert_eq!(
            normalize_overview_detection_source(Some("   ".to_string())),
            "Detection Rule"
        );
        assert_eq!(
            normalize_overview_detection_source(Some("Connected Product".to_string())),
            "Connected Product"
        );
    }
}

#[cfg(test)]
#[path = "case_routes_tests.rs"]
mod case_routes_tests;
