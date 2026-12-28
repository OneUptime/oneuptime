//! A security case's Story: what happened, in order, across OneUptime
//! (`POST /api/security-case-context/story`).
//!
//! 1:1 port of Node's `Utils/SecurityCase/SecurityCaseStoryItems.ts` and
//! `Server/Utils/SecurityCase/Context/SecurityCaseStory.ts`.

use super::{
    col_str, cut_text, date_of, first_line, get_request_outcome_rank, id_of, int_of_val, iso,
    object, read_security_case_context_scope, select, table, text_of_val, SecurityCaseContextScope,
    SourceTracker, CONTEXT_READ_TIMEOUT_SECS, SECURITY_FINDING_CLASS_UIDS,
};
use crate::security_case_connections::connections::{
    alert_relation, connections_for_case, has_recent_changes, incident_relation,
    related_ids_from_row, FactRelation, SecurityConnectedResourceJson, MAX_CHANGES_READ,
};
use crate::security_case_connections::match_rules::{
    get_observable_search_values, SECURITY_CONNECTION_MAX_ENTITIES,
};
use crate::security_case_connections::{
    parse_clickhouse_date, read_cloud_change_title_facts, read_cloud_health_title_facts,
    CloudChangeTitleFacts, CloudHealthTitleFacts, SecurityConnectionKind,
};
use crate::security_event_scope::push_event_filter;
use crate::telemetry_reads::service_filter_of;
use chrono::{DateTime, Utc};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Maximum items returned in a story (`SECURITY_CASE_STORY_MAX_ITEMS`).
pub const SECURITY_CASE_STORY_MAX_ITEMS: usize = 300;
/// Maximum security events read before grouping into runs (`SECURITY_CASE_STORY_MAX_EVENTS`).
pub const SECURITY_CASE_STORY_MAX_EVENTS: usize = 500;
/// Maximum detections read (`SECURITY_CASE_STORY_MAX_DETECTIONS`).
pub const SECURITY_CASE_STORY_MAX_DETECTIONS: usize = 100;
/// Maximum exceptions listed (`SECURITY_CASE_STORY_MAX_EXCEPTIONS`).
pub const SECURITY_CASE_STORY_MAX_EXCEPTIONS: usize = 50;
/// Maximum changes listed (`SECURITY_CASE_STORY_MAX_CHANGES`).
pub const SECURITY_CASE_STORY_MAX_CHANGES: usize = 100;
/// Maximum incidents per record kind (`SECURITY_CASE_STORY_MAX_INCIDENTS`).
pub const SECURITY_CASE_STORY_MAX_INCIDENTS: usize = 50;
/// Maximum alerts per record kind (`SECURITY_CASE_STORY_MAX_ALERTS`).
pub const SECURITY_CASE_STORY_MAX_ALERTS: usize = 50;
/// Maximum playbook runs (`SECURITY_CASE_STORY_MAX_PLAYBOOK_RUNS`).
pub const SECURITY_CASE_STORY_MAX_PLAYBOOK_RUNS: usize = 50;
/// Maximum notes (`SECURITY_CASE_STORY_MAX_NOTES`).
pub const SECURITY_CASE_STORY_MAX_NOTES: usize = 50;
/// Maximum minutes between alike events grouped in one run (`SECURITY_CASE_STORY_RUN_GAP_IN_MINUTES`).
pub const SECURITY_CASE_STORY_RUN_GAP_IN_MINUTES: i64 = 30;
/// Maximum text length of a story item's title/detail (`SECURITY_CASE_STORY_MAX_TEXT_LENGTH`).
pub const SECURITY_CASE_STORY_MAX_TEXT_LENGTH: usize = 300;
/// Maximum length of `targetResource` selected from ClickHouse (`STORY_EVENT_TARGET_LENGTH`).
const STORY_EVENT_TARGET_LENGTH: usize = 500;

const ATTR_ATTACK_KIND: &str = "web.attack.kind";
const ATTR_EXCEPTION_FINGERPRINT: &str = "oneuptime.exception.fingerprint";
const ATTR_EXCEPTION_TYPE: &str = "oneuptime.exception.type";
const ATTR_EXCEPTION_MESSAGE: &str = "oneuptime.exception.message";
const VERSION_FIELD_KEYS: &[&str] = &["service.version", "version", "release", "app.version"];

/// Kind of item on a case's Story timeline (`SecurityCaseStoryItemKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityCaseStoryItemKind {
    /// Case opened.
    CaseOpened,
    /// Detection fired.
    Detection,
    /// Security event or run of alike events.
    Events,
    /// Exception thrown by a request behind the events.
    Exception,
    /// Deploy/rollout/change on a connected record.
    Change,
    /// Incident on a connected record or declared from case.
    Incident,
    /// Alert on a connected record.
    Alert,
    /// Playbook run on the case.
    PlaybookRun,
    /// Note written on the case.
    Note,
    /// Case acknowledged, contained, or closed.
    Milestone,
}

impl SecurityCaseStoryItemKind {
    const fn keep_order(self) -> usize {
        match self {
            Self::CaseOpened => 0,
            Self::Milestone => 1,
            Self::Detection => 2,
            Self::Incident => 3,
            Self::Exception => 4,
            Self::Events => 5,
            Self::Alert => 6,
            Self::Change => 7,
            Self::PlaybookRun => 8,
            Self::Note => 9,
        }
    }

    const fn same_time_order(self) -> usize {
        match self {
            Self::Change => 0,
            Self::Events => 1,
            Self::Exception => 2,
            Self::Detection => 3,
            Self::CaseOpened => 4,
            Self::Incident => 5,
            Self::Alert => 6,
            Self::PlaybookRun => 7,
            Self::Note => 8,
            Self::Milestone => 9,
        }
    }

    const fn source(self) -> Option<SecurityCaseStorySource> {
        match self {
            Self::Detection => Some(SecurityCaseStorySource::Detections),
            Self::Events => Some(SecurityCaseStorySource::Events),
            Self::Exception => Some(SecurityCaseStorySource::Exceptions),
            Self::Change => Some(SecurityCaseStorySource::Changes),
            Self::Incident => Some(SecurityCaseStorySource::Incidents),
            Self::Alert => Some(SecurityCaseStorySource::Alerts),
            Self::PlaybookRun => Some(SecurityCaseStorySource::PlaybookRuns),
            Self::Note => Some(SecurityCaseStorySource::Notes),
            Self::CaseOpened | Self::Milestone => None,
        }
    }
}

/// Case milestone (`SecurityCaseStoryMilestone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityCaseStoryMilestone {
    /// Acknowledged.
    Acknowledged,
    /// Contained.
    Contained,
    /// Closed.
    Closed,
}

impl SecurityCaseStoryMilestone {
    const fn key_suffix(self) -> &'static str {
        match self {
            Self::Acknowledged => "acknowledged",
            Self::Contained => "contained",
            Self::Closed => "closed",
        }
    }
}

