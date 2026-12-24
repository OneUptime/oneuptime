//! Security events kept on a case as evidence (`POST /security-case-evidence/add-events`, Node's
//! `SecurityCaseEvidenceAPI.addEvents`, `SecurityCaseEvidenceService.addEvents` and
//! `Types/SecurityCase/SecurityCaseEventEvidence.ts`, #9622).
//!
//! A person who finds events that belong to a case - with a hunt, or any search on Security
//! Events - keeps them on the case. OneUptime reads each event itself, as that person: by its id,
//! within a second of the time named, of a source their role reads; what is kept is what
//! OneUptime read, never what the request said it was, so the case still shows the event once it
//! is past its retention. Events kept from what one of the case's detections matched name the
//! detection, and an event past its retention is kept as that detection kept it when it fired -
//! again only of a source the person's role reads. An event kept on the case already is left as
//! it was. The case's timeline says it once for them all.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_data::{
    reads_security_case, SECURITY_CASE_EVENTS_CASE_NOT_FOUND, SECURITY_EVENT_READ,
};
use crate::security_data_hooks::common::{object, select, table, text_of};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use crate::security_signals::matched_events::{read_matched_events, SNAPSHOT_COLUMNS};
use crate::slo_feed::GRAY_500;
use crate::state::PlatformDomainState;
use crate::telemetry_reads::service_filter_of;
use crate::PlatformError;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most events one request keeps on a case: a page of a list, ticked
/// (`SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD`).
pub const SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD: usize = 100;

/// What a snapshot keeps of an event's longer text (`SECURITY_CASE_EVENT_SNAPSHOT_TEXT_MAX_LENGTH`).
const SNAPSHOT_TEXT_MAX_LENGTH: usize = 4000;
/// The most items of a list a snapshot keeps (`SECURITY_CASE_EVENT_SNAPSHOT_LIST_MAX`).
const SNAPSHOT_LIST_MAX: usize = 100;
/// The most attributes a snapshot keeps (`SECURITY_CASE_EVENT_SNAPSHOT_ATTRIBUTES_MAX`).
const SNAPSHOT_ATTRIBUTES_MAX: usize = 100;
/// The longest attribute value a snapshot keeps
/// (`SECURITY_CASE_EVENT_SNAPSHOT_ATTRIBUTE_VALUE_MAX_LENGTH`).
const SNAPSHOT_ATTRIBUTE_VALUE_MAX_LENGTH: usize = 1000;

/// The attributes a snapshot keeps before any other: how its address was known
/// (`SNAPSHOT_FIRST_ATTRIBUTES`).
const SNAPSHOT_FIRST_ATTRIBUTES: [&str; 4] = [
    "oneuptime.request.client_address_trust",
    "oneuptime.request.forwarded_by",
    "oneuptime.request.claimed_client_address",
    "oneuptime.request.claimed_client_address_from",
];

/// How far an event's time may be from the time a request names: a client may round it to the
/// second (`EVENT_TIME_SLACK_IN_MS`).
const EVENT_TIME_SLACK_MS: i64 = 1000;

/// Who may keep events on a case, in Node's order and words.
static CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanCreate(
        "SecurityCaseEvidence",
        "Keeping events on a case takes a role that can add evidence to cases.",
    ),
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Keeping events on a case takes a role that can read security events.",
    ),
];

/// An event a request names to keep: its id and when it happened (`SecurityCaseEventReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventReference {
    /// Its id.
    pub event_uid: String,
    /// When it happened.
    pub time: DateTime<Utc>,
}

/// The hunt, or the detection, a kept event is named by (`SecurityCaseEventHunt`,
/// `SecurityCaseEventDetection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedBy {
    /// Its id.
    pub id: String,
    /// Its name as it was when the event was kept.
    pub name: String,
}

/// What happened to each event a request named (`SecurityCaseEventsAddResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddResult {
    /// Kept now.
    pub added: Vec<String>,
    /// Kept on the case already, left as it was.
    pub already_on_case: Vec<String>,
    /// Gone, or not one the person can read: said the same way.
    pub not_found: Vec<String>,
}

/// A value as text, kept to `max_length` characters: text, a number or a yes/no as written;
/// anything else is not text (`readText`).
fn read_text(value: Option<&Value>, max_length: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    };
    cut(&text, max_length)
}

