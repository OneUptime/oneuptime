//! `POST /api/scheduled-maintenance-external-calendar/:id/read-now` (Node's
//! `ScheduledMaintenanceExternalCalendarAPI`): Read now on a calendar drawn on
//! the maintenance calendar, in Scheduled Maintenance > Settings > Calendar
//! Settings. It reads the calendar at once instead of at its next scheduled
//! read, and answers with what the read found: the calendar's status columns.
//!
//! It is for whoever may update the calendar, asked as an update asks it
//! (`PgService::find_one_updatable_by_id`): one the caller may not change is
//! answered as missing. The read is the scheduled one's
//! ([`ExternalCalendarReader`]), as OneUptime, with the same address checks,
//! and is refused while the calendar is off or within half a minute of its
//! last read.

use crate::state::PlatformDomainState;
use crate::unserved::{Check, Unserved};
use crate::{PlatformError, RequestHeaders};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_base_api::session_token::is_uuid_text;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use ou_workers::external_calendars::{ExternalCalendarReader, ReadNowError};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a calendar that is not there, or not the caller's to change, is answered
/// with (`EXTERNAL_CALENDAR_NOT_FOUND_MESSAGE`).
pub const NOT_FOUND_MESSAGE: &str = "Calendar not found, or you do not have access to it.";

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read the calendar.";

/// Who may ask: a person of the project, or one of its API keys, while
/// Scheduled Maintenance is on.
static CALLER: Unserved = Unserved::thrown(
    &[
        Check::ProductOn(ProductKey::ScheduledMaintenance),
        Check::Principal,
    ],
    "",
);

/// What the answer says of the calendar. Never its link, which can be a
/// secret.
const STATUS_COLUMNS: [&str; 10] = [
    "_id",
    "name",
    "isEnabled",
    "lastReadAt",
    "lastReadAttemptAt",
    "lastReadError",
    "lastReadHttpStatus",
    "eventCount",
    "hasMoreEvents",
    "nextReadAt",
];

fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

fn missing() -> DbError {
    DbError::NotFound(NOT_FOUND_MESSAGE.to_string())
}

/// Reads the calendar `id` now for `props`, and what it then says of itself,
/// read as the caller reads it.
async fn read_now(
    service: &PgService,
    reader: &ExternalCalendarReader,
    id: &str,
    props: &InteractionProps,
) -> Result<PgRow, DbError> {
    let calendars = find_table("ScheduledMaintenanceExternalCalendar")
        .ok_or_else(|| DbError::Database("Unknown table.".to_string()))?;
    if !is_uuid_text(id) {
        return Err(DbError::BadData(NOT_FOUND_MESSAGE.to_string()));
    }
    let id = Uuid::parse_str(id).map_err(|_| missing())?;
    service
        .find_one_updatable_by_id(calendars, id, &selecting(&["_id"]), props)
        .await?
        .ok_or_else(missing)?;
    reader.read_now(id).await.map_err(|error| match error {
        ReadNowError::NotFound => DbError::NotFound(error.to_string()),
        ReadNowError::TurnedOff | ReadNowError::TooSoon => DbError::BadData(error.to_string()),
        ReadNowError::Database(error) => DbError::Database(error.to_string()),
    })?;
    let select = selecting(&STATUS_COLUMNS);
    let status = service
        .find_one_by_id(calendars, id, Some(&select), props)
        .await?
        .ok_or_else(missing)?;
    Ok(encode_row_for_wire(calendars, status))
}

fn wire_answer(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// `POST /scheduled-maintenance-external-calendar/:id/read-now`.
pub async fn post_external_calendar_read_now(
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
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let request_id = headers
        .get(ou_wire::HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok());
    let (Some(pool), Some(reader)) = (state.store.pg_pool(), &state.external_calendar_reader)
    else {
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
    let id = params.get("id").map(String::as_str).unwrap_or_default();
    match read_now(&service, reader, id, &props).await {
        Ok(status) => (StatusCode::OK, Json(Value::Object(status))).into_response(),
        Err(error) => wire_answer(route_error_answer(&error, request_id)),
    }
}