/// Sources tracked in a story response (`SecurityCaseStorySource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SecurityCaseStorySource {
    /// Detections.
    Detections,
    /// Security events.
    Events,
    /// Exceptions.
    Exceptions,
    /// Changes.
    Changes,
    /// Incidents.
    Incidents,
    /// Alerts.
    Alerts,
    /// Playbook runs.
    PlaybookRuns,
    /// Case notes.
    Notes,
}

impl SecurityCaseStorySource {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Detections => "Detections",
            Self::Events => "Events",
            Self::Exceptions => "Exceptions",
            Self::Changes => "Changes",
            Self::Incidents => "Incidents",
            Self::Alerts => "Alerts",
            Self::PlaybookRuns => "PlaybookRuns",
            Self::Notes => "Notes",
        }
    }
}

/// Linked resource inside `SecurityCaseStoryLinksJson`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityCaseStoryResourceLink {
    /// Resource kind.
    pub kind: SecurityConnectionKind,
    /// Resource UUID.
    pub id: String,
    /// Resource display name.
    pub name: String,
}

/// Deep-link IDs on a story item (`SecurityCaseStoryLinksJson`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseStoryLinksJson {
    /// Detection ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detection_id: Option<String>,
    /// Event UID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_uid: Option<String>,
    /// Trace ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Span ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    /// Session ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// TelemetryException ID (when caller can read exceptions).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception_id: Option<String>,
    /// Occurrence fingerprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception_fingerprint: Option<String>,
    /// Incident ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incident_id: Option<String>,
    /// Alert ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_id: Option<String>,
    /// Playbook run ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playbook_run_id: Option<String>,
    /// Linked OneUptime record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<SecurityCaseStoryResourceLink>,
    /// Observable value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observable: Option<String>,
}

/// One timeline item in a case's Story (`SecurityCaseStoryItemJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseStoryItemJson {
    /// Stable unique key.
    pub key: String,
    /// Item kind.
    pub kind: SecurityCaseStoryItemKind,
    /// Start ISO timestamp.
    pub time: String,
    /// End ISO timestamp (for multi-event runs or repeated detections).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    /// Plain-text title.
    pub title: String,
    /// Secondary detail text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Severity name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity_name: Option<String>,
    /// Request outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_outcome: Option<String>,
    /// Outcome counts for an event run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcomes: Option<BTreeMap<String, u64>>,
    /// Event/firing/exception count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// OCSF class name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    /// State/status name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_name: Option<String>,
    /// State color hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_color: Option<String>,
    /// Incident/alert number (`INC-42`, `#7`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// Actor name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    /// Milestone kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<SecurityCaseStoryMilestone>,
    /// Cloud change title facts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_change: Option<CloudChangeTitleFacts>,
    /// Cloud health title facts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_health: Option<CloudHealthTitleFacts>,
    /// Deep links.
    pub links: SecurityCaseStoryLinksJson,
}

/// Full response of `POST /api/security-case-context/story` (`SecurityCaseStoryJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseStoryJson {
    /// Window start ISO.
    pub window_start: String,
    /// Window end ISO.
    pub window_end: String,
    /// Timeline items, oldest first.
    pub items: Vec<SecurityCaseStoryItemJson>,
    /// Sources truncated by row or item caps.
    pub truncated_sources: Vec<SecurityCaseStorySource>,
    /// Sources caller cannot read.
    pub unreadable_sources: Vec<SecurityCaseStorySource>,
    /// Sources that failed to read.
    pub failed_sources: Vec<SecurityCaseStorySource>,
}

/// One security event row as read for the Story (`StoryEventRow`).
#[derive(Debug, Clone)]
pub struct StoryEventRow {
    /// Timestamp.
    pub time: DateTime<Utc>,
    /// Event UID.
    pub event_uid: String,
    /// OCSF class name.
    pub class_name: String,
    /// Message.
    pub message: String,
    /// Severity name.
    pub severity_name: String,
    /// Severity ID.
    pub severity_id: i64,
    /// Principal user.
    pub principal_user: String,
    /// Principal host.
    pub principal_host: String,
    /// Principal IP.
    pub principal_ip: String,
    /// Target resource (truncated to 500 chars).
    pub target_resource: String,
    /// Request outcome.
    pub request_outcome: String,
    /// Trace ID.
    pub trace_id: String,
    /// Span ID.
    pub span_id: String,
    /// Session ID.
    pub session_id: String,
    /// `web.attack.kind` attribute.
    pub attack_kind: String,
    /// `oneuptime.exception.fingerprint` attribute.
    pub exception_fingerprint: String,
    /// `oneuptime.exception.type` attribute.
    pub exception_type: String,
    /// `oneuptime.exception.message` attribute.
    pub exception_message: String,
}

fn read_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Parses a ClickHouse row into a `StoryEventRow` (`readStoryEventRow`).
pub fn read_story_event_row(row: &Value) -> Option<StoryEventRow> {
    let obj = row.as_object()?;
    let time = parse_clickhouse_date(obj.get("time"))?;
    let attrs = obj
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some(StoryEventRow {
        time,
        event_uid: read_str(obj.get("eventUid")),
        class_name: read_str(obj.get("className")),
        message: read_str(obj.get("message")),
        severity_name: read_str(obj.get("severityName")),
        severity_id: int_of_val(obj.get("severityId")).unwrap_or(0),
        principal_user: read_str(obj.get("principalUser")),
        principal_host: read_str(obj.get("principalHost")),
        principal_ip: read_str(obj.get("principalIp")),
        target_resource: read_str(obj.get("targetResource")),
        request_outcome: read_str(obj.get("requestOutcome")),
        trace_id: read_str(obj.get("traceId")),
        span_id: read_str(obj.get("spanId")),
        session_id: read_str(obj.get("sessionId")),
        attack_kind: read_str(attrs.get(ATTR_ATTACK_KIND)),
        exception_fingerprint: read_str(attrs.get(ATTR_EXCEPTION_FINGERPRINT)),
        exception_type: read_str(attrs.get(ATTR_EXCEPTION_TYPE)),
        exception_message: read_str(attrs.get(ATTR_EXCEPTION_MESSAGE)),
    })
}

fn story_event_principal(row: &StoryEventRow) -> &str {
    if !row.principal_ip.is_empty() {
        &row.principal_ip
    } else if !row.principal_user.is_empty() {
        &row.principal_user
    } else if !row.principal_host.is_empty() {
        &row.principal_host
    } else {
        ""
    }
}

fn story_event_run_key(row: &StoryEventRow) -> String {
    format!(
        "{}\0{}\0{}",
        row.class_name.to_lowercase(),
        story_event_principal(row).to_lowercase(),
        row.attack_kind.to_lowercase()
    )
}

fn is_more_telling(candidate: &StoryEventRow, current: &StoryEventRow) -> bool {
    let c_rank = get_request_outcome_rank(Some(&candidate.request_outcome));
    let cur_rank = get_request_outcome_rank(Some(&current.request_outcome));
    if c_rank != cur_rank {
        return c_rank > cur_rank;
    }
    if candidate.severity_id != current.severity_id {
        return candidate.severity_id > current.severity_id;
    }
    candidate.time < current.time
}