/// `text` kept to `max_length` UTF-16 units, as JavaScript's `substring` keeps it.
fn cut(text: &str, max_length: usize) -> String {
    let mut kept = String::new();
    let mut length = 0;
    for character in text.chars() {
        length += character.len_utf16();
        if length > max_length {
            break;
        }
        kept.push(character);
    }
    kept
}

/// A list's items as text, each once, at most [`SNAPSHOT_LIST_MAX`] (`readList`).
fn read_list(value: Option<&Value>) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let text = read_text(Some(item), SNAPSHOT_TEXT_MAX_LENGTH);
        if !text.is_empty() && !list.contains(&text) {
            list.push(text);
        }
        if list.len() >= SNAPSHOT_LIST_MAX {
            break;
        }
    }
    list
}

/// An event's attributes as a snapshot keeps them: how its address was known first, then the
/// rest by name, at most [`SNAPSHOT_ATTRIBUTES_MAX`] (`readAttributes`).
fn read_attributes(value: Option<&Value>) -> Map<String, Value> {
    let mut attributes = Map::new();
    let Some(Value::Object(all)) = value else {
        return attributes;
    };
    let mut keys: Vec<&str> = SNAPSHOT_FIRST_ATTRIBUTES
        .iter()
        .copied()
        .filter(|key| all.contains_key(*key))
        .collect();
    let mut rest: Vec<&str> = all
        .keys()
        .map(String::as_str)
        .filter(|key| !SNAPSHOT_FIRST_ATTRIBUTES.contains(key))
        .collect();
    rest.sort_unstable();
    keys.extend(rest);
    for key in keys {
        if attributes.len() >= SNAPSHOT_ATTRIBUTES_MAX {
            break;
        }
        let text = read_text(all.get(key), SNAPSHOT_ATTRIBUTE_VALUE_MAX_LENGTH);
        if !key.is_empty() && !text.is_empty() {
            attributes.insert(key.to_string(), Value::String(text));
        }
    }
    attributes
}

/// A time as an instant: an ISO string, or ClickHouse's "2026-10-14 13:05:00.123" in UTC
/// (`readTime`).
fn read_instant(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value.and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.with_timezone(&Utc));
    }
    ou_db_ch::parse_datetime_str(text).ok()
}

