//! HTTP POST handlers for Topology endpoints.

use super::reads::{Answer, ProjectMap, TopologyView};
use super::*;
use crate::caller_guard::CallerGuard;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::state::{PlatformDomainState, StoreResult};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::middleware::from_fn;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use futures::future::FutureExt as _;
use ou_runtime::requests::{answer_error, end_with_client};
use ou_wire::{ErrorField, ExceptionCode};
use serde_json::{Map, Value};
use std::future::Future;
use std::sync::Arc;

// ============================================================================
// Axum Handlers (`POST /api/telemetry/topology/*`)
// ============================================================================

/// The routes. Each ends with its client: who went on to the next map, or closed the page, gives
/// the place it waited for up.
pub(crate) fn topology_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/telemetry/topology/service-map", post(post_service_map))
        .route(
            "/telemetry/topology/infrastructure",
            post(post_infrastructure),
        )
        .route(
            "/telemetry/topology/infrastructure/collection",
            post(post_infrastructure_collection),
        )
        .route(
            "/telemetry/topology/infrastructure/collection-search",
            post(post_infrastructure_collection_search),
        )
        .route("/telemetry/topology/entity", post(post_entity))
        .route(
            "/telemetry/topology/entity/connections",
            post(post_entity_connections),
        )
        .route(
            "/telemetry/topology/entity/all-time",
            post(post_entity_all_time),
        )
        .route(
            "/telemetry/topology/entity/all-time/connections",
            post(post_entity_all_time_connections),
        )
        .route_layer(from_fn(end_with_client))
}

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

fn sent(answer: Answer) -> Response {
    match answer {
        Ok(json) => ([(CONTENT_TYPE, "application/json")], json).into_response(),
        // In `error`, as every refusal of these routes.
        Err(PlatformError::TooManyRequests {
            message,
            retry_after_secs,
        }) => answer_error(
            ExceptionCode::TooManyRequestsException,
            &message,
            ErrorField::Error,
            None,
            Some(retry_after_secs),
        ),
        Err(err) => err.into_response(),
    }
}

/// The store with the inventory items that who asks reads, where these are not all of the
/// project's. Records kept in memory carry no labels, and are read by whoever may read any.
fn store_of_some_items(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Result<Option<Arc<dyn PlatformStore>>, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(None);
    };
    let service = match &state.hooked_service {
        Some(service) => Arc::clone(service),
        None => Arc::new(dashboard_pg_service(pool, state)),
    };
    store_for_reader(&*state.store, &service, headers.props()?).map_err(map_db_error)
}

/// Answers with what `read` finds for `project_id` in the store of who asks, once its turn has
/// come.
async fn answer_in_turn<F>(
    state: Arc<PlatformDomainState>,
    headers: &RequestHeaders,
    project_id: String,
    read: impl FnOnce(Arc<PlatformDomainState>, Arc<dyn PlatformStore>, String) -> F,
) -> Response
where
    F: Future<Output = StoreResult<Value>> + Send + 'static,
{
    let store = match store_of_some_items(&state, headers) {
        Ok(theirs) => theirs.unwrap_or_else(|| Arc::clone(&state.store)),
        Err(refused) => return sent(Err(refused)),
    };
    let reads = Arc::clone(&state.topology_reads);
    let read = read(state, store, project_id.clone());
    sent(reads.answer(&project_id, read.boxed()).await)
}

/// Answers with one of the two maps: as this process keeps it, or as it reads it now. The one it
/// keeps is of the whole inventory; who reads some of the items gets one read for them.
async fn answer_map(
    state: Arc<PlatformDomainState>,
    headers: &RequestHeaders,
    body: &Bytes,
    view: TopologyView,
) -> Response {
    let (project_id, parsed_body) =
        match authorize_and_parse_body(&TOPOLOGY_MAP_AUTH, headers, body) {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let TopologyMapRequest { range_start, fresh } =
        match parse_map_request(&parsed_body, state.config.now()) {
            Ok(req) => req,
            Err(msg) => return thrown_bad_data(msg),
        };
    let theirs = match store_of_some_items(&state, headers) {
        Ok(theirs) => theirs,
        Err(refused) => return sent(Err(refused)),
    };
    let map = ProjectMap {
        view,
        project_id: project_id.clone(),
        range_start,
    };
    let reads = Arc::clone(&state.topology_reads);
    let is_whole = theirs.is_none();
    let store = theirs.unwrap_or_else(|| Arc::clone(&state.store));
    let read = async move {
        let now = state.config.now();
        match view {
            TopologyView::ServiceMap => {
                store
                    .topology_service_map(&project_id, range_start, now)
                    .await
            }
            TopologyView::Infrastructure => {
                store
                    .topology_infrastructure(&project_id, range_start, now)
                    .await
            }
        }
    };
    if is_whole {
        sent(reads.map(map, fresh, read.boxed()).await)
    } else {
        sent(reads.answer(&map.project_id, read.boxed()).await)
    }
}

/// `POST /telemetry/topology/service-map`.
pub async fn post_service_map(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    answer_map(state, &headers, &body, TopologyView::ServiceMap).await
}

/// `POST /telemetry/topology/infrastructure`.
pub async fn post_infrastructure(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    answer_map(state, &headers, &body, TopologyView::Infrastructure).await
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
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store.topology_collection_page(&project_id, &req, now).await
        },
    )
    .await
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
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store
                .topology_collection_search(&project_id, &req, now)
                .await
        },
    )
    .await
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
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store.topology_entity(&project_id, &req, now).await
        },
    )
    .await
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
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store
                .topology_entity_connections(&project_id, &req, now)
                .await
        },
    )
    .await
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
    let req = match parse_entity_all_time_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store.topology_entity_all_time(&project_id, &req, now).await
        },
    )
    .await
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
    let req = match parse_entity_all_time_connections_request(&parsed_body) {
        Ok(req) => req,
        Err(msg) => return thrown_bad_data(msg),
    };
    answer_in_turn(
        state,
        &headers,
        project_id,
        |state, store, project_id| async move {
            let now = state.config.now();
            store
                .topology_entity_all_time_connections(&project_id, &req, now)
                .await
        },
    )
    .await
}