/// Groups alike events within `gap_minutes` into runs (`runStoryEvents`).
pub fn run_story_events(
    rows: &[StoryEventRow],
    gap_minutes: i64,
) -> Vec<SecurityCaseStoryItemJson> {
    struct EventRun<'a> {
        rows: Vec<&'a StoryEventRow>,
        lead: &'a StoryEventRow,
    }

    let gap_ms = gap_minutes.max(0) * 60 * 1000;
    let mut sorted: Vec<&StoryEventRow> = rows.iter().collect();
    sorted.sort_by_key(|r| r.time);

    let mut runs: Vec<EventRun<'_>> = Vec::new();
    let mut open_idx: HashMap<String, usize> = HashMap::new();

    for row in sorted {
        let key = story_event_run_key(row);
        if let Some(&idx) = open_idx.get(&key) {
            if let Some(last) = runs[idx].rows.last() {
                if row.time.timestamp_millis() - last.time.timestamp_millis() <= gap_ms {
                    runs[idx].rows.push(row);
                    if is_more_telling(row, runs[idx].lead) {
                        runs[idx].lead = row;
                    }
                    continue;
                }
            }
        }
        let idx = runs.len();
        runs.push(EventRun {
            rows: vec![row],
            lead: row,
        });
        open_idx.insert(key, idx);
    }

    runs.into_iter()
        .enumerate()
        .map(|(index, run)| {
            let first = run.rows[0];
            let last = run.rows[run.rows.len() - 1];
            let lead = run.lead;
            let is_run = run.rows.len() > 1;
            let title_src = if !lead.message.is_empty() {
                lead.message.as_str()
            } else if !lead.class_name.is_empty() {
                lead.class_name.as_str()
            } else {
                "Security event"
            };
            let title = cut_text(title_src, SECURITY_CASE_STORY_MAX_TEXT_LENGTH);
            let principal = story_event_principal(lead);
            let outcomes = is_run.then(|| {
                let mut map = BTreeMap::new();
                for r in &run.rows {
                    *map.entry(r.request_outcome.clone()).or_insert(0) += 1;
                }
                map
            });
            let first_id = if !first.event_uid.is_empty() {
                first.event_uid.clone()
            } else {
                iso(first.time)
            };
            SecurityCaseStoryItemJson {
                key: format!("events:{first_id}:{index}"),
                kind: SecurityCaseStoryItemKind::Events,
                time: iso(first.time),
                end_time: is_run.then(|| iso(last.time)),
                detail: (!lead.target_resource.is_empty() && lead.target_resource != title)
                    .then(|| cut_text(&lead.target_resource, SECURITY_CASE_STORY_MAX_TEXT_LENGTH)),
                title,
                severity_name: (!lead.severity_name.is_empty()).then(|| lead.severity_name.clone()),
                request_outcome: (!lead.request_outcome.is_empty())
                    .then(|| lead.request_outcome.clone()),
                outcomes,
                count: Some(u64::try_from(run.rows.len()).unwrap_or(1)),
                class_name: (!lead.class_name.is_empty()).then(|| lead.class_name.clone()),
                state_name: None,
                state_color: None,
                number: None,
                actor_name: None,
                milestone: None,
                cloud_change: None,
                cloud_health: None,
                links: SecurityCaseStoryLinksJson {
                    event_uid: (!lead.event_uid.is_empty()).then(|| lead.event_uid.clone()),
                    trace_id: (!lead.trace_id.is_empty()).then(|| lead.trace_id.clone()),
                    span_id: (!lead.span_id.is_empty()).then(|| lead.span_id.clone()),
                    session_id: (!lead.session_id.is_empty()).then(|| lead.session_id.clone()),
                    observable: (!principal.is_empty()).then(|| principal.to_string()),
                    ..SecurityCaseStoryLinksJson::default()
                },
            }
        })
        .collect()
}

/// Builds one item per distinct exception fingerprint seen in events (`buildStoryExceptionItems`).
pub fn build_story_exception_items(rows: &[StoryEventRow]) -> Vec<SecurityCaseStoryItemJson> {
    let mut sorted: Vec<&StoryEventRow> = rows.iter().collect();
    sorted.sort_by_key(|r| r.time);

    let mut order: Vec<String> = Vec::new();
    let mut seen: HashMap<String, (&StoryEventRow, u64)> = HashMap::new();
    for row in sorted {
        if row.exception_fingerprint.is_empty() {
            continue;
        }
        if let Some(entry) = seen.get_mut(&row.exception_fingerprint) {
            entry.1 += 1;
        } else {
            order.push(row.exception_fingerprint.clone());
            seen.insert(row.exception_fingerprint.clone(), (row, 1));
        }
    }

    order
        .into_iter()
        .filter_map(|fp| {
            let (first, count) = seen.remove(&fp)?;
            let title_src = if !first.exception_type.is_empty() {
                first.exception_type.as_str()
            } else {
                "Exception"
            };
            Some(SecurityCaseStoryItemJson {
                key: format!("exception:{fp}"),
                kind: SecurityCaseStoryItemKind::Exception,
                time: iso(first.time),
                end_time: None,
                title: cut_text(title_src, SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
                detail: (!first.exception_message.is_empty()).then(|| {
                    cut_text(
                        &first.exception_message,
                        SECURITY_CASE_STORY_MAX_TEXT_LENGTH,
                    )
                }),
                severity_name: None,
                request_outcome: None,
                outcomes: None,
                count: Some(count),
                class_name: None,
                state_name: None,
                state_color: None,
                number: None,
                actor_name: None,
                milestone: None,
                cloud_change: None,
                cloud_health: None,
                links: SecurityCaseStoryLinksJson {
                    exception_fingerprint: Some(fp),
                    trace_id: (!first.trace_id.is_empty()).then(|| first.trace_id.clone()),
                    span_id: (!first.span_id.is_empty()).then(|| first.span_id.clone()),
                    session_id: (!first.session_id.is_empty()).then(|| first.session_id.clone()),
                    ..SecurityCaseStoryLinksJson::default()
                },
            })
        })
        .collect()
}

fn item_time_ms(item: &SecurityCaseStoryItemJson) -> i64 {
    DateTime::parse_from_rfc3339(&item.time)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn item_weight(item: &SecurityCaseStoryItemJson) -> i64 {
    i64::from(get_request_outcome_rank(item.request_outcome.as_deref())) * 1000
        + i64::try_from(item.count.unwrap_or(1)).unwrap_or(1)
}

fn compare_story_items(
    a: &SecurityCaseStoryItemJson,
    b: &SecurityCaseStoryItemJson,
) -> std::cmp::Ordering {
    item_time_ms(a)
        .cmp(&item_time_ms(b))
        .then_with(|| a.kind.same_time_order().cmp(&b.kind.same_time_order()))
        .then_with(|| a.key.cmp(&b.key))
}

/// Deduplicates, bounds to `max` (keeping most telling kinds first), and sorts oldest first
/// (`mergeStoryItems`).
pub fn merge_story_items(
    items: Vec<SecurityCaseStoryItemJson>,
    max: usize,
) -> (Vec<SecurityCaseStoryItemJson>, bool) {
    let mut unique: Vec<SecurityCaseStoryItemJson> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        if seen.insert(item.key.clone()) {
            unique.push(item);
        }
    }
    let is_truncated = unique.len() > max;
    if is_truncated {
        unique.sort_by(|a, b| {
            a.kind
                .keep_order()
                .cmp(&b.kind.keep_order())
                .then_with(|| item_weight(b).cmp(&item_weight(a)))
                .then_with(|| compare_story_items(a, b))
        });
        unique.truncate(max);
    }
    unique.sort_by(compare_story_items);
    (unique, is_truncated)
}

fn playbook_run_status_color(status: &str) -> &'static str {
    match status {
        "Succeeded" => "#2ab57d",
        "Failed" => "#fd625e",
        "Waiting for Approval" => "#ffbf53",
        "Running" | "Queued" | "Waiting for OneUptime AI" => "#3686be",
        _ => "#6b7280",
    }
}

