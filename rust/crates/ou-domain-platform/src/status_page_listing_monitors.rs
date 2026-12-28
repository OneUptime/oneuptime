//! `POST /api/status-page/listing-monitors` (Node's
//! `StatusPageAPI.getStatusPagesListingMonitors` and
//! `StatusPagesListingMonitorsBuilder`): which status pages list some
//! monitors. The Dashboard suggests these pages under the status page picker
//! of a scheduled maintenance event's and an announcement's form ("Status
//! pages that show the affected monitors: Public, EU · Add all"). It only
//! suggests: picking a page publishes the event there and tells the page's
//! subscribers, so nothing is picked without a click.
//!
//! It only reads, and what the caller learns is bounded by what they may
//! read, as in Node:
//!
//! - the monitors are read with the caller's own permissions, in the
//!   caller's project. A monitor they cannot read (another project's, or one
//!   outside the labels their monitor access is limited to) is left out, as
//!   if it had not been named;
//! - the pages listing the rest are found as the subscriber jobs find them
//!   (`StatusPageResourceService.findByMonitors`): listed directly, or
//!   through a monitor group;
//! - of those, only the pages the caller can read are named
//!   (`StatusPageReadAccess.getReadableStatusPageIds`). A page outside the
//!   labels their status page access is limited to is neither named nor
//!   counted;
//! - an archived page, and one that does not show the kind of event asked
//!   about, are left out: adding the event to them would show nobody
//!   anything.

use crate::caller_guard::{CallerGuard, Check, PROJECT_ID_REQUIRED};
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_base_api::session_token::is_uuid_text;
use ou_config::each_once;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_model_hooks::resource_defaults::StatusPageEventType;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::cmp::Ordering;
use std::sync::Arc;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

/// How many monitors one request may name
/// (`StatusPagesListingMonitors.maxIdsPerRequest`).
pub const MAX_IDS_PER_REQUEST: usize = 1000;

/// The most status pages one read of the caller's takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// What a body without a list of monitors is told.
pub const NOT_A_LIST_MESSAGE: &str = "monitorIds must be a list of IDs.";

/// What a list holding something that is not an ID is told.
pub const NOT_IDS_MESSAGE: &str = "monitorIds must be a list of valid IDs.";

/// What a list of too many monitors is told.
pub const TOO_MANY_MESSAGE: &str = "monitorIds can list at most 1000 IDs.";

/// What a kind of event the route suggests no pages for is told.
pub const EVENT_TYPE_MESSAGE: &str = "eventType must be one of: Scheduled Event, Announcement.";

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read the project's status pages.";

/// Who may ask: someone signed in (`requireUserAuthentication`), a person of
/// the project named or one of its API keys
/// (`CommonAPI.assertAuthenticatedProjectPrincipal`).
static CALLER: CallerGuard = CallerGuard::thrown(&[Check::SignedIn, Check::Principal]);

/// The kinds of event a request may ask about
/// (`StatusPagesListingMonitors.eventTypes`). Incidents are not among them:
/// an incident reaches every page that lists its monitors already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    /// `StatusPageEventType.ScheduledEvent`.
    ScheduledEvent,
    /// `StatusPageEventType.Announcement`.
    Announcement,
}

impl EventType {
    /// The kind of event `value` names, if it names one this route suggests
    /// pages for (`StatusPagesListingMonitors.isEventType`).
    pub fn named(value: &Value) -> Option<Self> {
        match StatusPageEventType::named(value.as_str()?)? {
            StatusPageEventType::ScheduledEvent => Some(Self::ScheduledEvent),
            StatusPageEventType::Announcement => Some(Self::Announcement),
            StatusPageEventType::Incident => None,
        }
    }
}

/// A request, as `StatusPagesListingMonitorsBuilder.parseRequest` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingRequest {
    /// The monitors named, as sent: trimmed, not yet lower-cased.
    pub monitor_ids: Vec<String>,
    /// The kind of event asked about; none for every page that lists them.
    pub event_type: Option<EventType>,
}

/// A status page that lists some of the monitors, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingPage {
    /// The page's ID, lower-cased.
    pub status_page_id: String,
    /// The page's name, trimmed; "" for a page without one.
    pub name: String,
}

