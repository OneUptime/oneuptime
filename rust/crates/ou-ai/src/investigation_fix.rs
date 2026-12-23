//! The fixes OneUptime AI offers from a record's AI card and from a trace (Node's
//! `AIInvestigationAPI`): `POST /ai-investigation/code-fix-suggestion`, what the Remediation step
//! says about the fix pull request of an incident's or alert's investigation, and
//! `POST /ai-investigation/create-fix-task`, the person's click that queues it
//! ([`crate::code_fix::fix_from_incident`]); `performance-fix-suggestion` and
//! `create-performance-fix-task`, the same for a trace's performance fix
//! ([`crate::code_fix::fix_performance`]); `telemetry-improvement-suggestion` and
//! `create-telemetry-improvement-task`, for a service's logging or tracing
//! ([`crate::code_fix::telemetry_improvement`]); `profile-fix-suggestion` and
//! `create-profile-fix-task`, for a slow function of a service's profile
//! ([`crate::code_fix::profile_fix`]).
//!
//! Both act inside the one project the request is for, with the person's permissions pinned to
//! it. The click also takes what approving one of the record's fixes takes when the record is
//! private - a team that owns it - and is refused while the server has the record's product,
//! or Code, switched off.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::metadata::find_table;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::code_fix::fix_from_incident::{
    create_fix_task, suggestion_for_subject, FixAsked, FixSubject,
};
use crate::code_fix::fix_performance::{
    create_from_trace, suggestion_for_trace, PerformanceFixAsked,
};
use crate::code_fix::profile_evidence::ProfileWindow;
use crate::code_fix::profile_fix::{self, ProfileFixAsked, ProfileFixRequest};
use crate::code_fix::suggested_fixes::SuggestedFixes;
use crate::code_fix::telemetry_improvement::{
    create_improvement, suggestion_for_service, ImprovementAsked,
};
use crate::code_task::present::utf16_len;
use crate::investigation_card::{
    assert_subject_readable, bad_data, displayed_run_id, refuse_while_product_off, viewer,
    CardError, SubjectKind, TenantCheck, Viewer,
};
use crate::investigation_report::is_uuid;
use crate::pipelines::{AiState, INVESTIGATION_FIXES_NOT_WIRED_MESSAGE};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::unified_approval::{
    private_record_refusal, reaches_private_record, ApprovalContext, ApprovalError,
};
use crate::AiError;

/// What opening a fix pull request is called when a private record refuses it
/// (`OPEN_CODE_FIX_PULL_REQUEST_ACTION`).
pub const OPEN_CODE_FIX_PULL_REQUEST_ACTION: &str = "open a fix pull request";

fn refuse_read_only_credential(viewer: &Viewer) -> Result<(), CardError> {
    if viewer.props.is_read_only_credential {
        return Err(CardError::Ai(AiError::Forbidden(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        )));
    }
    Ok(())
}

/// What the card's fix pull request is read and queued with, on a server that has it.
fn suggested_fixes(state: &AiState) -> Result<&SuggestedFixes, CardError> {
    state
        .suggested_fixes()
        .ok_or_else(|| bad_data(INVESTIGATION_FIXES_NOT_WIRED_MESSAGE))
}