/// A time as the ISO string a snapshot keeps, `""` for none (`readTime`).
fn read_time(value: Option<&Value>) -> String {
    read_instant(value)
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// A port, `null` for anything that is not one (`readPort`).
fn read_port(value: Option<&Value>) -> Value {
    let port = match value {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
    match port {
        Some(port) if (1..=65535).contains(&port) => json!(port),
        _ => Value::Null,
    }
}

/// A hunt or a detection as a snapshot names it: both an id and a name, or none
/// (`readHunt`, `readDetection`).
fn named(by: Option<&NamedBy>, name_max: usize) -> Option<Value> {
    let by = by?;
    let id = cut(&by.id, 100);
    let name = cut(&by.name, name_max);
    (!id.is_empty() && !name.is_empty()).then(|| json!({ "id": id, "name": name }))
}

/// An event as a snapshot: every column a snapshot is read from, each kept to its limit, the
/// hunt that found it and the detection it was matched by (`buildSecurityCaseEventSnapshot`).
pub fn build_event_snapshot(
    row: &Map<String, Value>,
    hunt: Option<&NamedBy>,
    detection: Option<&NamedBy>,
) -> Map<String, Value> {
    let text = |column: &str| json!(read_text(row.get(column), SNAPSHOT_TEXT_MAX_LENGTH));
    let mut snapshot = Map::new();
    snapshot.insert("time".into(), json!(read_time(row.get("time"))));
    snapshot.insert("eventUid".into(), text("eventUid"));
    snapshot.insert("sourceId".into(), text("primaryEntityId"));
    for column in [
        "severityName",
        "className",
        "categoryName",
        "activityName",
        "statusName",
        "message",
        "vendorName",
        "productName",
        "ruleName",
        "principalUser",
        "principalHost",
        "principalIp",
        "targetUser",
        "targetHost",
        "targetIp",
    ] {
        snapshot.insert(column.into(), text(column));
    }
    snapshot.insert("targetPort".into(), read_port(row.get("targetPort")));
    snapshot.insert("processName".into(), text("processName"));
    snapshot.insert("processCommandLine".into(), text("processCommandLine"));
    for column in ["observables", "mitreTactics", "mitreTechniques"] {
        snapshot.insert(column.into(), json!(read_list(row.get(column))));
    }
    snapshot.insert(
        "attributes".into(),
        Value::Object(read_attributes(row.get("attributes"))),
    );
    snapshot.insert("traceId".into(), json!(read_text(row.get("traceId"), 100)));
    snapshot.insert("spanId".into(), json!(read_text(row.get("spanId"), 100)));
    snapshot.insert(
        "sessionId".into(),
        json!(read_text(row.get("sessionId"), 200)),
    );
    snapshot.insert(
        "requestOutcome".into(),
        json!(read_text(row.get("requestOutcome"), 100)),
    );
    snapshot.insert("hunt".into(), named(hunt, 100).unwrap_or(Value::Null));
    // Only when it names one, so a snapshot of before reads as it did.
    if let Some(detection) = named(detection, 500) {
        snapshot.insert("detection".into(), detection);
    }
    snapshot
}

/// What a kept event is called on the case: its message, else its class and activity, else
/// what it is (`getSecurityCaseEventEvidenceName`).
pub fn event_evidence_name(snapshot: &Map<String, Value>) -> String {
    let field = |key: &str| {
        snapshot
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let message = field("message");
    if !message.is_empty() {
        return if message.encode_utf16().count() > 500 {
            format!("{}…", cut(&message, 499))
        } else {
            message
        };
    }
    let kind: Vec<String> = [field("className"), field("activityName")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if kind.is_empty() {
        "Security event".to_string()
    } else {
        kind.join(": ")
    }
}

/// The events a request names, each once by id, in the order named; an entry without an id or
/// a time it can read is left out (`readSecurityCaseEventReferences`).
pub fn read_event_references(value: Option<&Value>) -> Vec<EventReference> {
    let mut references: Vec<EventReference> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let Some(item) = item.as_object() else {
            continue;
        };
        let event_uid = read_text(item.get("eventUid"), 500).trim().to_string();
        let Some(time) = read_instant(item.get("time")) else {
            continue;
        };
        if event_uid.is_empty() || !seen.insert(event_uid.clone()) {
            continue;
        }
        references.push(EventReference { event_uid, time });
    }
    references
}

/// The first line of a timeline entry for kept events (`eventsAddedMarkdown`).
fn events_added_markdown(count: usize, hunt: Option<&str>, detection: Option<&str>) -> String {
    let events = if count == 1 {
        "1 security event".to_string()
    } else {
        format!("{count} security events")
    };
    match (hunt, detection) {
        (Some(hunt), _) => FeedMarkdown::template(
            &["🔖 Kept ", " found by the hunt **", "** as evidence."],
            &[MarkdownArg::Text(&events), MarkdownArg::Text(hunt)],
        ),
        (None, Some(detection)) => FeedMarkdown::template(
            &["🔖 Kept ", " matched by **", "** as evidence."],
            &[MarkdownArg::Text(&events), MarkdownArg::Text(detection)],
        ),
        (None, None) => FeedMarkdown::template(
            &["🔖 Kept ", " as evidence."],
            &[MarkdownArg::Text(&events)],
        ),
    }
    .into_string()
}

/// One kept event under that entry: when, how severe, and what it was
/// (`eventEvidenceLineMarkdown`).
fn event_line_markdown(
    time: &str,
    severity: &str,
    name: &str,
) -> ou_markdown::escape::MarkdownText {
    if severity.is_empty() {
        FeedMarkdown::template(
            &["", " · ", ""],
            &[MarkdownArg::Text(time), MarkdownArg::Text(name)],
        )
    } else {
        FeedMarkdown::template(
            &["", " · ", " · ", ""],
            &[
                MarkdownArg::Text(time),
                MarkdownArg::Text(severity),
                MarkdownArg::Text(name),
            ],
        )
    }
}

/// When a kept event happened, as the timeline writes it: in UTC, as Node's
/// `getDateAsFormattedArrayInMultipleTimezones` writes it.
fn timeline_time(snapshot: &Map<String, Value>) -> String {
    let time = snapshot
        .get("time")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match read_instant(Some(&json!(time))) {
        Some(at) => ou_workers::node_dates::dates_in_timezones(
            at,
            &["UTC"],
            ou_workers::node_dates::prefers_twelve_hour(None),
        )
        .into_iter()
        .next()
        .unwrap_or_else(|| time.to_string()),
        None => time.to_string(),
    }
}

/// A thrown refusal, as Node's route throws it.
fn bad(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// `POST /security-case-evidence/add-events`: `{ securityCaseId, events: [{ eventUid, time }],
/// securityHuntId?, securityDetectionId? }`, answered `{ added, alreadyOnCase, notFound }`.
pub(crate) async fn post_add_events(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: axum::body::Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    if let Some(refused) = first_refusal(
        &CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &HashMap::new(),
        &body,
    )
    .await
    {
        return refused;
    }
    match add_events(&state, &headers, &body).await {
        Ok(result) => Json(json!({
            "added": result.added,
            "alreadyOnCase": result.already_on_case,
            "notFound": result.not_found,
        }))
        .into_response(),
        Err(error) => error.into_response(),
    }
}

async fn add_events(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Result<AddResult, PlatformError> {
    let props = headers.props()?.clone();
    let project_id = props.normalized_tenant_id().unwrap_or_default();
    let case_id = body
        .get("securityCaseId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| bad("Choose the case to keep the events on."))?;
    let events = read_event_references(body.get("events"));
    if events.is_empty() {
        return Err(bad("Choose the events to keep on the case."));
    }
    if events.len() > SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD {
        return Err(bad(format!(
            "Keep at most {SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD} events on a case at a time."
        )));
    }
    if !reads_security_case(state, headers, &project_id, case_id).await? {
        return Err(bad(SECURITY_CASE_EVENTS_CASE_NOT_FOUND));
    }
    let (Some(pool), Ok(project)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) else {
        return Err(PlatformError::ServiceUnavailable {
            message: "Keeping security events on a case needs this server's database.".to_string(),
            retry_after_secs: None,
        });
    };
    let clickhouse = state
        .store
        .clickhouse_client()
        .ok_or_else(|| PlatformError::ServiceUnavailable {
            message: "Security event storage is not reachable from this server, so events cannot be kept on the case yet.".to_string(),
            retry_after_secs: None,
        })?;
    // The server's own service: the evidence starts the workflows that wait for it.
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let hunt = read_hunt(&service, &project_id, body.get("securityHuntId"), &props).await?;
    let detection = match body
        .get("securityDetectionId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        Some(detection_id) => {
            read_matching_detection(&service, &project_id, case_id, detection_id, &props).await
        }
        None => None,
    };
    // The sources of the events the person's role reads.
    let services = service_filter_of(Some(pool), &props, "SecurityEventItemV1", None)
        .await
        .map_err(|refused| match refused {
            AnalyticsApiError::NotAuthorized(_) => PlatformError::Thrown {
                code: ExceptionCode::NotAuthorizedException,
                message: "Keeping events on a case takes a role that can read security events."
                    .to_string(),
            },
            other => PlatformError::Thrown {
                code: other.exception_code(),
                message: other.to_string(),
            },
        })?;
    let read = read_events(clickhouse, &project_id, &events, &services).await?;
    // Past their retention: as the detection kept them, when it kept them.
    let kept_copies = match detection.as_ref() {
        Some(detection) => {
            let missing: Vec<&EventReference> = events
                .iter()
                .filter(|reference| !read.contains_key(&reference.event_uid))
                .collect();
            read_events_the_detection_kept(pool, &detection.id, &missing, &services).await
        }
        None => HashMap::new(),
    };

    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    persist_events(&PersistEventsRequest {
        pool,
        service: &service,
        project,
        case_id,
        events: &events,
        read: &read,
        kept_copies: &kept_copies,
        hunt: hunt.as_ref(),
        detection: detection.as_ref(),
        user_id,
    })
    .await
}

/// Keeps security events on a case as OneUptime itself (root, all sources readable),
/// used by the Preserve Evidence playbook step (`SecurityCaseEvidenceService.addEvents` with
/// `{ isRoot: true }`).
///
/// # Errors
///
/// When ClickHouse or Postgres cannot be read or written.
pub async fn add_events_as_root(
    pool: &sqlx::PgPool,
    service: &PgService,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    case_id: Uuid,
    events: &[EventReference],
) -> Result<AddResult, String> {
    if events.is_empty() {
        return Ok(AddResult::default());
    }
    let capped: Vec<EventReference> = events
        .iter()
        .take(SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD)
        .cloned()
        .collect();
    let services = TelemetryServiceFilter {
        service_ids: None,
        excluded_service_ids: None,
    };
    let project_str = project_id.to_string();
    let read = read_events(clickhouse, &project_str, &capped, &services)
        .await
        .map_err(|error| error.to_string())?;
    persist_events(&PersistEventsRequest {
        pool,
        service,
        project: project_id,
        case_id,
        events: &capped,
        read: &read,
        kept_copies: &HashMap::new(),
        hunt: None,
        detection: None,
        user_id: None,
    })
    .await
    .map_err(|error| error.to_string())
}

struct PersistEventsRequest<'a> {
    pool: &'a sqlx::PgPool,
    service: &'a PgService,
    project: Uuid,
    case_id: Uuid,
    events: &'a [EventReference],
    read: &'a HashMap<String, Map<String, Value>>,
    kept_copies: &'a HashMap<String, Map<String, Value>>,
    hunt: Option<&'a NamedBy>,
    detection: Option<&'a NamedBy>,
    user_id: Option<Uuid>,
}

async fn persist_events(req: &PersistEventsRequest<'_>) -> Result<AddResult, PlatformError> {
    let PersistEventsRequest {
        pool,
        service,
        project,
        case_id,
        events,
        read,
        kept_copies,
        hunt,
        detection,
        user_id,
    } = *req;
    let project_id = project.to_string();
    let wanted: Vec<String> = events
        .iter()
        .map(|reference| reference.event_uid.clone())
        .collect();
    let kept_already: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventUid" FROM "SecurityCaseEvidence"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "kind" = 'Event'
             AND "eventUid" = ANY($3) AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project)
    .bind(case_id)
    .bind(&wanted)
    .bind(i64::try_from(SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
    .map_err(|error| PlatformError::Internal(error.to_string()))?;
    let mut kept_uids: HashSet<String> = kept_already.into_iter().collect();

    let mut result = AddResult::default();
    let mut lines: Vec<ou_markdown::escape::MarkdownText> = Vec::new();
    for reference in events {
        if kept_uids.contains(&reference.event_uid) {
            result.already_on_case.push(reference.event_uid.clone());
            continue;
        }
        let row = match (
            read.get(&reference.event_uid),
            kept_copies.get(&reference.event_uid),
        ) {
            (Some(event), _) => event.clone(),
            (None, Some(copy)) => {
                // A detection's copy names its source as the snapshot does.
                let mut row = copy.clone();
                if let Some(source) = row.get("sourceId").cloned() {
                    row.insert("primaryEntityId".to_string(), source);
                }
                row
            }
            (None, None) => {
                result.not_found.push(reference.event_uid.clone());
                continue;
            }
        };
        let snapshot = build_event_snapshot(&row, hunt, detection);
        let name = event_evidence_name(&snapshot);
        let event_uid = snapshot
            .get("eventUid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let event_time = snapshot
            .get("time")
            .and_then(|time| read_instant(Some(time)));
        let evidence_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" (
                   "_id", "projectId", "securityCaseId", "kind", "name", "eventUid", "eventTime",
                   "eventSnapshot", "createdByUserId", "version", "createdByActorType",
                   "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, 'Event', $4, $5, $6, $7, $8, 1, $9, NOW(), NOW())"#,
        )
        .bind(evidence_id)
        .bind(project)
        .bind(case_id)
        .bind(&name)
        .bind(&event_uid)
        .bind(event_time)
        .bind(Value::Object(snapshot.clone()))
        .bind(user_id)
        .bind(if user_id.is_some() { "User" } else { "System" })
        .execute(pool)
        .await
        .map_err(|error| PlatformError::Internal(error.to_string()))?;
        service
            .announce_insert("SecurityCaseEvidence", &[evidence_id])
            .await;
        kept_uids.insert(reference.event_uid.clone());
        result.added.push(reference.event_uid.clone());
        let severity = snapshot
            .get("severityName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        lines.push(event_line_markdown(
            &timeline_time(&snapshot),
            severity,
            &name,
        ));
    }

    if !result.added.is_empty() {
        let feed = events_added_markdown(
            result.added.len(),
            hunt.map(|hunt| hunt.name.as_str()),
            detection.map(|detection| detection.name.as_str()),
        );
        let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let more = FeedMarkdown::bullet_list(&items, None).into_string();
        let case = case_id.to_string();
        let user = user_id.map(|id| id.to_string());
        // The events are kept; what the timeline says about them never undoes that.
        create_security_case_feed_item(
            service,
            &SecurityCaseFeedItem {
                project_id: &project_id,
                security_case_id: &case,
                feed_info_in_markdown: &feed,
                event_type: "Evidence",
                more_information_in_markdown: Some(&more),
                display_color: Some(GRAY_500),
                user_id: user.as_deref(),
                posted_at: None,
            },
        )
        .await;
    }
    Ok(result)
}

/// The hunt the events were found by, read as the person asking; `None` when none is named, it
/// is not there or it has no name (`readHunt`).
async fn read_hunt(
    service: &PgService,
    project_id: &str,
    hunt_id: Option<&Value>,
    props: &InteractionProps,
) -> Result<Option<NamedBy>, PlatformError> {
    let Some(hunt_id) = hunt_id
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(None);
    };
    let found = service
        .find_by(
            table("SecurityHunt").map_err(map_db_error)?,
            object([
                ("_id", json!(hunt_id.to_string())),
                ("projectId", json!(project_id)),
            ]),
            Some(&select(&["_id", "name"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await
        .map_err(map_db_error)?;
    let name = found
        .rows
        .first()
        .and_then(|row| text_of(row, "name"))
        .unwrap_or_default()
        .to_string();
    Ok((!name.is_empty()).then(|| NamedBy {
        id: hunt_id.to_string(),
        name,
    }))
}

/// The detection a request names, as the person asking reads it: one of this case's, named by
/// its rule or else its title; `None` when it is not there, not this case's, not theirs to read,
/// or cannot be read (`readMatchingDetection`).
async fn read_matching_detection(
    service: &PgService,
    project_id: &str,
    case_id: Uuid,
    detection_id: Uuid,
    props: &InteractionProps,
) -> Option<NamedBy> {
    let found = service
        .find_by(
            table("SecurityDetection").ok()?,
            object([
                ("_id", json!(detection_id.to_string())),
                ("projectId", json!(project_id)),
                ("securityCaseId", json!(case_id.to_string())),
            ]),
            Some(&select(&["_id", "title", "ruleName"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await;
    let found = match found {
        Ok(found) => found,
        Err(error) => {
            tracing::debug!(%detection_id, error = %error, "SecurityCaseEvidence: the detection named to keep events from was not read");
            return None;
        }
    };
    let row = found.rows.first()?;
    let name = text_of(row, "ruleName")
        .filter(|name| !name.trim().is_empty())
        .or_else(|| text_of(row, "title"))
        .unwrap_or_default()
        .trim()
        .to_string();
    (!name.is_empty()).then(|| NamedBy {
        id: detection_id.to_string(),
        name,
    })
}

/// The events a request names, read as the person asking: each by its id, in a window around
/// the times named, of a source their role reads, the one closest to its time kept where an id
/// repeats (`readEvents`).
async fn read_events(
    clickhouse: &ClickHouseClient,
    project_id: &str,
    events: &[EventReference],
    services: &TelemetryServiceFilter,
) -> Result<HashMap<String, Map<String, Value>>, PlatformError> {
    let mut found: HashMap<String, Map<String, Value>> = HashMap::new();
    if services.denies_all() {
        return Ok(found);
    }
    let time_by_uid: HashMap<&str, i64> = events
        .iter()
        .map(|reference| {
            (
                reference.event_uid.as_str(),
                reference.time.timestamp_millis(),
            )
        })
        .collect();
    let (Some(earliest), Some(latest)) = (
        events.iter().map(|reference| reference.time).min(),
        events.iter().map(|reference| reference.time).max(),
    ) else {
        return Ok(found);
    };
    let slack = chrono::Duration::milliseconds(EVENT_TIME_SLACK_MS);
    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_sql(&SNAPSHOT_COLUMNS.join(", "));
    stmt.push_sql(" FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND eventUid IN ");
    stmt.push_param(
        ChParamType::ArrayString,
        ou_db_ch::to_array_text(
            &events
                .iter()
                .map(|reference| reference.event_uid.clone())
                .collect::<Vec<_>>(),
        ),
    );
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(earliest - slack),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(latest + slack),
    );
    services.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY time DESC LIMIT ");
    stmt.push_param(ChParamType::UInt64, (events.len() * 4).to_string());
    let rows = clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|error| {
            tracing::warn!(%error, project_id, "SecurityCaseEvidence: could not read the security events to keep");
            PlatformError::ServiceUnavailable {
                message: "OneUptime could not read security events right now. Try again in a minute."
                    .to_string(),
                retry_after_secs: None,
            }
        })?;
    for row in rows {
        let Value::Object(row) = row else {
            continue;
        };
        let uid = row
            .get("eventUid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (Some(wanted), Some(time)) = (
            time_by_uid.get(uid.as_str()),
            read_instant(row.get("time")).map(|at| at.timestamp_millis()),
        ) else {
            continue;
        };
        if (time - wanted).abs() > EVENT_TIME_SLACK_MS {
            continue;
        }
        let closer = found.get(&uid).is_none_or(|current| {
            read_instant(current.get("time"))
                .map(|at| at.timestamp_millis())
                .is_none_or(|current| (time - wanted).abs() < (current - wanted).abs())
        });
        if closer {
            found.insert(uid, row);
        }
    }
    Ok(found)
}

/// The events a detection kept when it fired, by id, for the ones the events table no longer
/// has: each within a second of the time named, and of a source the person's role reads. Read
/// as OneUptime - no role reads the column itself - and handed on only as the person may read
/// each event (`readEventsTheDetectionKept`).
async fn read_events_the_detection_kept(
    pool: &sqlx::PgPool,
    detection_id: &str,
    events: &[&EventReference],
    services: &TelemetryServiceFilter,
) -> HashMap<String, Map<String, Value>> {
    let mut found: HashMap<String, Map<String, Value>> = HashMap::new();
    let Ok(detection) = Uuid::parse_str(detection_id) else {
        return found;
    };
    if events.is_empty() {
        return found;
    }
    let stored: Option<Value> = sqlx::query_scalar(
        r#"SELECT "matchedEvents" FROM "SecurityDetection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(detection)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let Some(kept) = read_matched_events(stored.as_ref()) else {
        return found;
    };
    for reference in events {
        let wanted = reference.time.timestamp_millis();
        let copy = kept.events.iter().find(|candidate| {
            candidate.get("eventUid").and_then(Value::as_str) == Some(reference.event_uid.as_str())
                && read_instant(candidate.get("time"))
                    .is_some_and(|at| (at.timestamp_millis() - wanted).abs() <= EVENT_TIME_SLACK_MS)
        });
        if let Some(copy) = copy {
            if is_kept_event_readable(copy, services) {
                found.insert(reference.event_uid.clone(), copy.clone());
            }
        }
    }
    found
}

/// Whether the person may read a detection's copy of an event: of a source their role reads
/// (`isKeptEventReadable`).
fn is_kept_event_readable(event: &Map<String, Value>, services: &TelemetryServiceFilter) -> bool {
    let source = event
        .get("sourceId")
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .unwrap_or_default();
    let is_source = |id: &String| id.trim().to_lowercase() == source;
    if !source.is_empty()
        && services
            .excluded_service_ids
            .as_ref()
            .is_some_and(|excluded| excluded.iter().any(is_source))
    {
        return false;
    }
    match services.service_ids.as_ref() {
        Some(allowed) if !allowed.is_empty() => !source.is_empty() && allowed.iter().any(is_source),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_names_each_event_once_by_id_and_time() {
        let references = read_event_references(Some(&json!([
            { "eventUid": " evt-1 ", "time": "2026-12-18T10:00:00.000Z" },
            { "eventUid": "evt-1", "time": "2026-12-18T10:00:05.000Z" },
            { "eventUid": "evt-2", "time": "2026-12-18 10:00:01.250" },
            { "eventUid": "evt-3" },
            { "time": "2026-12-18T10:00:00.000Z" },
            "evt-4",
        ])));
        assert_eq!(
            references
                .iter()
                .map(|reference| reference.event_uid.as_str())
                .collect::<Vec<_>>(),
            ["evt-1", "evt-2"]
        );
        assert_eq!(
            references[1]
                .time
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            "2026-12-18T10:00:01.250Z"
        );
        assert!(read_event_references(Some(&json!("evt-1"))).is_empty());
    }

    #[test]
    fn a_snapshot_keeps_what_was_read_to_its_limits_and_names_the_hunt_and_detection() {
        // More attributes than a snapshot keeps: how the address was known is kept before any.
        let mut attributes: Map<String, Value> = (0..SNAPSHOT_ATTRIBUTES_MAX)
            .map(|n| (format!("attr-{n:03}"), json!(n)))
            .collect();
        attributes.insert("zeta".into(), json!("z"));
        attributes.insert("empty".into(), json!(""));
        attributes.insert(
            "oneuptime.request.forwarded_by".into(),
            json!("198.51.100.200"),
        );
        let row = json!({
            "time": "2026-12-18 10:00:00.123",
            "eventUid": "evt-1",
            "primaryEntityId": "svc-1",
            "message": "x".repeat(5000),
            "targetPort": "443",
            "observables": ["a", "a", "b", 7],
            "attributes": attributes,
        });
        let hunt = NamedBy {
            id: "h-1".into(),
            name: "Encoded PowerShell".into(),
        };
        let detection = NamedBy {
            id: "d-1".into(),
            name: "Brute force".into(),
        };
        let snapshot = build_event_snapshot(
            row.as_object().unwrap_or(&Map::new()),
            Some(&hunt),
            Some(&detection),
        );
        assert_eq!(snapshot["time"], "2026-12-18T10:00:00.123Z");
        assert_eq!(snapshot["sourceId"], "svc-1");
        assert_eq!(snapshot["message"].as_str().map(str::len), Some(4000));
        assert_eq!(snapshot["targetPort"], 443);
        assert_eq!(snapshot["observables"], json!(["a", "b", "7"]));
        let kept = snapshot["attributes"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(kept.len(), SNAPSHOT_ATTRIBUTES_MAX);
        assert_eq!(kept["oneuptime.request.forwarded_by"], "198.51.100.200");
        assert_eq!(kept["attr-000"], "0");
        // The rest by name: the last of them, and what is empty, are left out.
        assert!(!kept.contains_key("zeta"));
        assert!(!kept.contains_key("attr-099"));
        assert!(!kept.contains_key("empty"));
        assert_eq!(
            snapshot["hunt"],
            json!({ "id": "h-1", "name": "Encoded PowerShell" })
        );
        assert_eq!(
            snapshot["detection"],
            json!({ "id": "d-1", "name": "Brute force" })
        );
        let without = build_event_snapshot(&Map::new(), None, None);
        assert_eq!(without["hunt"], Value::Null);
        assert!(!without.contains_key("detection"));
        assert_eq!(without["targetPort"], Value::Null);
    }

    #[test]
    fn a_kept_event_is_called_by_its_message_else_its_class_and_activity() {
        let named = |message: &str, class: &str, activity: &str| {
            let snapshot =
                json!({ "message": message, "className": class, "activityName": activity });
            event_evidence_name(snapshot.as_object().unwrap_or(&Map::new()))
        };
        assert_eq!(
            named("  Failed sign-in ", "Authentication", "Logon"),
            "Failed sign-in"
        );
        assert_eq!(
            named("", "Authentication", "Logon"),
            "Authentication: Logon"
        );
        assert_eq!(named("", "", ""), "Security event");
        let long = named(&"y".repeat(600), "", "");
        assert_eq!(long.chars().count(), 500);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn the_timeline_says_how_many_were_kept_and_by_what() {
        assert_eq!(
            events_added_markdown(2, Some("Encoded PowerShell"), None),
            "🔖 Kept 2 security events found by the hunt **Encoded PowerShell** as evidence."
        );
        assert_eq!(
            events_added_markdown(1, None, Some("Encoded PowerShell command")),
            "🔖 Kept 1 security event matched by **Encoded PowerShell command** as evidence."
        );
        assert_eq!(
            events_added_markdown(3, None, None),
            "🔖 Kept 3 security events as evidence."
        );
    }

    #[test]
    fn a_copy_is_handed_on_only_from_a_source_the_role_reads() {
        let copy = json!({ "sourceId": "SVC-1" });
        let copy = copy.as_object().cloned().unwrap_or_default();
        let every = TelemetryServiceFilter::default();
        assert!(is_kept_event_readable(&copy, &every));
        let some = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-1".to_string()]),
            excluded_service_ids: None,
        };
        assert!(is_kept_event_readable(&copy, &some));
        let other = TelemetryServiceFilter {
            service_ids: Some(vec!["svc-2".to_string()]),
            excluded_service_ids: None,
        };
        assert!(!is_kept_event_readable(&copy, &other));
        let blocked = TelemetryServiceFilter {
            service_ids: None,
            excluded_service_ids: Some(vec!["svc-1".to_string()]),
        };
        assert!(!is_kept_event_readable(&copy, &blocked));
    }
}