/// The body of a request, as `parseRequest` reads it: `monitorIds`, a list
/// of at most 1000 IDs (each a string or a serialized `ObjectID`), and
/// `eventType`, left out or one of the kinds of event in [`EventType`].
pub fn parse_request(body: &Value) -> Result<ListingRequest, &'static str> {
    let empty = Map::new();
    let body = body.as_object().unwrap_or(&empty);
    let Some(Value::Array(ids)) = body.get("monitorIds") else {
        return Err(NOT_A_LIST_MESSAGE);
    };
    if ids.len() > MAX_IDS_PER_REQUEST {
        return Err(TOO_MANY_MESSAGE);
    }
    let event_type = match body.get("eventType") {
        None | Some(Value::Null) => None,
        Some(value) => Some(EventType::named(value).ok_or(EVENT_TYPE_MESSAGE)?),
    };
    let monitor_ids = ids
        .iter()
        .map(|id| parse_object_id(id).ok_or(NOT_IDS_MESSAGE))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ListingRequest {
        monitor_ids,
        event_type,
    })
}

/// An ID as a string or as JSON serializes an `ObjectID`
/// (`{ "_type": "ObjectID", "value": ... }`), trimmed; none for anything
/// that is not a UUID (`parseObjectID`).
fn parse_object_id(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        // `new ObjectID(json)` takes a truthy `value`, as `toString` writes
        // it, and nothing else.
        Value::Object(object) => match object.get("value") {
            Some(id) if object.get("_type") == Some(&json!("ObjectID")) && is_truthy(id) => {
                js_to_string(id)
            }
            _ => String::new(),
        },
        _ => return None,
    };
    let id = ou_config::js::trim(&text).to_string();
    is_uuid_text(&id).then_some(id)
}

/// Whether JavaScript counts `value` as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value` as JavaScript's `toString` writes it: a list as its items
/// joined by commas, an object as `[object Object]`. Only what could write
/// a UUID matters here, so numbers are written as JSON writes them.
fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_to_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// Whether an event of `event_type` would show on a page
/// (`StatusPagesListingMonitorsBuilder.isShowing`): it is not archived (an
/// archived page is offline and tells its subscribers nothing), and it shows
/// that kind of event. A flag that is not set counts as the column's
/// default, on.
pub fn is_showing(
    is_archived: Option<bool>,
    shows_scheduled_events: Option<bool>,
    shows_announcements: Option<bool>,
    event_type: Option<EventType>,
) -> bool {
    if is_archived == Some(true) {
        return false;
    }
    match event_type {
        Some(EventType::ScheduledEvent) => shows_scheduled_events != Some(false),
        Some(EventType::Announcement) => shows_announcements != Some(false),
        None => true,
    }
}

/// The order the server answers in (`StatusPagesListingMonitors.compareByName`):
/// by name as `localeCompare` with base sensitivity and numeric order
/// compares names - case and accents aside, and "Site 2" before
/// "Site 10" - a page without a name last, then by ID. The Dashboard orders
/// the suggestions again in the reader's language.
pub fn compare_by_name(a: &ListingPage, b: &ListingPage) -> Ordering {
    let a_name = ou_config::js::trim(&a.name);
    let b_name = ou_config::js::trim(&b.name);
    let by_id = || a.status_page_id.cmp(&b.status_page_id);
    if a_name.is_empty() || b_name.is_empty() {
        return a_name.is_empty().cmp(&b_name.is_empty()).then_with(by_id);
    }
    collation_key(a_name)
        .cmp(&collation_key(b_name))
        .then_with(by_id)
}

/// White space, punctuation and symbols in the order ICU's root collation
/// gives the ASCII ones; they all come before digits, and digits before
/// letters.
const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// What base-sensitivity, numeric collation compares of a name: each
/// character's kind and rank, a letter by its lower case without its
/// accents, and a run of digits by the number it writes (its length without
/// leading zeros, then its digits). Beyond ASCII, characters of a kind
/// follow the ASCII ones by code point.
fn collation_key(name: &str) -> Vec<(u8, u32)> {
    let mut key = Vec::new();
    let mut chars = name.nfd().filter(|ch| !is_combining_mark(*ch)).peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_digit() {
            let mut digits = String::from(ch);
            while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                digits.push(digit);
            }
            let number = digits.trim_start_matches('0');
            key.push((2, u32::try_from(number.len()).unwrap_or(u32::MAX)));
            key.extend(number.chars().map(|digit| (2, u32::from(digit))));
            continue;
        }
        let variable = u8::try_from(ch)
            .ok()
            .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte))
            .and_then(|rank| u32::try_from(rank).ok());
        key.push(match variable {
            Some(rank) => (0, rank),
            None if ch.is_alphabetic() => (3, ch.to_lowercase().next().map_or(0, u32::from)),
            None if ch.is_numeric() => (2, u32::from(ch)),
            None => (1, u32::from(ch)),
        });
    }
    key
}

