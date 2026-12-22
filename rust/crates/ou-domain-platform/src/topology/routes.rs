//! HTTP POST handlers for Topology endpoints.

use super::*;
use crate::caller_guard::CallerGuard;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};
use std::sync::Arc;

// ============================================================================
// Axum Handlers (`POST /api/telemetry/topology/*`)
// ============================================================================

pub(super) fn thrown_bad_data(message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
    .into_response()
}

pub(super) fn authorize_and_parse_body(
    auth: &CallerGuard,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<(String, Value), Response> {
    if let Some(refused) = auth.refuse_caller(headers, &Value::Null) {
        return Err(refused);
    }
    let props = headers.props().map_err(|refused| refused.into_response())?;
    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(thrown_bad_data(
            "Project ID is required. Please pass the project ID in the 'tenantid' header.",
        ));
    };
    let parsed_body = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_slice::<Value>(body)
            .map_err(|_| thrown_bad_data("body must be a JSON object"))?
    };
    Ok((project_id, parsed_body))
}

pub(super) fn json_ok_or_error(result: Result<Value, PlatformError>) -> Response {
    match result {
        Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
        Err(err) => err.into_response(),
    }
}

/// `POST /telemetry/topology/service-map`.
pub async fn post_service_map(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_map_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_service_map(&project_id, req.range_start, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure`.
pub async fn post_infrastructure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_map_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_infrastructure(&project_id, req.range_start, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure/collection`.
pub async fn post_infrastructure_collection(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_ITEMS_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_collection_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_collection_page(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/infrastructure/collection-search`.
pub async fn post_infrastructure_collection_search(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_ITEMS_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_collection_search_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_collection_search(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity`.
pub async fn post_entity(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(state.store.topology_entity(&project_id, &req, now).await)
}

/// `POST /telemetry/topology/entity/connections`.
pub async fn post_entity_connections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_connections_request(&parsed_body, now) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_connections(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity/all-time`.
pub async fn post_entity_all_time(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_all_time_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_all_time(&project_id, &req, now)
            .await,
    )
}

/// `POST /telemetry/topology/entity/all-time/connections`.
pub async fn post_entity_all_time_connections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, &headers, &body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let now = state.config.now();
    let req = match parse_entity_all_time_connections_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    json_ok_or_error(
        state
            .store
            .topology_entity_all_time_connections(&project_id, &req, now)
            .await,
    )
}