/// The kind a body's `subjectType` names: exactly `"incident"` or `"alert"`.
fn subject_kind(body: &Map<String, Value>) -> Result<SubjectKind, CardError> {
    match body.get("subjectType").and_then(Value::as_str) {
        Some("incident") => Ok(SubjectKind::Incident),
        Some("alert") => Ok(SubjectKind::Alert),
        _ => Err(bad_data(r#"subjectType must be "incident" or "alert"."#)),
    }
}

/// The repository the person picked, when the body names one (`readPickedRepositoryId`): read
/// before anything else, so a pick that is no id is refused before the record is.
fn picked_repository_id(body: &Map<String, Value>) -> Result<Option<Uuid>, CardError> {
    match body.get("repositoryId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if is_uuid(id) => Ok(Uuid::parse_str(id).ok()),
        Some(_) => Err(bad_data("repositoryId must be a repository's ID.")),
    }
}

/// The record's project, read with the person's permissions: refused as missing when they may
/// not read it.
async fn readable_record_project(
    service: &PgService,
    kind: SubjectKind,
    id: Uuid,
    viewer: &Viewer,
) -> Result<Uuid, CardError> {
    let not_found = || {
        bad_data(match kind {
            SubjectKind::Incident => "Incident not found (or you do not have access to it).",
            SubjectKind::Alert => "Alert not found (or you do not have access to it).",
        })
    };
    let table = find_table(kind.table()).ok_or_else(not_found)?;
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let select = Map::from_iter([
        ("_id".to_string(), json!(true)),
        ("projectId".to_string(), json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &viewer.props,
            false,
        )
        .await?;
    found
        .rows
        .first()
        .and_then(|row| row.get("projectId"))
        .and_then(|project| match project {
            Value::String(id) => Some(id.as_str()),
            Value::Object(object) => object.get("value").and_then(Value::as_str),
            _ => None,
        })
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(not_found)
}

/// `POST /ai-investigation/create-fix-task`: the person's click on "Open fix pull request".
/// Body: `{ subjectType, subjectId, aiRunId (or investigationRunId), repositoryId? }`. Answers
/// `{ aiRunId }`, the queued run a Runner takes.
pub async fn investigation_create_fix_task(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    refuse_while_product_off(&state, &body, false).await?;
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    refuse_read_only_credential(&viewer)?;
    let kind = subject_kind(&body)?;
    let subject_id = body
        .get("subjectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("subjectId is required."))?;
    let investigation_run_id = displayed_run_id(&body)?;
    let picked_repository_id = picked_repository_id(&body)?;
    let fixes = suggested_fixes(&state)?;
    let subject_id = Uuid::parse_str(subject_id)
        .ok()
        .filter(|_| is_uuid(subject_id));
    let not_found = bad_data(match kind {
        SubjectKind::Incident => "Incident not found (or you do not have access to it).",
        SubjectKind::Alert => "Alert not found (or you do not have access to it).",
    });
    let Some(subject_id) = subject_id else {
        return Err(not_found);
    };
    let project_id = readable_record_project(fixes.db(), kind, subject_id, &viewer).await?;

    // On a private record, opening its fix pull request takes what approving one of its fixes
    // takes, through a team that owns it.
    let context = ApprovalContext::new(
        &viewer.tenant.to_string(),
        &viewer.user_id.to_string(),
        &viewer.props,
        Utc::now(),
    );
    let reached = reaches_private_record(
        fixes.db(),
        &context,
        kind.table(),
        subject_id,
        &[DatabaseRequestType::Create],
    )
    .await
    .map_err(|error| match error {
        ApprovalError::Ai(error) => CardError::Ai(error),
        ApprovalError::NotAuthorized(message) => CardError::NotAuthorized(message),
    })?;
    if !reached {
        return Err(CardError::NotAuthorized(private_record_refusal(
            OPEN_CODE_FIX_PULL_REQUEST_ACTION,
            kind.table(),
        )));
    }
    // The repositories it may be opened in are the person's own in the record's project.
    if project_id != viewer.tenant {
        return Err(CardError::Ai(AiError::Forbidden(
            "You are not authorized to access this project's data.".to_string(),
        )));
    }
    let run_id = create_fix_task(
        fixes,
        FixAsked {
            project_id,
            investigation_run_id,
            subject: FixSubject {
                kind,
                id: subject_id,
            },
            user_id: viewer.user_id,
            person: &viewer.props,
            picked_repository_id,
        },
    )
    .await?;
    Ok(Json(json!({ "aiRunId": run_id.to_string() })))
}

/// `POST /ai-investigation/code-fix-suggestion`: what the Remediation step of the record's AI
/// card says about the fix in the code its investigation recommends, for whoever may read the
/// record. Body: `{ subjectType, subjectId }`.
pub async fn investigation_code_fix_suggestion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let kind = subject_kind(&body)?;
    let subject_id = body
        .get("subjectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| bad_data("subjectId must be a valid ID."))?;
    let fixes = suggested_fixes(&state)?;
    assert_subject_readable(fixes.db(), kind, subject_id, &viewer).await?;
    let suggestion = suggestion_for_subject(
        fixes,
        viewer.tenant,
        FixSubject {
            kind,
            id: subject_id,
        },
        &viewer.props,
    )
    .await?;
    Ok(Json(suggestion.to_json()))
}

/// The trace a body names (`traceId`).
fn trace_id(body: &Map<String, Value>) -> Result<&str, CardError> {
    body.get("traceId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("traceId is required."))
}

/// `POST /ai-investigation/performance-fix-suggestion`: what the trace page offers for one
/// trace - "Fix performance with AI" with the finding it would fix, the one step in the way,
/// the fix on its way or done, or nothing - read in the request's own project, its spans as
/// the person may read them. Body: `{ traceId }`.
pub async fn investigation_performance_fix_suggestion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let trace_id = trace_id(&body)?;
    let fixes = suggested_fixes(&state)?;
    let suggestion = suggestion_for_trace(fixes, viewer.tenant, trace_id, &viewer.props).await?;
    Ok(Json(suggestion.to_json()))
}

/// `POST /ai-investigation/create-performance-fix-task`: the person's click on "Fix
/// performance with AI". Body: `{ traceId, repositoryId? }`. Answers `{ aiRunId }`.
pub async fn investigation_create_performance_fix_task(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    refuse_read_only_credential(&viewer)?;
    let trace_id = trace_id(&body)?;
    let picked_repository_id = picked_repository_id(&body)?;
    let fixes = suggested_fixes(&state)?;
    let run_id = create_from_trace(
        fixes,
        PerformanceFixAsked {
            project_id: viewer.tenant,
            trace_id,
            user_id: viewer.user_id,
            person: &viewer.props,
            picked_repository_id,
        },
    )
    .await?;
    Ok(Json(json!({ "aiRunId": run_id.to_string() })))
}

/// What both telemetry-improvement routes read (`readTelemetryImprovementRequest`): the service,
/// the recipe, and that the person may read the service.
async fn improvement_asked(
    fixes: &SuggestedFixes,
    body: &Map<String, Value>,
    viewer: &Viewer,
) -> Result<(Uuid, CodeFixTaskType), CardError> {
    let service_id = body
        .get("telemetryServiceId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("telemetryServiceId is required."))?;
    let task_type = match body.get("taskType").and_then(Value::as_str) {
        Some("ImproveLogging") => CodeFixTaskType::ImproveLogging,
        Some("ImproveTracing") => CodeFixTaskType::ImproveTracing,
        _ => {
            return Err(bad_data(
                "taskType must be ImproveLogging or ImproveTracing.",
            ))
        }
    };
    let not_found = || bad_data("Telemetry service not found (or you do not have access to it).");
    let service_id = Uuid::parse_str(service_id)
        .ok()
        .filter(|_| is_uuid(service_id))
        .ok_or_else(not_found)?;
    let table = find_table("Service").ok_or_else(not_found)?;
    let query = Map::from_iter([("_id".to_string(), json!(service_id.to_string()))]);
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    let found = fixes
        .db()
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &viewer.props,
            false,
        )
        .await?;
    if found.rows.is_empty() {
        return Err(not_found());
    }
    Ok((service_id, task_type))
}

/// `POST /ai-investigation/telemetry-improvement-suggestion`: what a service's Logs or Traces
/// page offers for "Improve logging / tracing with AI". Body: `{ telemetryServiceId, taskType }`.
pub async fn investigation_telemetry_improvement_suggestion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let fixes = suggested_fixes(&state)?;
    let (service_id, task_type) = improvement_asked(fixes, &body, &viewer).await?;
    let suggestion =
        suggestion_for_service(fixes, viewer.tenant, service_id, task_type, &viewer.props).await?;
    Ok(Json(suggestion.to_json()))
}

/// `POST /ai-investigation/create-telemetry-improvement-task`: the person's click on "Improve
/// logging / tracing with AI". Body: `{ telemetryServiceId, taskType, repositoryId? }`. Answers
/// `{ aiRunId }`.
pub async fn investigation_create_telemetry_improvement_task(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    refuse_read_only_credential(&viewer)?;
    let picked_repository_id = picked_repository_id(&body)?;
    let fixes = suggested_fixes(&state)?;
    let (service_id, task_type) = improvement_asked(fixes, &body, &viewer).await?;
    let run_id = create_improvement(
        fixes,
        ImprovementAsked {
            project_id: viewer.tenant,
            service_id,
            task_type,
            user_id: viewer.user_id,
            person: &viewer.props,
            picked_repository_id,
        },
    )
    .await?;
    Ok(Json(json!({ "aiRunId": run_id.to_string() })))
}

/// The longest window a profile fix reads, in days (`PROFILE_FIX_MAX_WINDOW_DAYS`, the
/// Profiler's longest).
const PROFILE_FIX_MAX_WINDOW_DAYS: i64 = 7;

/// The longest function or file name a profile fix takes, and kind of profile.
const PROFILE_FIX_MAX_NAME_LENGTH: usize = 1000;
const PROFILE_FIX_MAX_PROFILE_TYPE_LENGTH: usize = 64;

/// `readProfileWindow`: two ISO timestamps, in order, at most a week apart; `what` names the
/// window in the refusal.
fn read_profile_window(
    raw_start: Option<&Value>,
    raw_end: Option<&Value>,
    what: &str,
) -> Result<ProfileWindow, CardError> {
    let time = |raw: Option<&Value>| -> Option<DateTime<Utc>> {
        raw.and_then(Value::as_str)
            .and_then(ou_telemetry::inventory::js::parse_js_date)
    };
    let (Some(start), Some(end)) = (time(raw_start), time(raw_end)) else {
        return Err(bad_data(format!(
            "{what} needs a start and an end, as ISO timestamps."
        )));
    };
    if start >= end {
        return Err(bad_data(format!("{what} must start before it ends.")));
    }
    if end - start > chrono::Duration::days(PROFILE_FIX_MAX_WINDOW_DAYS) {
        return Err(bad_data(format!(
            "{what} can be at most {PROFILE_FIX_MAX_WINDOW_DAYS} days long."
        )));
    }
    Ok(ProfileWindow { start, end })
}

/// What both profile-fix routes read (`readProfileFixRequest`): the service, the function and
/// its file, the kind of profile and the window - and the window it was compared with. The
/// profile is read under the person's own read scope.
fn read_profile_fix_request<'a>(
    body: &'a Map<String, Value>,
    viewer: &'a Viewer,
) -> Result<ProfileFixRequest<'a>, CardError> {
    let service_id = body
        .get("serviceId")
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| bad_data("A valid serviceId is required."))?;
    let function_name = body
        .get("functionName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty() && utf16_len(name) <= PROFILE_FIX_MAX_NAME_LENGTH)
        .ok_or_else(|| bad_data("functionName is required."))?;
    let file_name = match body.get("fileName") {
        None | Some(Value::Null) => "",
        Some(Value::String(file)) if utf16_len(file) <= PROFILE_FIX_MAX_NAME_LENGTH => file,
        Some(_) => return Err(bad_data("fileName must be text.")),
    };
    let profile_type = match body.get("profileType") {
        None | Some(Value::Null) => None,
        Some(Value::String(kind)) if utf16_len(kind) <= PROFILE_FIX_MAX_PROFILE_TYPE_LENGTH => {
            Some(kind.trim()).filter(|kind| !kind.is_empty())
        }
        Some(_) => return Err(bad_data("profileType must be a kind of profile.")),
    };
    let window = read_profile_window(
        body.get("startTime"),
        body.get("endTime"),
        "The profile's time range",
    )?;
    let before_window =
        if body.contains_key("beforeStartTime") || body.contains_key("beforeEndTime") {
            Some(read_profile_window(
                body.get("beforeStartTime"),
                body.get("beforeEndTime"),
                "The time range it is compared with",
            )?)
        } else {
            None
        };
    Ok(ProfileFixRequest {
        project_id: viewer.tenant,
        person: &viewer.props,
        service_id,
        function_name,
        file_name,
        profile_type,
        window,
        before_window,
    })
}

/// `POST /ai-investigation/profile-fix-suggestion`: what the Profiler's function panel offers
/// for "Fix with AI" - the fix (with the repository the function's file is in, or those to pick
/// from), a set-up step in Code's own words, the task already on its way, or nothing - decided by
/// the gates the create route enforces. Body: `{ serviceId, functionName, fileName?,
/// profileType?, startTime, endTime, beforeStartTime?, beforeEndTime? }`.
pub async fn investigation_profile_fix_suggestion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    let request = read_profile_fix_request(&body, &viewer)?;
    let fixes = suggested_fixes(&state)?;
    let suggestion = profile_fix::suggestion(fixes, &request).await?;
    Ok(Json(suggestion.to_json()))
}

/// `POST /ai-investigation/create-profile-fix-task`: "Fix with AI" from the Profiler - a Code
/// task in the repository that holds the function, asking OneUptime AI to make it lighter, with
/// the profile as its context. Body: the suggestion's, plus the person's own words (`message`),
/// the repository they picked (`repositoryId`) and the slow-code finding they asked from
/// (`insightId`). Answers `{ taskId }`, the task in Code.
pub async fn investigation_create_profile_fix_task(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Code).await?;
    }
    let viewer = viewer(&state, &headers, &body, TenantCheck::Scoped).await?;
    refuse_read_only_credential(&viewer)?;
    let request = read_profile_fix_request(&body, &viewer)?;
    let picked_repository_id = picked_repository_id(&body)?;
    let insight_id = match body.get("insightId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if is_uuid(id) => Uuid::parse_str(id).ok(),
        Some(_) => return Err(bad_data("insightId must be an insight's ID.")),
    };
    let fixes = suggested_fixes(&state)?;
    let task_id = profile_fix::create_fix_task(
        fixes,
        ProfileFixAsked {
            request,
            user_id: viewer.user_id,
            message: body.get("message").and_then(Value::as_str),
            picked_repository_id,
            insight_id,
        },
    )
    .await?;
    Ok(Json(json!({ "taskId": task_id.to_string() })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState};
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};
    use tower::ServiceExt;

    use crate::llm::{LLMProviderConfig, LlmType};
    use crate::pipelines::build_app_pipelines_router;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_pick_that_is_no_repository_id_is_refused_first() {
        let id = "aaaaaaaa-0000-4000-8000-000000000001";
        assert!(matches!(
            picked_repository_id(&body(json!({ "repositoryId": id }))),
            Ok(Some(_))
        ));
        assert!(matches!(picked_repository_id(&body(json!({}))), Ok(None)));
        assert!(matches!(
            picked_repository_id(&body(json!({ "repositoryId": null }))),
            Ok(None)
        ));
        for refused in [json!("acme/web"), json!(7)] {
            assert!(picked_repository_id(&body(json!({ "repositoryId": refused }))).is_err());
        }
        assert!(subject_kind(&body(json!({ "subjectType": "Incident" }))).is_err());
    }

    fn refusal(result: Result<ProfileWindow, CardError>) -> String {
        match result {
            Err(CardError::Ai(AiError::BadData(message))) => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_profile_window_is_two_times_in_order_at_most_a_week_apart() {
        let window = |start: Value, end: Value| {
            read_profile_window(Some(&start), Some(&end), "The profile's time range")
        };
        assert!(window(
            json!("2026-12-10T09:00:00.000Z"),
            json!("2026-12-10T10:00:00.000Z")
        )
        .is_ok());
        assert_eq!(
            refusal(window(json!("2026-12-10T09:00:00Z"), json!(null))),
            "The profile's time range needs a start and an end, as ISO timestamps."
        );
        assert_eq!(
            refusal(window(
                json!("2026-12-10T10:00:00Z"),
                json!("2026-12-10T09:00:00Z")
            )),
            "The profile's time range must start before it ends."
        );
        assert_eq!(
            refusal(window(
                json!("2026-12-01T00:00:00Z"),
                json!("2026-12-09T00:00:00Z")
            )),
            "The profile's time range can be at most 7 days long."
        );
    }

    #[tokio::test]
    async fn create_fix_routes_reject_master_admin_with_read_only_credential(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let auth = Arc::new(InMemoryAuthResolver::new("a5-t8-02-secret"));
        let token = "mcp-ro-token";
        auth.set_mcp_oauth_enabled(true);
        auth.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.add_mcp_token(
            token,
            McpDelegationClaims {
                grant_id: Uuid::new_v4().to_string(),
                client_id: "client-1".to_string(),
                client_name: "RO MCP Client".to_string(),
                user_id: user_id.to_string(),
                project_id: project_id.to_string(),
                can_write: false,
            },
        );
        auth.set_user_tenant_permissions(
            user_id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );

        let state = Arc::new(
            AiState::new(LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: None,
                base_url: None,
                model_name: None,
                is_global_provider: true,
                request_timeout_in_seconds: None,
                azure_api_version: None,
            })
            .with_auth_resolver(auth),
        );
        let app = build_app_pipelines_router(state);

        for (route, payload) in [
            (
                "/api/ai-investigation/create-fix-task",
                json!({
                    "subjectType": "incident",
                    "subjectId": Uuid::new_v4(),
                    "aiRunId": Uuid::new_v4()
                }),
            ),
            (
                "/api/ai-investigation/create-performance-fix-task",
                json!({ "traceId": "trace-123" }),
            ),
            (
                "/api/ai-investigation/create-telemetry-improvement-task",
                json!({
                    "telemetryServiceId": Uuid::new_v4(),
                    "taskType": "ImproveLogging"
                }),
            ),
            (
                "/api/ai-investigation/create-profile-fix-task",
                json!({
                    "serviceId": Uuid::new_v4(),
                    "functionName": "slowFn",
                    "startTime": "2026-12-10T09:00:00.000Z",
                    "endTime": "2026-12-10T10:00:00.000Z"
                }),
            ),
        ] {
            let req = Request::builder()
                .method("POST")
                .uri(route)
                .header("content-type", "application/json")
                .header("x-oneuptime-mcp-delegation", token)
                .header("tenantid", project_id.to_string())
                .body(Body::from(payload.to_string()))?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "route={route}");
            let bytes = resp.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(
                parsed["message"],
                json!(READ_ONLY_CREDENTIAL_MESSAGE),
                "route={route}"
            );
        }
        Ok(())
    }
}