/// IDs lower-cased, each once, in order
/// (`IncidentScopeAddedPagesNotification.normalizeStatusPageIds`).
fn normalized(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let ids = ids.into_iter().map(|id| id.to_lowercase());
    each_once(ids.filter(|id| !id.is_empty()))
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table: {name}")))
}

fn uuids(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect()
}

fn failed(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// The ID of each row a read found, lower-cased.
fn ids_of(rows: &[Map<String, Value>]) -> Vec<String> {
    normalized(
        rows.iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string)),
    )
}

/// Of `monitor_ids`, the monitors `props` can read in `project_id`, in the
/// order they were named (`getReadableMonitorIds`). A caller who may read
/// no monitor reads none of them.
async fn readable_monitor_ids(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    monitor_ids: &[String],
) -> Result<Vec<String>, DbError> {
    if monitor_ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = json!({
        "_id": { "_type": "Includes", "value": monitor_ids },
        "projectId": project_id,
    });
    let select = json!({ "_id": true });
    let found = service
        .find_by(
            table("Monitor")?,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            u32::try_from(monitor_ids.len()).unwrap_or(u32::MAX),
            props,
            false,
        )
        .await;
    let readable = match found {
        Ok(found) => ids_of(&found.rows),
        Err(DbError::NotAuthorized(_)) => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    Ok(monitor_ids
        .iter()
        .filter(|id| readable.contains(id))
        .cloned()
        .collect())
}

/// The pages whose resources list one of `monitor_ids`, directly or through
/// a monitor group holding it, each once, read as OneUptime
/// (`StatusPageResourceService.findByMonitors`).
async fn listing_status_page_ids(
    pool: &PgPool,
    monitor_ids: &[String],
) -> Result<Vec<String>, DbError> {
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT r."statusPageId" FROM "StatusPageResource" r
           WHERE r."deletedAt" IS NULL AND (
             r."monitorId" = ANY($1)
             OR r."monitorGroupId" IN (
               SELECT g."monitorGroupId" FROM "MonitorGroupResource" g
               WHERE g."deletedAt" IS NULL AND g."monitorId" = ANY($1)
             )
           )
           ORDER BY r."createdAt" DESC, r."_id" ASC"#,
    )
    .bind(uuids(monitor_ids))
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    Ok(normalized(pages.into_iter().map(|page| page.to_string())))
}