/// Builds `SecurityCaseStoryJson` for a case as the caller (`SecurityCaseStory.build`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case itself fails or is refused.
pub async fn build_case_story(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityCaseStoryJson>, DbError> {
    let Some(scope) =
        read_security_case_context_scope(service, project_id, security_case_id, props, now).await?
    else {
        return Ok(None);
    };

    let mut tracker = SourceTracker::<SecurityCaseStorySource>::new("Security case story");

    let (det_res, events_res, conn_res, runs_res, notes_res) = tokio::join!(
        read_detections(service, project_id, security_case_id, props),
        read_events(pool, clickhouse, project_id, &scope, props),
        connections_for_case(
            pool,
            service,
            clickhouse,
            project_id,
            security_case_id,
            props,
            now
        ),
        read_playbook_runs(service, project_id, security_case_id, props),
        read_notes(service, project_id, security_case_id, props),
    );

    let detections = tracker
        .record_db(SecurityCaseStorySource::Detections, det_res)
        .map(|rows| {
            tracker.bound(
                SecurityCaseStorySource::Detections,
                rows,
                SECURITY_CASE_STORY_MAX_DETECTIONS,
            )
        });
    let event_rows = tracker
        .record_analytics(SecurityCaseStorySource::Events, events_res)
        .map(|rows| {
            tracker.bound(
                SecurityCaseStorySource::Events,
                rows,
                SECURITY_CASE_STORY_MAX_EVENTS,
            )
        });
    let connections = match conn_res {
        Ok(c) => c,
        Err(_) => {
            tracker.mark_failed(SecurityCaseStorySource::Changes);
            tracker.mark_failed(SecurityCaseStorySource::Incidents);
            tracker.mark_failed(SecurityCaseStorySource::Alerts);
            None
        }
    };
    let runs = tracker
        .record_db(SecurityCaseStorySource::PlaybookRuns, runs_res)
        .map(|rows| {
            tracker.bound(
                SecurityCaseStorySource::PlaybookRuns,
                rows,
                SECURITY_CASE_STORY_MAX_PLAYBOOK_RUNS,
            )
        });
    let notes = tracker
        .record_db(SecurityCaseStorySource::Notes, notes_res)
        .map(|rows| {
            tracker.bound(
                SecurityCaseStorySource::Notes,
                rows,
                SECURITY_CASE_STORY_MAX_NOTES,
            )
        });

    let resources = connections
        .as_ref()
        .map(|c| c.resources.clone())
        .unwrap_or_default();
    let has_connections = connections.is_some();
    let event_slice = event_rows.as_deref().unwrap_or(&[]);

    let (changes_res, incidents_res, alerts_res, exc_ids_res) = tokio::join!(
        async {
            if has_connections {
                Some(read_changes(pool, clickhouse, project_id, &scope, &resources, props).await)
            } else {
                None
            }
        },
        async {
            if has_connections {
                Some(read_incidents(service, project_id, &scope, &resources, props).await)
            } else {
                None
            }
        },
        async {
            if has_connections {
                Some(read_alerts(service, project_id, &scope, &resources, props).await)
            } else {
                None
            }
        },
        read_exception_ids(pool, service, project_id, event_slice, props),
    );

    let changes =
        changes_res.and_then(|res| tracker.record_analytics(SecurityCaseStorySource::Changes, res));
    let incidents = incidents_res
        .and_then(|res| tracker.record_db(SecurityCaseStorySource::Incidents, res))
        .map(|(items, truncated)| {
            if truncated {
                tracker.mark_truncated(SecurityCaseStorySource::Incidents);
            }
            items
        });
    let alerts = alerts_res
        .and_then(|res| tracker.record_db(SecurityCaseStorySource::Alerts, res))
        .map(|(items, truncated)| {
            if truncated {
                tracker.mark_truncated(SecurityCaseStorySource::Alerts);
            }
            items
        });
    let exception_ids = tracker.record_db(SecurityCaseStorySource::Exceptions, exc_ids_res);

    let mut all_items: Vec<SecurityCaseStoryItemJson> = Vec::new();
    all_items.extend(milestone_items(&scope));
    for det in detections.unwrap_or_default() {
        all_items.push(to_detection_item(&det));
    }
    all_items.extend(run_story_events(
        event_slice,
        SECURITY_CASE_STORY_RUN_GAP_IN_MINUTES,
    ));
    for mut exc in build_story_exception_items(event_slice)
        .into_iter()
        .take(SECURITY_CASE_STORY_MAX_EXCEPTIONS)
    {
        if let Some(fp) = &exc.links.exception_fingerprint {
            if let Some(eid) = exception_ids.as_ref().and_then(|m| m.get(fp)) {
                exc.links.exception_id = Some(eid.clone());
            }
        }
        all_items.push(exc);
    }
    all_items.extend(changes.unwrap_or_default());
    all_items.extend(incidents.unwrap_or_default());
    all_items.extend(alerts.unwrap_or_default());
    for run in runs.unwrap_or_default() {
        all_items.push(to_playbook_run_item(&run));
    }
    for note in notes.unwrap_or_default() {
        all_items.push(to_note_item(&note));
    }

    let original_kinds: Vec<(String, SecurityCaseStoryItemKind)> =
        all_items.iter().map(|i| (i.key.clone(), i.kind)).collect();
    let (merged, is_truncated) = merge_story_items(all_items, SECURITY_CASE_STORY_MAX_ITEMS);
    if is_truncated {
        let kept_keys: HashSet<&str> = merged.iter().map(|i| i.key.as_str()).collect();
        for (key, kind) in original_kinds {
            if !kept_keys.contains(key.as_str()) {
                if let Some(src) = kind.source() {
                    tracker.mark_truncated(src);
                }
            }
        }
    }

    Ok(Some(SecurityCaseStoryJson {
        window_start: iso(scope.window.start),
        window_end: iso(scope.window.end),
        items: merged,
        truncated_sources: tracker.truncated_sorted(SecurityCaseStorySource::as_str),
        unreadable_sources: tracker.unreadable_sorted(SecurityCaseStorySource::as_str),
        failed_sources: tracker.failed_sorted(SecurityCaseStorySource::as_str),
    }))
}

fn milestone_items(scope: &SecurityCaseContextScope) -> Vec<SecurityCaseStoryItemJson> {
    let mut items = Vec::new();
    if let Some(opened) = date_of(&scope.security_case, "createdAt") {
        items.push(SecurityCaseStoryItemJson {
            key: "case:opened".to_string(),
            kind: SecurityCaseStoryItemKind::CaseOpened,
            time: iso(opened),
            end_time: None,
            title: String::new(),
            detail: None,
            severity_name: None,
            request_outcome: None,
            outcomes: None,
            count: None,
            class_name: None,
            state_name: None,
            state_color: None,
            number: None,
            actor_name: None,
            milestone: None,
            cloud_change: None,
            cloud_health: None,
            links: SecurityCaseStoryLinksJson::default(),
        });
    }
    for (milestone, col) in [
        (SecurityCaseStoryMilestone::Acknowledged, "acknowledgedAt"),
        (SecurityCaseStoryMilestone::Contained, "containedAt"),
        (SecurityCaseStoryMilestone::Closed, "closedAt"),
    ] {
        if let Some(dt) = date_of(&scope.security_case, col) {
            items.push(SecurityCaseStoryItemJson {
                key: format!("case:{}", milestone.key_suffix()),
                kind: SecurityCaseStoryItemKind::Milestone,
                time: iso(dt),
                end_time: None,
                title: String::new(),
                detail: None,
                severity_name: None,
                request_outcome: None,
                outcomes: None,
                count: None,
                class_name: None,
                state_name: None,
                state_color: None,
                number: None,
                actor_name: None,
                milestone: Some(milestone),
                cloud_change: None,
                cloud_health: None,
                links: SecurityCaseStoryLinksJson::default(),
            });
        }
    }
    items
}

fn to_detection_item(det: &PgRow) -> SecurityCaseStoryItemJson {
    let id = id_of(det, "_id").unwrap_or_default();
    let first = date_of(det, "firstSeenAt")
        .or_else(|| date_of(det, "createdAt"))
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap_or_else(Utc::now));
    let last = date_of(det, "lastSeenAt");
    let title_src = {
        let t = col_str(det, "title");
        if !t.is_empty() {
            t
        } else {
            col_str(det, "ruleName")
        }
    };
    let event_uid = col_str(det, "eventUid");
    let group_val = col_str(det, "groupValue");
    let severity = col_str(det, "severity");
    let fire_count =
        u64::try_from(int_of_val(det.get("fireCount")).unwrap_or(1).max(1)).unwrap_or(1);

    SecurityCaseStoryItemJson {
        key: format!("detection:{id}"),
        kind: SecurityCaseStoryItemKind::Detection,
        time: iso(first),
        end_time: last.filter(|l| *l > first).map(iso),
        title: cut_text(&title_src, SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
        detail: (!group_val.is_empty())
            .then(|| cut_text(&group_val, SECURITY_CASE_STORY_MAX_TEXT_LENGTH)),
        severity_name: (!severity.is_empty()).then_some(severity),
        request_outcome: None,
        outcomes: None,
        count: Some(fire_count),
        class_name: None,
        state_name: None,
        state_color: None,
        number: None,
        actor_name: None,
        milestone: None,
        cloud_change: None,
        cloud_health: None,
        links: SecurityCaseStoryLinksJson {
            detection_id: Some(id),
            event_uid: (!event_uid.is_empty()).then_some(event_uid),
            observable: (!group_val.is_empty()).then_some(group_val),
            ..SecurityCaseStoryLinksJson::default()
        },
    }
}

fn to_playbook_run_item(run: &PgRow) -> SecurityCaseStoryItemJson {
    let id = id_of(run, "_id").unwrap_or_default();
    let time = date_of(run, "createdAt")
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap_or_else(Utc::now));
    let status = col_str(run, "status");
    let actor = text_of_val(run.get("triggeredByUser").and_then(|u| u.get("name")))
        .filter(|s| !s.is_empty())
        .or_else(|| text_of_val(run.get("triggeredByUser").and_then(|u| u.get("email"))))
        .filter(|s| !s.is_empty());

    SecurityCaseStoryItemJson {
        key: format!("run:{id}"),
        kind: SecurityCaseStoryItemKind::PlaybookRun,
        time: iso(time),
        end_time: None,
        title: cut_text(
            &col_str(run, "playbookName"),
            SECURITY_CASE_STORY_MAX_TEXT_LENGTH,
        ),
        detail: None,
        severity_name: None,
        request_outcome: None,
        outcomes: None,
        count: None,
        class_name: None,
        state_color: (!status.is_empty()).then(|| playbook_run_status_color(&status).to_string()),
        state_name: (!status.is_empty()).then_some(status),
        number: None,
        actor_name: actor,
        milestone: None,
        cloud_change: None,
        cloud_health: None,
        links: SecurityCaseStoryLinksJson {
            playbook_run_id: Some(id),
            ..SecurityCaseStoryLinksJson::default()
        },
    }
}

