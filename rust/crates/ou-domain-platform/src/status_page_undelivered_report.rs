//! `GET /api/status-page/undelivered-report/{statusPageId}`: the last report of a status page
//! that did not reach every subscriber, which the page's Email Reports card names: when it was
//! due, what kept it from them, and whether it was given up. `{}` when there is none.
//!
//! It is for whoever may read when the page's next report is due (`sendNextReportBy`), asked as a
//! read of the page asks it: a page the caller may not read is answered as missing.

use crate::caller_guard::{CallerGuard, Check};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use ou_workers::executors::status_page_subscribers::{undelivered_report, UndeliveredReport};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a page that is not there, or not the caller's to read, is answered with.
pub const NOT_FOUND_MESSAGE: &str = "Status page not found, or you do not have access to it.";

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read a status page's reports.";

/// Who may ask: a person of the project, or one of its API keys, while Status Pages is on.
static CALLER: CallerGuard =
    CallerGuard::thrown(&[Check::ProductOn(ProductKey::StatusPages), Check::Principal]);

/// The report of the page `id` that did not reach every subscriber, for `props`.
async fn undelivered_for(
    service: &PgService,
    pool: &PgPool,
    id: &str,
    props: &InteractionProps,
) -> Result<Option<UndeliveredReport>, DbError> {
    let missing = || DbError::NotFound(NOT_FOUND_MESSAGE.to_string());
    let pages = find_table("StatusPage")
        .ok_or_else(|| DbError::Database("Unknown table: StatusPage".to_string()))?;
    let id = Uuid::try_parse(id).map_err(|_| missing())?;
    let next_report = Map::from_iter([("sendNextReportBy".to_string(), Value::Bool(true))]);
    service
        .find_one_by_id(pages, id, Some(&next_report), props)
        .await?
        .ok_or_else(missing)?;
    undelivered_report(pool, id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))
}

fn wire_answer(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// `GET /status-page/undelivered-report/{statusPageId}`.
pub async fn get_status_page_undelivered_report(
    State(state): State<Arc<PlatformDomainState>>,
    Path(params): Path<HashMap<String, String>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = CALLER
        .refuse_caller_with_state(&state, &headers, &params, &json!({}))
        .await
    {
        return refused;
    }
    let mut props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    // The page is one of one project, whatever the request asked.
    props.is_multi_tenant_request = false;
    let request_id = headers
        .get(ou_wire::HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok());
    let Some(pool) = state.store.pg_pool() else {
        return wire_answer(build_error_response(
            ExceptionCode::ServerException,
            NO_POSTGRES,
            ErrorField::Error,
            None,
            request_id,
            None,
        ));
    };
    let service = crate::dashboards_integrations::dashboard_pg_service(pool, &state);
    let id = params.get("statusPageId").map(String::as_str);
    match undelivered_for(&service, pool, id.unwrap_or_default(), &props).await {
        Ok(report) => {
            let report = report.map_or_else(|| json!({}), |report| json!(report));
            ([(header::CACHE_CONTROL, "no-store")], Json(report)).into_response()
        }
        Err(error) => wire_answer(route_error_answer(&error, request_id)),
    }
}
