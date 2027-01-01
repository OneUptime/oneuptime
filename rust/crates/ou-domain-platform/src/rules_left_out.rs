//! `POST /api/telemetry/rules-left-out`: how many rules of a list are on and left out of the
//! project's telemetry, as more are on than are read. The list's page says so.

use crate::dashboards_integrations::dashboard_pg_service;
use crate::scrub_rule_helpers::{failed, Asked};
use crate::service_map_details::{ok, server_failure, thrown, PROJECT_NOT_FOUND};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use ou_db_pg::{find_table, DbError};
use ou_telemetry::pipeline_config::left_out_of;
use ou_telemetry::telemetry_config::TelemetryConfigKind;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read the project's rules.";

/// `POST /telemetry/rules-left-out`.
pub async fn post_rules_left_out(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let answer = count_left_out(&state, &headers, &body).await;
    answer.unwrap_or_else(|refused| refused)
}

async fn count_left_out(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<Response, Response> {
    let refused = |message: &str| thrown(ExceptionCode::BadDataException, message);
    let asked = Asked::read(state, headers, body).await?;
    let table = asked.body.get("table").and_then(Value::as_str);
    let (kind, table) = table
        .and_then(|table| Some((TelemetryConfigKind::of_table(table)?, find_table(table)?)))
        .ok_or_else(|| refused("Say which list of rules this is, by the name of its table."))?;
    let project_id = Uuid::try_parse(&asked.project_id).map_err(|_| refused(PROJECT_NOT_FOUND))?;
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| server_failure(NO_POSTGRES, headers))?;
    // Said to whoever may read the list.
    let of_the_project = Map::from_iter([("projectId".to_string(), json!(project_id))]);
    dashboard_pg_service(pool, state)
        .count_by(table, of_the_project, None, &asked.props, false)
        .await
        .map_err(|error| failed(&error, headers))?;
    let left_out = left_out_of(pool, project_id, kind)
        .await
        .map_err(|error| failed(&DbError::Database(error.to_string()), headers))?;
    Ok(ok(json!({ "leftOut": left_out })))
}