fn to_note_item(note: &PgRow) -> SecurityCaseStoryItemJson {
    let id = id_of(note, "_id").unwrap_or_default();
    let time = date_of(note, "createdAt")
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap_or_else(Utc::now));
    let actor = text_of_val(note.get("createdByUser").and_then(|u| u.get("name")))
        .filter(|s| !s.is_empty())
        .or_else(|| text_of_val(note.get("createdByUser").and_then(|u| u.get("email"))))
        .filter(|s| !s.is_empty());

    SecurityCaseStoryItemJson {
        key: format!("note:{id}"),
        kind: SecurityCaseStoryItemKind::Note,
        time: iso(time),
        end_time: None,
        title: first_line(&col_str(note, "note"), SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
        detail: None,
        severity_name: None,
        request_outcome: None,
        outcomes: None,
        count: None,
        class_name: None,
        state_name: None,
        state_color: None,
        number: None,
        actor_name: actor,
        milestone: None,
        cloud_change: None,
        cloud_health: None,
        links: SecurityCaseStoryLinksJson::default(),
    }
}

async fn read_detections(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let tbl = table("SecurityDetection")?;
    let limit = u32::try_from(SECURITY_CASE_STORY_MAX_DETECTIONS + 1).unwrap_or(101);
    service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("securityCaseId", json!(security_case_id.to_string())),
            ]),
            Some(&select(&[
                "_id",
                "title",
                "severity",
                "ruleName",
                "groupValue",
                "eventCount",
                "fireCount",
                "firstSeenAt",
                "lastSeenAt",
                "eventUid",
                "createdAt",
            ])),
            Some(&object([("firstSeenAt", json!("ASC"))])),
            0,
            limit,
            props,
            false,
        )
        .await
        .map(|f| f.rows)
}

