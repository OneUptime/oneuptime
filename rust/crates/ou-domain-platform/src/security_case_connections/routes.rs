//! Axum handlers for the four Security Connections & Resource Security routes:
//! - `POST /api/security-case/connections`
//! - `POST /api/security-case/connections/telemetry`
//! - `POST /api/security-case/resource-security`
//! - `POST /api/security-case/resource-security-scope`

use super::connections::{connections_for_case, connections_for_entities};
use super::match_rules::{
    read_log_resources_from_json, read_security_log_owners_from_json,
    SECURITY_CONNECTION_MAX_ENTITIES,
};
use super::records::get_log_resource_kind;
use super::resource_security::{read_resource_security, read_resource_security_scope};
use super::telemetry::{telemetry_mentions_for_case, telemetry_mentions_for_entities};
use super::SecurityConnectionKind;
use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_signals::entities::read_security_entities;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

static READ_SECURITY_EVENTS_CHECKS: [Check; 3] = [
    Check::SignedIn,
    Check::Member,
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Reading security events takes a Security role, or Project Owner or Project Admin.",
    ),
];

const NO_DATABASE: &str = "The project's database is not reachable.";

fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn thrown(code: ExceptionCode, message: &str) -> Response {
    PlatformError::Thrown {
        code,
        message: message.to_string(),
    }
    .into_response()
}

fn service_of(state: &PlatformDomainState, pool: &PgPool) -> Arc<PgService> {
    state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

fn read_optional_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let raw = value.and_then(Value::as_str)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_valid_uuid(value: Option<&Value>) -> Option<Uuid> {
    let raw = value.and_then(Value::as_str)?;
    (raw.len() == 36)
        .then(|| Uuid::parse_str(raw).ok())
        .flatten()
}

/// `POST /api/security-case/connections`.
pub(crate) async fn post_connections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &READ_SECURITY_EVENTS_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return thrown(ExceptionCode::BadDataException, "Project ID is required");
    };
    let Some(pool) = state.store.pg_pool() else {
        return thrown(ExceptionCode::ServerException, NO_DATABASE);
    };
    let service = service_of(&state, pool);
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    if let Some(raw_case_id) = parsed.get("caseId").filter(|v| !v.is_null()) {
        let Some(case_id) = parse_valid_uuid(Some(raw_case_id)) else {
            return thrown(
                ExceptionCode::BadDataException,
                "A valid case ID is required.",
            );
        };
        return match connections_for_case(
            pool, &service, clickhouse, project_id, case_id, &props, now,
        )
        .await
        {
            Ok(Some(connections)) => Json(connections).into_response(),
            Ok(None) => thrown(
                ExceptionCode::NotFoundException,
                "This case could not be found.",
            ),
            Err(error) => map_db_error(error).into_response(),
        };
    }

    let mut entities = read_security_entities(parsed.get("entities"));
    entities.truncate(SECURITY_CONNECTION_MAX_ENTITIES);
    let time = read_optional_date(parsed.get("time"));
    let log_resources =
        read_log_resources_from_json(parsed.get("logResources"), get_log_resource_kind);
    let log_owners = read_security_log_owners_from_json(parsed.get("logOwners"));
    let should_read_log_resources = parsed.get("readLogResources") == Some(&Value::Bool(true));

    let connections = connections_for_entities(
        pool,
        &service,
        clickhouse,
        project_id,
        &entities,
        time,
        log_resources,
        log_owners,
        should_read_log_resources,
        &props,
        now,
    )
    .await;
    Json(connections).into_response()
}

/// `POST /api/security-case/connections/telemetry`.
pub(crate) async fn post_connections_telemetry(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &READ_SECURITY_EVENTS_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return thrown(ExceptionCode::BadDataException, "Project ID is required");
    };
    let Some(pool) = state.store.pg_pool() else {
        return thrown(ExceptionCode::ServerException, NO_DATABASE);
    };
    let service = service_of(&state, pool);
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    if let Some(raw_case_id) = parsed.get("caseId").filter(|v| !v.is_null()) {
        let Some(case_id) = parse_valid_uuid(Some(raw_case_id)) else {
            return thrown(
                ExceptionCode::BadDataException,
                "A valid case ID is required.",
            );
        };
        return match telemetry_mentions_for_case(
            pool, &service, clickhouse, project_id, case_id, &props, now,
        )
        .await
        {
            Ok(Some(mentions)) => Json(mentions).into_response(),
            Ok(None) => thrown(
                ExceptionCode::NotFoundException,
                "This case could not be found.",
            ),
            Err(error) => map_db_error(error).into_response(),
        };
    }

    let mut entities = read_security_entities(parsed.get("entities"));
    entities.truncate(SECURITY_CONNECTION_MAX_ENTITIES);
    let time = read_optional_date(parsed.get("time"));

    let mentions = telemetry_mentions_for_entities(
        pool, &service, clickhouse, project_id, &entities, time, &props, now,
    )
    .await;
    Json(mentions).into_response()
}

/// `POST /api/security-case/resource-security`.
pub(crate) async fn post_resource_security(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &READ_SECURITY_EVENTS_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return thrown(ExceptionCode::BadDataException, "Project ID is required");
    };
    let Some(pool) = state.store.pg_pool() else {
        return thrown(ExceptionCode::ServerException, NO_DATABASE);
    };
    let Some(kind) = parsed
        .get("kind")
        .and_then(Value::as_str)
        .and_then(SecurityConnectionKind::parse)
    else {
        return thrown(
            ExceptionCode::BadDataException,
            "Name the kind of record to read.",
        );
    };
    let Some(id) = parse_valid_uuid(parsed.get("id")) else {
        return thrown(
            ExceptionCode::BadDataException,
            "A valid record ID is required.",
        );
    };
    let service = service_of(&state, pool);
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    match read_resource_security(
        pool, &service, clickhouse, project_id, kind, id, &props, now,
    )
    .await
    {
        Ok(Some(security)) => Json(security).into_response(),
        Ok(None) => thrown(
            ExceptionCode::NotFoundException,
            "This record could not be found.",
        ),
        Err(error) => map_db_error(error).into_response(),
    }
}

/// `POST /api/security-case/resource-security-scope`.
pub(crate) async fn post_resource_security_scope(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &READ_SECURITY_EVENTS_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return thrown(ExceptionCode::BadDataException, "Project ID is required");
    };
    let Some(pool) = state.store.pg_pool() else {
        return thrown(ExceptionCode::ServerException, NO_DATABASE);
    };
    let Some(kind) = parsed
        .get("kind")
        .and_then(Value::as_str)
        .and_then(SecurityConnectionKind::parse)
    else {
        return thrown(
            ExceptionCode::BadDataException,
            "Name the kind of record to read.",
        );
    };
    let Some(id) = parse_valid_uuid(parsed.get("id")) else {
        return thrown(
            ExceptionCode::BadDataException,
            "A valid record ID is required.",
        );
    };
    let service = service_of(&state, pool);

    match read_resource_security_scope(pool, &service, project_id, kind, id, &props).await {
        Ok(Some(scope)) => Json(scope).into_response(),
        Ok(None) => thrown(
            ExceptionCode::NotFoundException,
            "This record could not be found.",
        ),
        Err(error) => map_db_error(error).into_response(),
    }
}