/// Of `status_page_ids`, the pages `props` can read
/// (`StatusPageReadAccess.getReadableStatusPageIds`): none when they may
/// read no status page at all.
async fn readable_status_page_ids(
    service: &PgService,
    props: &InteractionProps,
    status_page_ids: &[String],
) -> Result<Vec<String>, DbError> {
    if status_page_ids.is_empty() {
        return Ok(Vec::new());
    }
    if props.is_root {
        return Ok(status_page_ids.to_vec());
    }
    let query = json!({ "_id": { "_type": "Includes", "value": status_page_ids } });
    let select = json!({ "_id": true });
    let found = service
        .find_by(
            table("StatusPage")?,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            LIMIT_MAX,
            props,
            false,
        )
        .await;
    match found {
        Ok(found) => Ok(ids_of(&found.rows)),
        Err(DbError::NotAuthorized(_)) => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// A page as [`shown_pages`] reads it: its ID, its name, whether it is
/// archived, and whether it shows maintenance events and announcements.
type PageRow = (
    Uuid,
    Option<String>,
    Option<bool>,
    Option<bool>,
    Option<bool>,
);

/// The pages of `project_id` among `status_page_ids` that would show an
/// event of `event_type`, by name, read as OneUptime now that the caller has
/// been shown to read them.
async fn shown_pages(
    pool: &PgPool,
    project_id: &str,
    status_page_ids: &[String],
    event_type: Option<EventType>,
) -> Result<Vec<ListingPage>, DbError> {
    let Ok(project) = Uuid::try_parse(project_id) else {
        return Ok(Vec::new());
    };
    let rows: Vec<PageRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "isArchived", "showScheduledMaintenanceEventsOnStatusPage",
                      "showAnnouncementsOnStatusPage"
               FROM "StatusPage"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(uuids(status_page_ids))
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let mut pages: Vec<ListingPage> = rows
        .into_iter()
        .filter(|(_, _, archived, scheduled, announcements)| {
            is_showing(*archived, *scheduled, *announcements, event_type)
        })
        .map(|(id, name, ..)| ListingPage {
            status_page_id: id.to_string(),
            name: ou_config::js::trim(name.as_deref().unwrap_or_default()).to_string(),
        })
        .collect();
    pages.sort_by(compare_by_name);
    Ok(pages)
}

/// The pages of `project_id` that list some of the monitors `request` names
/// and that `props` may read (`StatusPagesListingMonitorsBuilder.build`).
pub async fn listing_pages(
    service: &PgService,
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
    request: &ListingRequest,
) -> Result<Vec<ListingPage>, DbError> {
    let named = normalized(request.monitor_ids.iter().cloned());
    let monitors = readable_monitor_ids(service, project_id, props, &named).await?;
    if monitors.is_empty() {
        return Ok(Vec::new());
    }
    let listing = listing_status_page_ids(pool, &monitors).await?;
    if listing.is_empty() {
        return Ok(Vec::new());
    }
    let readable = readable_status_page_ids(service, props, &listing).await?;
    if readable.is_empty() {
        return Ok(Vec::new());
    }
    shown_pages(pool, project_id, &readable, request.event_type).await
}

/// What a route throws to Node's error handler: `{ error }`.
fn thrown(code: ExceptionCode, message: &str) -> Response {
    PlatformError::Thrown {
        code,
        message: message.to_string(),
    }
    .into_response()
}

fn request_id_of(headers: &RequestHeaders) -> Option<&str> {
    headers
        .get(ou_wire::HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
}

fn wire_answer(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// `POST /status-page/listing-monitors`: the pages, by name, never from a
/// cache.
pub async fn post_status_pages_listing_monitors(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    // Express's JSON parser hands an empty body on as `{}`.
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => return thrown(ExceptionCode::BadDataException, "Invalid JSON body."),
        }
    };
    if let Some(refused) = CALLER.refuse_caller(&headers, &body) {
        return refused;
    }
    let mut props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    // The answer is for one project, whatever the request asked.
    props.is_multi_tenant_request = false;
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(ExceptionCode::BadDataException, PROJECT_ID_REQUIRED);
    };
    let request = match parse_request(&body) {
        Ok(request) => request,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    let Some(pool) = state.store.pg_pool() else {
        return wire_answer(build_error_response(
            ExceptionCode::ServerException,
            NO_POSTGRES,
            ErrorField::Error,
            None,
            request_id_of(&headers),
            None,
        ));
    };
    let service = crate::dashboards_integrations::dashboard_pg_service(pool, &state);
    match listing_pages(&service, pool, &project_id, &props, &request).await {
        Ok(pages) => {
            let pages: Vec<Value> = pages
                .iter()
                .map(|page| json!({ "statusPageId": page.status_page_id, "name": page.name }))
                .collect();
            let mut response =
                (StatusCode::OK, Json(json!({ "statusPages": pages }))).into_response();
            let headers_out = response.headers_mut();
            headers_out.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            );
            headers_out.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
            headers_out.insert(header::EXPIRES, HeaderValue::from_static("0"));
            response
        }
        Err(err) => wire_answer(route_error_answer(&err, request_id_of(&headers))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: &str = "c0000000-0000-4000-8000-000000000001";
    const OTHER_MONITOR: &str = "C0000000-0000-4000-8000-000000000002";

    fn page(id: &str, name: &str) -> ListingPage {
        ListingPage {
            status_page_id: id.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn a_request_names_monitors_and_maybe_a_kind_of_event() {
        assert_eq!(
            parse_request(&json!({
                "monitorIds": [MONITOR, format!(" {OTHER_MONITOR} ")],
                "eventType": "Scheduled Event",
            })),
            Ok(ListingRequest {
                monitor_ids: vec![MONITOR.to_string(), OTHER_MONITOR.to_string()],
                event_type: Some(EventType::ScheduledEvent),
            })
        );
        assert_eq!(
            parse_request(&json!({
                "monitorIds": [{ "_type": "ObjectID", "value": MONITOR }],
                "eventType": "Announcement",
            })),
            Ok(ListingRequest {
                monitor_ids: vec![MONITOR.to_string()],
                event_type: Some(EventType::Announcement),
            })
        );
        // `new ObjectID` writes its value as `toString` does: a list of one
        // ID writes that ID.
        assert_eq!(
            parse_request(&json!({
                "monitorIds": [{ "_type": "ObjectID", "value": [[format!(" {MONITOR}")]] }],
            }))
            .map(|request| request.monitor_ids),
            Ok(vec![MONITOR.to_string()])
        );
        for body in [
            json!({ "monitorIds": [MONITOR] }),
            json!({ "monitorIds": [MONITOR], "eventType": null }),
        ] {
            assert_eq!(
                parse_request(&body).map(|request| request.event_type),
                Ok(None)
            );
        }
        assert_eq!(
            parse_request(&json!({ "monitorIds": [] })).map(|request| request.monitor_ids),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_request_without_a_list_of_ids_is_refused() {
        for body in [
            Value::Null,
            json!("monitorIds"),
            json!([MONITOR]),
            json!({}),
            json!({ "monitorIds": MONITOR }),
            json!({ "monitorIds": { "0": MONITOR } }),
        ] {
            assert_eq!(parse_request(&body), Err(NOT_A_LIST_MESSAGE), "{body}");
        }
        for id in [
            json!(""),
            json!("not-an-id"),
            json!(42),
            Value::Null,
            json!({}),
            json!(["x"]),
            json!({ "_type": "ObjectID", "value": "" }),
            json!({ "_type": "ObjectID", "value": 7 }),
            json!({ "_type": "ObjectID", "value": [MONITOR, MONITOR] }),
            json!({ "_type": "ObjectID", "value": { "value": MONITOR } }),
            json!({ "_type": "UUID", "value": MONITOR }),
            json!({ "_id": MONITOR }),
            json!(format!("{{{MONITOR}}}")),
            json!(MONITOR.replace('-', "")),
        ] {
            assert_eq!(
                parse_request(&json!({ "monitorIds": [MONITOR, id] })),
                Err(NOT_IDS_MESSAGE),
                "{id}"
            );
        }
        let ids: Vec<String> = (0..MAX_IDS_PER_REQUEST)
            .map(|index| format!("c0000000-0000-4000-8000-{index:012}"))
            .collect();
        assert_eq!(
            parse_request(&json!({ "monitorIds": ids })).map(|request| request.monitor_ids.len()),
            Ok(1000)
        );
        let mut too_many = ids.clone();
        too_many.push(MONITOR.to_string());
        assert_eq!(
            parse_request(&json!({ "monitorIds": too_many })),
            Err(TOO_MANY_MESSAGE)
        );
        for event_type in [
            json!("Incident"),
            json!("Scheduled Maintenance"),
            json!("announcement"),
            json!(1),
            json!(true),
            json!({}),
        ] {
            assert_eq!(
                parse_request(&json!({ "monitorIds": [MONITOR], "eventType": event_type })),
                Err(EVENT_TYPE_MESSAGE),
                "{event_type}"
            );
        }
    }

    #[test]
    fn a_page_shows_an_event_unless_archived_or_hiding_its_kind() {
        let scheduled = Some(EventType::ScheduledEvent);
        let announcement = Some(EventType::Announcement);
        assert!(is_showing(None, None, None, scheduled));
        assert!(is_showing(None, None, None, announcement));
        assert!(is_showing(Some(false), Some(true), Some(true), None));
        assert!(!is_showing(Some(true), Some(true), Some(true), None));
        assert!(!is_showing(None, Some(false), None, scheduled));
        assert!(is_showing(None, Some(false), None, announcement));
        assert!(!is_showing(None, None, Some(false), announcement));
        assert!(is_showing(None, Some(false), Some(false), None));
    }

    #[test]
    fn pages_are_ordered_by_name_as_people_read_names() {
        let mut pages = vec![
            page("5", ""),
            page("4", "Site 10"),
            page("3", "site 2"),
            page("2", "Acme Public"),
            page("1", "acme public"),
            page("6", "  "),
            page("7", "Site 02"),
            page("8", "\u{c9}cole"),
            page("9", "~Beta"),
            page("a", "eu status"),
        ];
        pages.sort_by(compare_by_name);
        let order: Vec<&str> = pages
            .iter()
            .map(|page| page.status_page_id.as_str())
            .collect();
        // Punctuation before letters; case and accents aside ("acme" and
        // "Acme" tie, "École" is read "ecole"); "2" and "02" tie, and
        // come before "10"; ties go by ID; pages without a name last.
        assert_eq!(order, ["9", "1", "2", "8", "a", "3", "7", "4", "5", "6"]);
    }

    #[test]
    fn many_ids_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = [ids.as_slice(), &[ids[10].to_uppercase()]].concat();
        assert_eq!(normalized(twice), ids);
    }
}