async fn read_events(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    scope: &SecurityCaseContextScope,
    props: &InteractionProps,
) -> Result<Vec<StoryEventRow>, AnalyticsApiError> {
    let raw_values: Vec<String> = scope.entities.iter().map(|e| e.value.clone()).collect();
    let values = get_observable_search_values(&raw_values, SECURITY_CONNECTION_MAX_ENTITIES);
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let filter = service_filter_of(Some(pool), props, "SecurityEventItemV1", None).await?;
    let attr_keys = vec![
        ATTR_ATTACK_KIND.to_string(),
        ATTR_EXCEPTION_FINGERPRINT.to_string(),
        ATTR_EXCEPTION_TYPE.to_string(),
        ATTR_EXCEPTION_MESSAGE.to_string(),
    ];
    let excluded: Vec<String> = SECURITY_FINDING_CLASS_UIDS
        .iter()
        .map(i64::to_string)
        .collect();

    let mut stmt = Statement::from_sql(format!(
        "SELECT time, eventUid, className, message, severityName, severityId, \
         principalUser, principalHost, principalIp, substring(targetResource, 1, {STORY_EVENT_TARGET_LENGTH}) AS targetResource, \
         requestOutcome, traceId, spanId, sessionId, mapFilter((key, value) -> has("
    ));
    stmt.push_text_array_param(&attr_keys, ParamOptions::plain())
        .push_sql(&format!(
            ", key), attributes) AS attributes FROM {}.SecurityEventItemV1 WHERE projectId = ",
            ch.database()
        ))
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.end),
        )
        .push_sql(" AND hasAny(observables, ")
        .push_text_array_param(&values, ParamOptions::read_by_index())
        .push_sql(&format!(") AND classUid NOT IN ({})", excluded.join(", ")));
    push_event_filter(&mut stmt, &filter);
    stmt.push_sql(&format!(
        " ORDER BY time ASC LIMIT {}",
        SECURITY_CASE_STORY_MAX_EVENTS + 1
    ));

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("Story events read failed: {e}")))?;

    Ok(rows.iter().filter_map(read_story_event_row).collect())
}

async fn read_changes(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    scope: &SecurityCaseContextScope,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Result<Vec<SecurityCaseStoryItemJson>, AnalyticsApiError> {
    let mut by_id: HashMap<&str, &SecurityConnectedResourceJson> = HashMap::new();
    for r in resources {
        if has_recent_changes(r.kind) {
            by_id.insert(r.id.as_str(), r);
        }
    }
    if by_id.is_empty() {
        return Ok(Vec::new());
    }
    let ch = clickhouse.ok_or_else(|| {
        AnalyticsApiError::Internal("ClickHouse is not reachable from this server.".to_string())
    })?;
    let filter = service_filter_of(Some(pool), props, TABLE_CHANGE_EVENT_V1, None).await?;

    let mut stmt = Statement::from_sql(format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM {}.{TABLE_CHANGE_EVENT_V1} WHERE projectId = ",
        ch.database()
    ));
    stmt.push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.start),
        )
        .push_sql(" AND time <= ")
        .push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(scope.window.end),
        );
    push_event_filter(&mut stmt, &filter);
    stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {MAX_CHANGES_READ}"));

    let settings = QuerySettings {
        max_execution_time_secs: Some(CONTEXT_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("Story changes read failed: {e}")))?;

    let mut items = Vec::new();
    for row in rows {
        let Some(dt) = parse_clickhouse_date(row.get("time")) else {
            continue;
        };
        let attrs = row
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let primary_id = row
            .get("primaryEntityId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let k8s_id = attrs
            .get("oneuptime.kubernetes.cluster.id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resource_id = attrs
            .get("oneuptime.resource.id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(resource) = [primary_id, k8s_id, resource_id]
            .into_iter()
            .flatten()
            .find_map(|id| by_id.get(id).copied())
        else {
            continue;
        };

        let title_raw = row.get("title").and_then(Value::as_str).unwrap_or_default();
        let event_type = row
            .get("eventType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("change");
        let version = read_change_version(&attrs);
        let cloud_change = read_cloud_change_title_facts(Some(title_raw), &attrs);
        let cloud_health = read_cloud_health_title_facts(Some(title_raw), &attrs);
        let time_iso = iso(dt);
        let id = row
            .get("_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(time_iso.as_str());

        let title_src = if !title_raw.is_empty() {
            title_raw
        } else {
            event_type
        };
        items.push(SecurityCaseStoryItemJson {
            key: format!("change:{id}"),
            kind: SecurityCaseStoryItemKind::Change,
            time: time_iso,
            end_time: None,
            title: cut_text(title_src, SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
            detail: version.map(|v| cut_text(&v, SECURITY_CASE_STORY_MAX_TEXT_LENGTH)),
            severity_name: None,
            request_outcome: None,
            outcomes: None,
            count: None,
            class_name: None,
            state_name: Some(event_type.to_string()),
            state_color: None,
            number: None,
            actor_name: None,
            milestone: None,
            cloud_change,
            cloud_health,
            links: SecurityCaseStoryLinksJson {
                resource: Some(SecurityCaseStoryResourceLink {
                    kind: resource.kind,
                    id: resource.id.clone(),
                    name: resource.name.clone(),
                }),
                ..SecurityCaseStoryLinksJson::default()
            },
        });
        if items.len() >= SECURITY_CASE_STORY_MAX_CHANGES {
            break;
        }
    }

    Ok(items)
}

fn read_change_version(attrs: &Map<String, Value>) -> Option<String> {
    for key in VERSION_FIELD_KEYS {
        if let Some(val) = attrs
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    None
}

fn find_linked_resource<'a>(
    row: &PgRow,
    relation: FactRelation,
    resources: &'a [SecurityConnectedResourceJson],
    kind: SecurityConnectionKind,
) -> Option<&'a SecurityConnectedResourceJson> {
    let linked: HashSet<String> = related_ids_from_row(row, relation).into_iter().collect();
    resources
        .iter()
        .find(|r| r.kind == kind && linked.contains(&r.id))
}

fn group_record_ids_by_kind(
    resources: &[SecurityConnectedResourceJson],
) -> HashMap<SecurityConnectionKind, Vec<String>> {
    let mut by_kind: HashMap<SecurityConnectionKind, Vec<String>> = HashMap::new();
    for r in resources {
        let ids = by_kind.entry(r.kind).or_default();
        if !ids.contains(&r.id) {
            ids.push(r.id.clone());
        }
    }
    by_kind
}

async fn read_incidents(
    service: &PgService,
    project_id: Uuid,
    scope: &SecurityCaseContextScope,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Result<(Vec<SecurityCaseStoryItemJson>, bool), DbError> {
    let tbl = table("Incident")?;
    let mut base_sel = select(&[
        "_id",
        "title",
        "incidentNumber",
        "incidentNumberWithPrefix",
        "createdAt",
    ]);
    base_sel.insert(
        "currentIncidentState".to_string(),
        json!({ "name": true, "color": true }),
    );

    let mut items: Vec<SecurityCaseStoryItemJson> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut truncated = false;

    let mut add = |row: &PgRow, resource: Option<&SecurityConnectedResourceJson>| {
        let Some(id) = id_of(row, "_id") else {
            return;
        };
        let Some(created_at) = date_of(row, "createdAt") else {
            return;
        };
        if !seen.insert(id.clone()) {
            return;
        }
        let number = {
            let prefixed = col_str(row, "incidentNumberWithPrefix");
            if !prefixed.is_empty() {
                Some(prefixed)
            } else {
                int_of_val(row.get("incidentNumber")).map(|n| format!("#{n}"))
            }
        };
        let st = row.get("currentIncidentState");
        let state_name = text_of_val(st.and_then(|s| s.get("name"))).filter(|s| !s.is_empty());
        let state_color = text_of_val(st.and_then(|s| s.get("color"))).filter(|s| !s.is_empty());

        items.push(SecurityCaseStoryItemJson {
            key: format!("incident:{id}"),
            kind: SecurityCaseStoryItemKind::Incident,
            time: iso(created_at),
            end_time: None,
            title: cut_text(&col_str(row, "title"), SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
            detail: None,
            severity_name: None,
            request_outcome: None,
            outcomes: None,
            count: None,
            class_name: None,
            state_name,
            state_color,
            number,
            actor_name: None,
            milestone: None,
            cloud_change: None,
            cloud_health: None,
            links: SecurityCaseStoryLinksJson {
                incident_id: Some(id),
                resource: resource.map(|r| SecurityCaseStoryResourceLink {
                    kind: r.kind,
                    id: r.id.clone(),
                    name: r.name.clone(),
                }),
                ..SecurityCaseStoryLinksJson::default()
            },
        });
    };

    if let Some(declared_id) = id_of(&scope.security_case, "incidentId") {
        let found = service
            .find_by(
                tbl,
                object([
                    ("_id", json!(declared_id)),
                    ("projectId", json!(project_id.to_string())),
                ]),
                Some(&base_sel),
                None,
                0,
                1,
                props,
                false,
            )
            .await?;
        if let Some(row) = found.rows.first() {
            add(row, None);
        }
    }

    let limit = u32::try_from(SECURITY_CASE_STORY_MAX_INCIDENTS + 1).unwrap_or(51);
    for (kind, ids) in group_record_ids_by_kind(resources) {
        let Some(relation) = incident_relation(kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let mut sel = base_sel.clone();
        sel.insert(
            relation.column.to_string(),
            if relation.is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            },
        );
        let rows = service
            .find_by(
                tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        relation.column,
                        json!({ "_type": "Includes", "value": ids }),
                    ),
                    (
                        "createdAt",
                        json!({
                            "_type": "InBetween",
                            "startValue": iso(scope.window.start),
                            "endValue": iso(scope.window.end),
                        }),
                    ),
                ]),
                Some(&sel),
                Some(&object([("createdAt", json!("ASC"))])),
                0,
                limit,
                props,
                false,
            )
            .await?
            .rows;
        if rows.len() > SECURITY_CASE_STORY_MAX_INCIDENTS {
            truncated = true;
        }
        for row in rows.iter().take(SECURITY_CASE_STORY_MAX_INCIDENTS) {
            let linked = find_linked_resource(row, relation, resources, kind);
            add(row, linked);
        }
    }

    Ok((items, truncated))
}

async fn read_alerts(
    service: &PgService,
    project_id: Uuid,
    scope: &SecurityCaseContextScope,
    resources: &[SecurityConnectedResourceJson],
    props: &InteractionProps,
) -> Result<(Vec<SecurityCaseStoryItemJson>, bool), DbError> {
    let tbl = table("Alert")?;
    let mut base_sel = select(&[
        "_id",
        "title",
        "alertNumber",
        "alertNumberWithPrefix",
        "createdAt",
    ]);
    base_sel.insert(
        "currentAlertState".to_string(),
        json!({ "name": true, "color": true }),
    );

    let mut items: Vec<SecurityCaseStoryItemJson> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut truncated = false;
    let limit = u32::try_from(SECURITY_CASE_STORY_MAX_ALERTS + 1).unwrap_or(51);

    for (kind, ids) in group_record_ids_by_kind(resources) {
        let Some(relation) = alert_relation(kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let mut sel = base_sel.clone();
        sel.insert(
            relation.column.to_string(),
            if relation.is_list {
                json!({ "_id": true })
            } else {
                json!(true)
            },
        );
        let rows = service
            .find_by(
                tbl,
                object([
                    ("projectId", json!(project_id.to_string())),
                    (
                        relation.column,
                        json!({ "_type": "Includes", "value": ids }),
                    ),
                    (
                        "createdAt",
                        json!({
                            "_type": "InBetween",
                            "startValue": iso(scope.window.start),
                            "endValue": iso(scope.window.end),
                        }),
                    ),
                ]),
                Some(&sel),
                Some(&object([("createdAt", json!("ASC"))])),
                0,
                limit,
                props,
                false,
            )
            .await?
            .rows;
        if rows.len() > SECURITY_CASE_STORY_MAX_ALERTS {
            truncated = true;
        }
        for row in rows.iter().take(SECURITY_CASE_STORY_MAX_ALERTS) {
            let Some(id) = id_of(row, "_id") else {
                continue;
            };
            let Some(created_at) = date_of(row, "createdAt") else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let linked = find_linked_resource(row, relation, resources, kind);
            let number = {
                let prefixed = col_str(row, "alertNumberWithPrefix");
                if !prefixed.is_empty() {
                    Some(prefixed)
                } else {
                    int_of_val(row.get("alertNumber")).map(|n| format!("#{n}"))
                }
            };
            let st = row.get("currentAlertState");
            let state_name = text_of_val(st.and_then(|s| s.get("name"))).filter(|s| !s.is_empty());
            let state_color =
                text_of_val(st.and_then(|s| s.get("color"))).filter(|s| !s.is_empty());

            items.push(SecurityCaseStoryItemJson {
                key: format!("alert:{id}"),
                kind: SecurityCaseStoryItemKind::Alert,
                time: iso(created_at),
                end_time: None,
                title: cut_text(&col_str(row, "title"), SECURITY_CASE_STORY_MAX_TEXT_LENGTH),
                detail: None,
                severity_name: None,
                request_outcome: None,
                outcomes: None,
                count: None,
                class_name: None,
                state_name,
                state_color,
                number,
                actor_name: None,
                milestone: None,
                cloud_change: None,
                cloud_health: None,
                links: SecurityCaseStoryLinksJson {
                    alert_id: Some(id),
                    resource: linked.map(|r| SecurityCaseStoryResourceLink {
                        kind: r.kind,
                        id: r.id.clone(),
                        name: r.name.clone(),
                    }),
                    ..SecurityCaseStoryLinksJson::default()
                },
            });
        }
    }

    Ok((items, truncated))
}

async fn read_playbook_runs(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let tbl = table("SecurityPlaybookRun")?;
    let mut sel = select(&["_id", "playbookName", "status", "createdAt"]);
    sel.insert(
        "triggeredByUser".to_string(),
        json!({ "name": true, "email": true }),
    );
    let limit = u32::try_from(SECURITY_CASE_STORY_MAX_PLAYBOOK_RUNS + 1).unwrap_or(51);
    service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("securityCaseId", json!(security_case_id.to_string())),
            ]),
            Some(&sel),
            Some(&object([("createdAt", json!("ASC"))])),
            0,
            limit,
            props,
            false,
        )
        .await
        .map(|f| f.rows)
}

async fn read_notes(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    let tbl = table("SecurityCaseNote")?;
    let mut sel = select(&["_id", "note", "createdAt"]);
    sel.insert(
        "createdByUser".to_string(),
        json!({ "name": true, "email": true }),
    );
    let limit = u32::try_from(SECURITY_CASE_STORY_MAX_NOTES + 1).unwrap_or(51);
    service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                ("securityCaseId", json!(security_case_id.to_string())),
            ]),
            Some(&sel),
            Some(&object([("createdAt", json!("ASC"))])),
            0,
            limit,
            props,
            false,
        )
        .await
        .map(|f| f.rows)
}

/// Resolves exception group IDs by occurrence fingerprint, following merged survivors
/// (`TelemetryExceptionService.findByOccurrenceFingerprints`).
async fn read_exception_ids(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    rows: &[StoryEventRow],
    props: &InteractionProps,
) -> Result<HashMap<String, String>, DbError> {
    let mut fingerprints: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows {
        if !row.exception_fingerprint.is_empty()
            && seen.insert(row.exception_fingerprint.clone())
            && fingerprints.len() < SECURITY_CASE_STORY_MAX_EXCEPTIONS
        {
            fingerprints.push(row.exception_fingerprint.clone());
        }
    }
    if fingerprints.is_empty() {
        return Ok(HashMap::new());
    }

    // Read merged survivors as root (matches `getMergedFingerprintSurvivors`).
    let mut survivors: Vec<(String, String, String)> = Vec::new();
    if let Ok(merged_rows) = sqlx::query(
        r#"SELECT m."fingerprint", m."mergedIntoTelemetryExceptionId"::text AS "survivorId",
                  s."fingerprint" AS "survivorFingerprint"
           FROM "TelemetryException" m
           JOIN "TelemetryException" s
             ON s."_id" = m."mergedIntoTelemetryExceptionId" AND s."deletedAt" IS NULL
           WHERE m."projectId" = $1
             AND m."deletedAt" IS NULL
             AND m."fingerprint" = ANY($2::text[])
             AND m."mergedIntoTelemetryExceptionId" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(&fingerprints)
    .fetch_all(pool)
    .await
    {
        for r in merged_rows {
            let fp: String = r.try_get("fingerprint").unwrap_or_default();
            let sid: String = r.try_get("survivorId").unwrap_or_default();
            let sfp: String = r.try_get("survivorFingerprint").unwrap_or_default();
            if !fp.is_empty() && !sid.is_empty() && !sfp.is_empty() {
                survivors.push((fp, sid, sfp));
            }
        }
    }

    let mut lookup_fps = fingerprints.clone();
    for (_, _, sfp) in &survivors {
        if !lookup_fps.contains(sfp) {
            lookup_fps.push(sfp.clone());
        }
    }

    let tbl = table("TelemetryException")?;
    let limit = u32::try_from(lookup_fps.len() * 2).unwrap_or(100);
    let exc_rows = service
        .find_by(
            tbl,
            object([
                ("projectId", json!(project_id.to_string())),
                (
                    "fingerprint",
                    json!({ "_type": "Includes", "value": lookup_fps }),
                ),
                ("mergedIntoTelemetryExceptionId", Value::Null),
            ]),
            Some(&select(&["_id", "fingerprint"])),
            None,
            0,
            limit,
            props,
            false,
        )
        .await?
        .rows;

    let mut row_by_id: HashMap<String, String> = HashMap::new();
    let mut row_by_fp: HashMap<String, String> = HashMap::new();
    for row in exc_rows {
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        let fp = col_str(&row, "fingerprint");
        row_by_id
            .entry(id.to_lowercase())
            .or_insert_with(|| id.clone());
        if !fp.is_empty() {
            row_by_fp.entry(fp).or_insert(id);
        }
    }

    let mut out = HashMap::new();
    for fp in fingerprints {
        if let Some(id) = row_by_fp.get(&fp) {
            out.insert(fp, id.clone());
            continue;
        }
        for (merged_fp, survivor_id, _) in &survivors {
            if merged_fp == &fp {
                if let Some(id) = row_by_id.get(&survivor_id.to_lowercase()) {
                    out.insert(fp.clone(), id.clone());
                    break;
                }
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn mk_event(min: u32, uid: &str, outcome: &str, severity_id: i64) -> StoryEventRow {
        StoryEventRow {
            time: Utc
                .with_ymd_and_hms(2026, 6, 1, 10, min, 0)
                .single()
                .unwrap_or_else(Utc::now),
            event_uid: uid.to_string(),
            class_name: "HTTP Activity".to_string(),
            message: format!("Probe {uid}"),
            severity_name: "High".to_string(),
            severity_id,
            principal_user: String::new(),
            principal_host: String::new(),
            principal_ip: "203.0.113.7".to_string(),
            target_resource: "/admin".to_string(),
            request_outcome: outcome.to_string(),
            trace_id: format!("trace-{uid}"),
            span_id: format!("span-{uid}"),
            session_id: String::new(),
            attack_kind: "sqli".to_string(),
            exception_fingerprint: String::new(),
            exception_type: String::new(),
            exception_message: String::new(),
        }
    }

    #[test]
    fn story_event_runs_group_within_gap_and_pick_most_telling_lead() {
        let rows = vec![
            mk_event(1, "e1", "Rejected", 3),
            mk_event(5, "e2", "Reached Database", 3),
            mk_event(10, "e3", "Reached App", 4),
            mk_event(50, "e4", "Rejected", 3),
        ];
        let items = run_story_events(&rows, 30);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].count, Some(3));
        assert_eq!(items[0].links.event_uid.as_deref(), Some("e2"));
        assert_eq!(
            items[0].request_outcome.as_deref(),
            Some("Reached Database")
        );
        assert!(items[0].end_time.is_some());
        assert_eq!(items[1].count, Some(1));
        assert!(items[1].end_time.is_none());
    }
}

#[cfg(test)]
#[path = "story_tests.rs"]
mod story_tests;
