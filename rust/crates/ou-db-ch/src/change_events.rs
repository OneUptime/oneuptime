//! Change-event parsing, ClickHouse `ChangeEventV1` row building, and GitHub
//! `deployment_status` / `release` webhook change-event builders matching
//! Node's `ChangeEventFields.ts`, `ChangeEventRow.ts`, and `GitHubWebhookEvents.ts`.

use crate::client::{ClickHouseClient, ClickHouseError};
use crate::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use crate::wal::{IngestBuffer, WalRecord};
use chrono::{DateTime, Duration, Utc};
use ou_config::js::trim as js_trim;
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::utf16_slice;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum historical age accepted on a change event's source timestamp (366 days).
pub const MAX_CHANGE_EVENT_AGE_IN_DAYS: i64 = 366;
/// Maximum future skew accepted on a change event's source timestamp (60 minutes).
pub const MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES: i64 = 60;
/// Maximum change events accepted in a single HTTP request.
pub const MAX_CHANGE_EVENTS_PER_REQUEST: usize = 100;
/// Maximum length of a change event title.
pub const MAX_CHANGE_EVENT_TITLE_LENGTH: usize = 500;
/// Maximum length of a change event description.
pub const MAX_CHANGE_EVENT_DESCRIPTION_LENGTH: usize = 5000;
/// Maximum length of a change event `eventType`.
pub const MAX_CHANGE_EVENT_TYPE_LENGTH: usize = 50;
/// Maximum sender-supplied attributes retained on a change event.
pub const MAX_CHANGE_EVENT_ATTRIBUTES: usize = 50;
/// Maximum length of a promoted top-level change-event field.
pub const MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH: usize = 1000;
/// Default `eventType` when omitted.
pub const DEFAULT_CHANGE_EVENT_TYPE: &str = "deployment";
/// Default retention in days for serviceless/GitHub change events (365 days).
pub const DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS: i64 = 365;
/// Reserved attribute prefix stripped from public change-event submissions.
pub const RESERVED_CHANGE_ATTRIBUTE_PREFIX: &str = "oneuptime.";

const MAX_RELEASE_FIELD_LENGTH: usize = 200;
const MAX_RELEASE_BODY_LENGTH: usize = 2000;
const MAX_PULL_REQUESTS_ON_CHANGE: usize = 20;

/// Canonical attribute keys matching Node's `ChangeEventAttribute`.
pub mod change_event_attr {
    pub const SOURCE: &str = "oneuptime.change.source";
    pub const STATUS: &str = "oneuptime.change.status";
    pub const PREVIOUS_VERSION: &str = "oneuptime.change.previous_version";
    pub const SERVICE_VERSION: &str = "service.version";
    pub const ENVIRONMENT: &str = "deployment.environment.name";
    pub const COMMIT_SHA: &str = "vcs.ref.head.revision";
    pub const BRANCH: &str = "vcs.ref.head.name";
    pub const REPOSITORY_URL: &str = "vcs.repository.url.full";
    pub const PULL_REQUEST: &str = "vcs.change.id";
    pub const IS_ROLLBACK: &str = "oneuptime.change.is_rollback";
    pub const PREVIOUS_COMMIT_SHA: &str = "oneuptime.change.previous_commit_sha";
    pub const RELEASE_TAG: &str = "oneuptime.release.tag";
    pub const RELEASE_URL: &str = "oneuptime.release.url";
    pub const GITHUB_DEPLOYMENT_ID: &str = "oneuptime.github.deployment_id";
    pub const GITHUB_DEPLOYMENT_STATE: &str = "oneuptime.github.deployment_state";
    pub const GITHUB_RELEASE_ID: &str = "oneuptime.github.release_id";
    pub const GITHUB_DELIVERY_ID: &str = "oneuptime.github.delivery_id";
    pub const ORIGINAL_TIME: &str = "oneuptime.original_time";
}

/// Top-level fields a pipeline may send instead of attributes, and the attribute each one is
/// stored under (`CHANGE_EVENT_TOP_LEVEL_FIELDS`): an attribute posted under the stored name wins.
/// A release's address is no field of these: it is OneUptime's own attribute, which only the
/// GitHub release webhook writes.
const CHANGE_EVENT_TOP_LEVEL_FIELDS: &[(&[&str], &str)] = &[
    (&["version"], change_event_attr::SERVICE_VERSION),
    (&["previousVersion"], change_event_attr::PREVIOUS_VERSION),
    (
        &["commit", "commitSha", "sha"],
        change_event_attr::COMMIT_SHA,
    ),
    (
        &["repository", "repositoryUrl"],
        change_event_attr::REPOSITORY_URL,
    ),
    (&["branch"], change_event_attr::BRANCH),
    (&["pullRequest"], change_event_attr::PULL_REQUEST),
    (&["environment"], change_event_attr::ENVIRONMENT),
];

/// Parsed change-event entry ready to be formatted into a `ChangeEventV1` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChangeEventEntry {
    /// Event timestamp (`None` -> stamp with ingestion time).
    pub time: Option<DateTime<Utc>>,
    /// Event type (`deployment`, `rollback`, `config-change`, `scaling`, `feature-flag`, etc.).
    pub event_type: String,
    /// Human-readable title.
    pub title: String,
    /// Optional longer description.
    pub description: String,
    /// Structured string attributes (`Map(String, String)`).
    pub attributes: BTreeMap<String, String>,
}

/// Resolved primary entity metadata for a change event (e.g. a Service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEventEntityRef {
    /// Primary entity UUID (e.g. `Service._id`).
    pub primary_entity_id: String,
    /// Primary entity type (e.g. `"Service"`).
    pub primary_entity_type: String,
}

/// GitHub repository identity extracted from a webhook payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubChangeRepository {
    /// GitHub organization / owner login.
    pub organization_name: String,
    /// GitHub repository name.
    pub repository_name: String,
}

/// Parsed actionable GitHub `deployment_status` webhook payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubDeploymentStatusEvent {
    /// Terminal state: `"success"`, `"failure"`, `"error"`, or `"inactive"`.
    pub state: String,
    /// Commit SHA deployed.
    pub commit_sha: String,
    /// Git ref (branch/tag/SHA).
    pub git_ref: Option<String>,
    /// Deployment environment name (e.g. `"production"`).
    pub environment: Option<String>,
    /// Optional version from deployment payload.
    pub version: Option<String>,
    /// Whether deployment payload marked this as a rollback.
    pub is_rollback: bool,
    /// Optional previous commit SHA from deployment payload.
    pub previous_commit_sha: Option<String>,
    /// Optional deployment status description.
    pub description: Option<String>,
    /// GitHub deployment ID.
    pub deployment_id: Option<u64>,
    /// GitHub deployment status ID.
    pub deployment_status_id: Option<u64>,
    /// Optional deployment target URL.
    pub target_url: Option<String>,
    /// Optional environment URL.
    pub environment_url: Option<String>,
    /// Repository HTML URL.
    pub repository_url: Option<String>,
    /// Linked pull request numbers extracted from payload/description.
    pub pull_request_numbers: Vec<u64>,
    /// Timestamp from `deployment_status.created_at`.
    pub created_at: Option<DateTime<Utc>>,
}

/// Parsed actionable GitHub `release` webhook payload (`published` / `released`, non-draft).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubReleaseEvent {
    /// Webhook action (`"published"` or `"released"`).
    pub action: String,
    /// Release tag name (e.g. `"v2.4.0"`).
    pub tag_name: String,
    /// Release title (defaults to `tag_name`).
    pub name: String,
    /// Optional release body/notes.
    pub body: Option<String>,
    /// Whether this release is marked prerelease.
    pub prerelease: bool,
    /// Optional `target_commitish`.
    pub target_commitish: Option<String>,
    /// Commit SHA if `target_commitish` looks like a commit SHA.
    pub commit_sha: Option<String>,
    /// Branch name if `target_commitish` is not a commit SHA.
    pub branch: Option<String>,
    /// GitHub release ID.
    pub release_id: Option<u64>,
    /// Release HTML URL.
    pub html_url: Option<String>,
    /// Repository HTML URL.
    pub repository_url: Option<String>,
    /// Linked pull request numbers extracted from release notes/name.
    pub pull_request_numbers: Vec<u64>,
    /// Timestamp from `release.published_at` or `release.created_at`.
    pub published_at: Option<DateTime<Utc>>,
}

/// Generates a RFC 9562 time-ordered UUIDv7 string (`@TimeOrderedIds()`).
pub fn generate_time_ordered_id(now: DateTime<Utc>) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = u64::try_from(now.timestamp_millis().max(0)).unwrap_or(0);

    let mut hasher = Sha256::new();
    hasher.update(ms.to_be_bytes());
    hasher.update(seq.to_be_bytes());
    hasher.update(std::process::id().to_be_bytes());
    let digest = hasher.finalize();

    let mut b = [0u8; 16];
    // 48-bit Unix epoch milliseconds (big-endian)
    b[0] = ((ms >> 40) & 0xff) as u8;
    b[1] = ((ms >> 32) & 0xff) as u8;
    b[2] = ((ms >> 24) & 0xff) as u8;
    b[3] = ((ms >> 16) & 0xff) as u8;
    b[4] = ((ms >> 8) & 0xff) as u8;
    b[5] = (ms & 0xff) as u8;
    // 4-bit version (7) + 12-bit monotonic sequence
    b[6] = 0x70 | (((seq >> 8) & 0x0f) as u8);
    b[7] = (seq & 0xff) as u8;
    // 2-bit variant (10) + 62-bit pseudo-random digest bytes
    b[8] = 0x80 | (digest[0] & 0x3f);
    b[9..16].copy_from_slice(&digest[1..8]);

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3],
        b[4], b[5],
        b[6], b[7],
        b[8], b[9],
        b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn read_trimmed_string(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(truncate_chars(raw, max_len))
}

fn read_positive_u64(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    if let Some(n) = v.as_u64() {
        return (n > 0).then_some(n);
    }
    if let Some(s) = v.as_str() {
        let parsed = s.trim().parse::<u64>().ok()?;
        return (parsed > 0).then_some(parsed);
    }
    None
}

/// `text.slice(0, max)`: the first `max` UTF-16 code units, as JavaScript cuts a string (a
/// character the cut splits in two leaves U+FFFD).
fn js_cut(text: &str, max: usize) -> String {
    utf16_slice(text, 0, max)
}

/// A JSON number as JavaScript reads it: a double.
fn js_number(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

/// When an event happened (`parseEntryTime`): a finite number of seconds (below 10^12) or of
/// milliseconds since 1970, or a string as `new Date(text)` reads it - an ISO date, a date with
/// no time, an HTTP date and the other forms V8 reads; a number written as a string is no date.
/// None for anything else, or a date that is none. Its milliseconds.
fn parse_entry_time(value: Option<&Value>) -> Option<f64> {
    let time = match value? {
        Value::Number(number) => {
            let number = js_number(number);
            if !number.is_finite() {
                return None;
            }
            js_date::time_clip(if number < 1e12 {
                number * 1000.0
            } else {
                number
            })
        }
        Value::String(text) if !js_trim(text).is_empty() => js_date::parse(text),
        _ => return None,
    };
    (!time.is_nan()).then_some(time)
}

/// [`parse_entry_time`] as a date: none past the last one a `DateTime` holds.
fn parse_entry_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    parse_entry_time(value).and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms as i64))
}

/// The first of `fields` with a value (`readTopLevelField`): a string that is not blank, trimmed
/// and cut at 1,000 characters, or a finite number as JavaScript writes it.
fn read_top_level_field(entry: &Map<String, Value>, fields: &[&str]) -> Option<String> {
    for &field in fields {
        match entry.get(field) {
            Some(Value::String(raw)) if !js_trim(raw).is_empty() => {
                return Some(js_cut(
                    js_trim(raw),
                    MAX_CHANGE_EVENT_TOP_LEVEL_FIELD_LENGTH,
                ));
            }
            Some(Value::Number(number)) if js_number(number).is_finite() => {
                return Some(number_to_js_string(js_number(number)));
            }
            _ => {}
        }
    }
    None
}

/// Extracts raw event JSON objects from a bare object, array, or `{ "events": [...] }` body.
pub fn extract_change_event_entries(body: &Value) -> Vec<&Map<String, Value>> {
    match body {
        Value::Array(arr) => arr.iter().filter_map(Value::as_object).collect(),
        Value::Object(obj) => {
            if let Some(nested) = obj.get("events") {
                if let Some(arr) = nested.as_array() {
                    return arr.iter().filter_map(Value::as_object).collect();
                }
                return Vec::new();
            }
            if obj.is_empty() {
                Vec::new()
            } else {
                vec![obj]
            }
        }
        _ => Vec::new(),
    }
}

/// Resolves the service name for a change event entry:
/// pinned service name > entry `serviceName` > `x-oneuptime-service-name` header.
pub fn resolve_change_event_service_name(
    entry: &Map<String, Value>,
    header_service_name: Option<&str>,
    pinned_service_name: Option<&str>,
) -> String {
    if let Some(pinned) = pinned_service_name.map(str::trim).filter(|s| !s.is_empty()) {
        return pinned.to_string();
    }
    if let Some(from_entry) = entry
        .get("serviceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return from_entry.to_string();
    }
    header_service_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// `entry[key]`, unless it is missing or null (what `??` passes over).
fn non_nullish<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    entry.get(key).filter(|value| !value.is_null())
}

/// Reads one raw change-event JSON object as Node's `parseChangeEventIngestEntry` did: none when
/// it has no usable title; every other malformation repaired (defaults, trims, caps). Lengths are
/// in UTF-16 code units and white space is JavaScript's. Attribute keys under
/// [`RESERVED_CHANGE_ATTRIBUTE_PREFIX`] are dropped.
///
/// Kept apart from Node, deliberately: past [`MAX_CHANGE_EVENT_ATTRIBUTES`] attributes, the ones
/// kept are the first by key, where Node kept the first sent (a JSON object here keeps no order);
/// and a date past the last one a `DateTime` holds (some 262,000 years either side of 1970) is
/// read as no date, where Node recorded it at arrival with the time it was sent with.
pub fn parse_change_event_entry(entry: &Map<String, Value>) -> Option<ParsedChangeEventEntry> {
    // `entry["eventType"] ?? entry["type"]`, trimmed, lower-cased and cut.
    let raw_type = non_nullish(entry, "eventType")
        .or_else(|| non_nullish(entry, "type"))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty());
    let event_type = raw_type
        .map(|s| js_cut(&s.to_lowercase(), MAX_CHANGE_EVENT_TYPE_LENGTH))
        .unwrap_or_else(|| DEFAULT_CHANGE_EVENT_TYPE.to_string());

    // `entry["title"] ?? entry["name"]`: absent (`undefined`) only when `name` is not there
    // either; a `name` of null is null.
    let raw_title = non_nullish(entry, "title").or_else(|| entry.get("name"));
    let mut title = raw_title
        .and_then(Value::as_str)
        .map(|s| js_cut(js_trim(s), MAX_CHANGE_EVENT_TITLE_LENGTH))
        .unwrap_or_default();

    // A deploy that names its version needs no title of its own: "Deploy 2.3.1".
    if title.is_empty() && raw_title.is_none() {
        if let Some(version) = read_top_level_field(entry, &["version"]) {
            if event_type == DEFAULT_CHANGE_EVENT_TYPE {
                title = js_cut(&format!("Deploy {version}"), MAX_CHANGE_EVENT_TITLE_LENGTH);
            }
        }
    }

    if title.is_empty() {
        return None;
    }

    let description = entry
        .get("description")
        .and_then(Value::as_str)
        .map(|s| js_cut(js_trim(s), MAX_CHANGE_EVENT_DESCRIPTION_LENGTH))
        .unwrap_or_default();

    let mut attributes = BTreeMap::new();
    if let Some(raw_attrs) = entry.get("attributes").and_then(Value::as_object) {
        for (k, v) in raw_attrs {
            let key = js_trim(k);
            if key.is_empty() || key.starts_with(RESERVED_CHANGE_ATTRIBUTE_PREFIX) {
                continue;
            }
            if attributes.len() >= MAX_CHANGE_EVENT_ATTRIBUTES {
                break;
            }
            // `String(value)`, under the sender's own key.
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => number_to_js_string(js_number(n)),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            attributes.insert(k.clone(), text);
        }
    }

    // The top-level fields fill the attributes they name, after the cap.
    for &(fields, attr_name) in CHANGE_EVENT_TOP_LEVEL_FIELDS {
        if attributes.contains_key(attr_name) {
            continue;
        }
        if let Some(val) = read_top_level_field(entry, fields) {
            attributes.insert(attr_name.to_string(), val);
        }
    }

    // `entry["time"] ?? entry["timestamp"]`.
    let time = parse_entry_date(non_nullish(entry, "time").or_else(|| entry.get("timestamp")));

    Some(ParsedChangeEventEntry {
        time,
        event_type,
        title,
        description,
        attributes,
    })
}

/// Builds a ClickHouse `ChangeEventV1` `JSONEachRow` object matching `baseline/schema.sql`
/// and Node's `buildChangeEventDbRow`.
pub fn build_change_event_db_row(
    parsed: &ParsedChangeEventEntry,
    project_id: &str,
    entity: Option<&ChangeEventEntityRef>,
    retention_days: i64,
    system_attributes: Option<&BTreeMap<String, String>>,
    now: DateTime<Utc>,
) -> Value {
    let mut attributes = parsed.attributes.clone();
    if let Some(sys) = system_attributes {
        for (k, v) in sys {
            attributes.insert(k.clone(), v.clone());
        }
    }

    // Outside a year back or an hour ahead, the event is recorded as it arrived, with the time it
    // was sent with as `String(date)` writes it beside it (`buildChangeEventDbRow`): whole days
    // back (`getWholeDaysOfTimeBetween`), minutes ahead with their fraction.
    let mut event_time = parsed.time.unwrap_or(now);
    let age_days = (now - event_time).num_days();
    let future_minutes = (event_time - now).num_milliseconds() as f64 / 60_000.0;
    if age_days > MAX_CHANGE_EVENT_AGE_IN_DAYS
        || future_minutes > MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES as f64
    {
        if let Some(orig) = parsed.time {
            attributes.insert(
                change_event_attr::ORIGINAL_TIME.to_string(),
                js_date::display_string(orig.timestamp_millis() as f64),
            );
        }
        event_time = now;
    }

    let safe_retention_days = retention_days.max(1);
    let retention_date = now + Duration::days(safe_retention_days);
    // `Object.keys(attributes).sort()`: by UTF-16 code units, as JavaScript sorts strings.
    let mut attribute_keys: Vec<String> = attributes.keys().cloned().collect();
    attribute_keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let mut row = Map::new();
    row.insert(
        "_id".to_string(),
        Value::String(generate_time_ordered_id(now)),
    );
    row.insert(
        "createdAt".to_string(),
        Value::String(format_clickhouse_datetime(now)),
    );
    row.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    if let Some(ent) = entity {
        if !ent.primary_entity_id.is_empty() {
            row.insert(
                "primaryEntityId".to_string(),
                Value::String(ent.primary_entity_id.clone()),
            );
            row.insert(
                "primaryEntityType".to_string(),
                Value::String(ent.primary_entity_type.clone()),
            );
        }
    }
    row.insert(
        "time".to_string(),
        Value::String(format_clickhouse_datetime64(event_time)),
    );
    row.insert(
        "eventType".to_string(),
        Value::String(parsed.event_type.clone()),
    );
    row.insert("title".to_string(), Value::String(parsed.title.clone()));
    row.insert(
        "description".to_string(),
        Value::String(parsed.description.clone()),
    );
    row.insert("attributes".to_string(), json!(attributes));
    row.insert("attributeKeys".to_string(), json!(attribute_keys));
    row.insert(
        "retentionDate".to_string(),
        Value::String(format_clickhouse_datetime(retention_date)),
    );
    Value::Object(row)
}

fn is_flexible_commit_sha(s: &str) -> bool {
    let trimmed = s.trim();
    (7..=40).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

fn short_commit_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn extract_linked_pr_numbers(texts: &[Option<&str>]) -> Vec<u64> {
    let mut found = BTreeSet::new();
    for text in texts.iter().flatten() {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'#' {
                let prev_ok =
                    i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end > start {
                        if let Ok(num) = text[start..end].parse::<u64>() {
                            if num > 0 {
                                found.insert(num);
                                if found.len() >= MAX_PULL_REQUESTS_ON_CHANGE {
                                    return found.into_iter().collect();
                                }
                            }
                        }
                        i = end;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    found.into_iter().collect()
}

/// Parses an actionable GitHub `deployment_status` webhook payload (matching
/// `GitHubWebhookEvents.getDeploymentStatus`).
pub fn parse_github_deployment_status(payload: &Value) -> Option<GitHubDeploymentStatusEvent> {
    let action = payload.get("action").and_then(Value::as_str)?;
    if action != "created" {
        return None;
    }
    let ds = payload.get("deployment_status")?.as_object()?;
    let dep = payload.get("deployment")?.as_object()?;

    let state = ds.get("state")?.as_str()?.trim().to_ascii_lowercase();
    if !matches!(state.as_str(), "success" | "failure" | "error" | "inactive") {
        return None;
    }

    let commit_sha = dep.get("sha")?.as_str()?.trim();
    if !is_flexible_commit_sha(commit_sha) {
        return None;
    }

    let dep_payload = dep.get("payload").and_then(Value::as_object);
    let git_ref = read_trimmed_string(dep.get("ref"), MAX_RELEASE_FIELD_LENGTH);
    let environment = read_trimmed_string(
        ds.get("environment").or_else(|| dep.get("environment")),
        MAX_RELEASE_FIELD_LENGTH,
    );
    let version = dep_payload.and_then(|p| {
        read_trimmed_string(
            p.get("version").or_else(|| p.get("release")),
            MAX_RELEASE_FIELD_LENGTH,
        )
    });
    let is_rollback = dep_payload
        .and_then(|p| p.get("rollback").or_else(|| p.get("is_rollback")))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || dep
            .get("task")
            .and_then(Value::as_str)
            .is_some_and(|t| t.to_ascii_lowercase().contains("rollback"));
    let previous_commit_sha = dep_payload
        .and_then(|p| {
            read_trimmed_string(
                p.get("previous_sha")
                    .or_else(|| p.get("previous_commit_sha")),
                64,
            )
        })
        .filter(|sha| is_flexible_commit_sha(sha));
    let description = read_trimmed_string(
        ds.get("description").or_else(|| dep.get("description")),
        MAX_RELEASE_BODY_LENGTH,
    );
    let deployment_id = read_positive_u64(dep.get("id"));
    let deployment_status_id = read_positive_u64(ds.get("id"));
    let target_url = read_trimmed_string(ds.get("target_url"), MAX_RELEASE_BODY_LENGTH);
    let environment_url = read_trimmed_string(ds.get("environment_url"), MAX_RELEASE_BODY_LENGTH);
    let repository_url = read_trimmed_string(
        payload.get("repository").and_then(|r| r.get("html_url")),
        MAX_RELEASE_BODY_LENGTH,
    );
    let pull_request_numbers =
        extract_linked_pr_numbers(&[description.as_deref(), git_ref.as_deref()]);
    let created_at = parse_entry_date(ds.get("created_at").or_else(|| ds.get("updated_at")));

    Some(GitHubDeploymentStatusEvent {
        state,
        commit_sha: commit_sha.to_string(),
        git_ref,
        environment,
        version,
        is_rollback,
        previous_commit_sha,
        description,
        deployment_id,
        deployment_status_id,
        target_url,
        environment_url,
        repository_url,
        pull_request_numbers,
        created_at,
    })
}

/// Parses an actionable GitHub `release` webhook payload (`published` or `released`, non-draft,
/// matching `GitHubWebhookEvents.getReleaseEvent`).
pub fn parse_github_release(payload: &Value) -> Option<GitHubReleaseEvent> {
    let action = payload.get("action").and_then(Value::as_str)?;
    if !matches!(action, "published" | "released") {
        return None;
    }
    let release = payload.get("release")?.as_object()?;
    if release.get("draft").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let tag_name = read_trimmed_string(release.get("tag_name"), MAX_RELEASE_FIELD_LENGTH)?;
    let name = read_trimmed_string(release.get("name"), MAX_RELEASE_FIELD_LENGTH)
        .unwrap_or_else(|| tag_name.clone());
    let body = read_trimmed_string(release.get("body"), MAX_RELEASE_BODY_LENGTH);
    let prerelease = release
        .get("prerelease")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let target_commitish =
        read_trimmed_string(release.get("target_commitish"), MAX_RELEASE_FIELD_LENGTH);
    let (commit_sha, branch) = match target_commitish.as_deref() {
        Some(tc) if is_flexible_commit_sha(tc) => (Some(tc.to_string()), None),
        Some(tc) => (None, Some(tc.to_string())),
        None => (None, None),
    };
    let release_id = read_positive_u64(release.get("id"));
    let html_url = read_trimmed_string(release.get("html_url"), MAX_RELEASE_BODY_LENGTH);
    let repository_url = read_trimmed_string(
        payload.get("repository").and_then(|r| r.get("html_url")),
        MAX_RELEASE_BODY_LENGTH,
    );
    let pull_request_numbers = extract_linked_pr_numbers(&[body.as_deref(), Some(name.as_str())]);
    let published_at = parse_entry_date(
        release
            .get("published_at")
            .or_else(|| release.get("created_at")),
    );

    Some(GitHubReleaseEvent {
        action: action.to_string(),
        tag_name,
        name,
        body,
        prerelease,
        target_commitish,
        commit_sha,
        branch,
        release_id,
        html_url,
        repository_url,
        pull_request_numbers,
        published_at,
    })
}

/// Builds a [`ParsedChangeEventEntry`] from a parsed GitHub `deployment_status` event
/// (matching `GitHubWebhookEvents.buildDeploymentStatusChangeEntry`).
pub fn build_deployment_status_change_entry(
    repository: &GitHubChangeRepository,
    ds: &GitHubDeploymentStatusEvent,
    delivery_id: Option<&str>,
    fallback_time: DateTime<Utc>,
) -> ParsedChangeEventEntry {
    let repo_name = &repository.repository_name;
    let version = ds
        .version
        .as_deref()
        .or(ds.git_ref.as_deref())
        .unwrap_or_else(|| short_commit_sha(&ds.commit_sha));
    let env_suffix = ds
        .environment
        .as_deref()
        .map(|e| format!(" in {e}"))
        .unwrap_or_default();

    let status = match ds.state.as_str() {
        "success" => "succeeded",
        "inactive" => "cancelled",
        _ => "failed",
    };
    let event_type = if ds.is_rollback {
        "rollback"
    } else {
        "deployment"
    };

    let title = match ds.state.as_str() {
        "success" if ds.is_rollback => {
            format!("Rolled back {repo_name} to {version}{env_suffix}")
        }
        "success" => format!("Deployed {repo_name} {version}{env_suffix}"),
        "inactive" => format!("Deployment deactivated for {repo_name} {version}{env_suffix}"),
        _ => format!("Deployment failed for {repo_name} {version}{env_suffix}"),
    };

    let mut attributes = BTreeMap::new();
    attributes.insert(change_event_attr::SOURCE.to_string(), "github".to_string());
    attributes.insert(change_event_attr::STATUS.to_string(), status.to_string());
    attributes.insert(
        change_event_attr::SERVICE_VERSION.to_string(),
        version.to_string(),
    );
    attributes.insert(
        change_event_attr::COMMIT_SHA.to_string(),
        ds.commit_sha.clone(),
    );
    attributes.insert(
        change_event_attr::GITHUB_DEPLOYMENT_STATE.to_string(),
        ds.state.clone(),
    );
    attributes.insert(
        change_event_attr::REPOSITORY_URL.to_string(),
        ds.repository_url.clone().unwrap_or_else(|| {
            format!(
                "https://github.com/{}/{}",
                repository.organization_name, repository.repository_name
            )
        }),
    );
    if ds.is_rollback {
        attributes.insert(
            change_event_attr::IS_ROLLBACK.to_string(),
            "true".to_string(),
        );
    }
    if let Some(prev) = &ds.previous_commit_sha {
        attributes.insert(
            change_event_attr::PREVIOUS_COMMIT_SHA.to_string(),
            prev.clone(),
        );
    }
    if let Some(git_ref) = &ds.git_ref {
        if !is_flexible_commit_sha(git_ref) {
            attributes.insert(change_event_attr::BRANCH.to_string(), git_ref.clone());
        }
    }
    if let Some(env) = &ds.environment {
        attributes.insert(change_event_attr::ENVIRONMENT.to_string(), env.clone());
    }
    if !ds.pull_request_numbers.is_empty() {
        let joined = ds
            .pull_request_numbers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        attributes.insert(change_event_attr::PULL_REQUEST.to_string(), joined);
    }
    if let Some(url) = ds.target_url.as_ref().or(ds.environment_url.as_ref()) {
        attributes.insert(change_event_attr::RELEASE_URL.to_string(), url.clone());
    }
    if let Some(dep_id) = ds.deployment_id {
        attributes.insert(
            change_event_attr::GITHUB_DEPLOYMENT_ID.to_string(),
            dep_id.to_string(),
        );
    }
    if let Some(delivery) = delivery_id.map(str::trim).filter(|s| !s.is_empty()) {
        attributes.insert(
            change_event_attr::GITHUB_DELIVERY_ID.to_string(),
            delivery.to_string(),
        );
    }

    let description = ds.description.clone().unwrap_or_else(|| {
        format!(
            "GitHub deployment status \"{}\" for {}/{} ({}, commit {}){}.",
            ds.state,
            repository.organization_name,
            repo_name,
            version,
            short_commit_sha(&ds.commit_sha),
            env_suffix
        )
    });

    ParsedChangeEventEntry {
        time: Some(ds.created_at.unwrap_or(fallback_time)),
        event_type: event_type.to_string(),
        title: truncate_chars(&title, MAX_CHANGE_EVENT_TITLE_LENGTH),
        description: truncate_chars(&description, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH),
        attributes,
    }
}

/// Builds a [`ParsedChangeEventEntry`] from a parsed GitHub `release` event
/// (matching `GitHubWebhookEvents.buildReleaseChangeEntry`).
pub fn build_release_change_entry(
    repository: &GitHubChangeRepository,
    release: &GitHubReleaseEvent,
    delivery_id: Option<&str>,
    fallback_time: DateTime<Utc>,
) -> ParsedChangeEventEntry {
    let repo_name = &repository.repository_name;

    let mut attributes = BTreeMap::new();
    attributes.insert(change_event_attr::SOURCE.to_string(), "github".to_string());
    attributes.insert(
        change_event_attr::STATUS.to_string(),
        "succeeded".to_string(),
    );
    attributes.insert(
        change_event_attr::SERVICE_VERSION.to_string(),
        release.tag_name.clone(),
    );
    attributes.insert(
        change_event_attr::RELEASE_TAG.to_string(),
        release.tag_name.clone(),
    );
    attributes.insert(
        change_event_attr::REPOSITORY_URL.to_string(),
        release.repository_url.clone().unwrap_or_else(|| {
            format!(
                "https://github.com/{}/{}",
                repository.organization_name, repository.repository_name
            )
        }),
    );
    if let Some(sha) = &release.commit_sha {
        attributes.insert(change_event_attr::COMMIT_SHA.to_string(), sha.clone());
    }
    if let Some(branch) = &release.branch {
        attributes.insert(change_event_attr::BRANCH.to_string(), branch.clone());
    }
    if !release.pull_request_numbers.is_empty() {
        let joined = release
            .pull_request_numbers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        attributes.insert(change_event_attr::PULL_REQUEST.to_string(), joined);
    }
    if let Some(url) = &release.html_url {
        attributes.insert(change_event_attr::RELEASE_URL.to_string(), url.clone());
    }
    if let Some(rel_id) = release.release_id {
        attributes.insert(
            change_event_attr::GITHUB_RELEASE_ID.to_string(),
            rel_id.to_string(),
        );
    }
    if let Some(delivery) = delivery_id.map(str::trim).filter(|s| !s.is_empty()) {
        attributes.insert(
            change_event_attr::GITHUB_DELIVERY_ID.to_string(),
            delivery.to_string(),
        );
    }

    let title = format!("Released {repo_name} {}", release.tag_name);
    let description = release.body.clone().unwrap_or_else(|| {
        format!(
            "GitHub release {} ({}) {} for {}/{}.",
            release.name, release.tag_name, release.action, repository.organization_name, repo_name
        )
    });

    ParsedChangeEventEntry {
        time: Some(release.published_at.unwrap_or(fallback_time)),
        event_type: DEFAULT_CHANGE_EVENT_TYPE.to_string(),
        title: truncate_chars(&title, MAX_CHANGE_EVENT_TITLE_LENGTH),
        description: truncate_chars(&description, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH),
        attributes,
    }
}

/// Serializes and writes one `ChangeEventV1` row directly into ClickHouse.
pub async fn write_change_event_to_clickhouse(
    client: &ClickHouseClient,
    project_id: &str,
    entry: &ParsedChangeEventEntry,
    entity: Option<&ChangeEventEntityRef>,
    retention_days: i64,
    system_attributes: Option<&BTreeMap<String, String>>,
) -> Result<Value, ClickHouseError> {
    let row = build_change_event_db_row(
        entry,
        project_id,
        entity,
        retention_days,
        system_attributes,
        Utc::now(),
    );
    let mut payload =
        serde_json::to_vec(&row).map_err(|err| ClickHouseError::Protocol(err.to_string()))?;
    payload.push(b'\n');
    client
        .insert_json_each_row_bytes("ChangeEventV1", &payload)
        .await?;
    Ok(row)
}

/// Serializes and appends one `ChangeEventV1` row into an [`IngestBuffer`].
pub async fn append_change_event_to_buffer(
    buffer: &dyn IngestBuffer,
    project_id: &str,
    entry: &ParsedChangeEventEntry,
    entity: Option<&ChangeEventEntityRef>,
    retention_days: i64,
    system_attributes: Option<&BTreeMap<String, String>>,
) -> Result<Value, ClickHouseError> {
    let row = build_change_event_db_row(
        entry,
        project_id,
        entity,
        retention_days,
        system_attributes,
        Utc::now(),
    );
    let mut payload =
        serde_json::to_vec(&row).map_err(|err| ClickHouseError::Protocol(err.to_string()))?;
    payload.push(b'\n');
    buffer
        .append(&WalRecord {
            table: "ChangeEventV1".to_string(),
            payload,
        })
        .await?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClickHouseConfig;
    use crate::wal::{LocalDiskWal, WalConfig};
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_github_deployment_status_and_release_into_change_event_v1_rows() {
        let now = Utc::now();
        let repo = GitHubChangeRepository {
            organization_name: "acme".to_string(),
            repository_name: "checkout".to_string(),
        };

        let ds_payload = json!({
            "action": "created",
            "deployment": {
                "id": 42,
                "sha": "1a2b3c4d5e6f7a8b9c0d",
                "ref": "main",
                "environment": "production",
                "payload": { "version": "2.3.1" }
            },
            "deployment_status": {
                "id": 99,
                "state": "success",
                "environment": "production",
                "description": "Deployed PR #123 and #456",
                "target_url": "https://ci.example/runs/99",
                "created_at": "2026-12-15T12:00:00Z"
            },
            "repository": { "html_url": "https://github.com/acme/checkout" }
        });
        let ds = parse_github_deployment_status(&ds_payload);
        assert!(ds.is_some());
        if let Some(ds) = ds {
            let entry = build_deployment_status_change_entry(&repo, &ds, Some("deliv-1"), now);
            assert_eq!(entry.event_type, "deployment");
            assert_eq!(entry.title, "Deployed checkout 2.3.1 in production");
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::COMMIT_SHA)
                    .map(String::as_str),
                Some("1a2b3c4d5e6f7a8b9c0d")
            );
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::ENVIRONMENT)
                    .map(String::as_str),
                Some("production")
            );
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::PULL_REQUEST)
                    .map(String::as_str),
                Some("123,456")
            );
            let row = build_change_event_db_row(
                &entry,
                "proj-1",
                None,
                DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
                None,
                now,
            );
            assert_eq!(row["projectId"], "proj-1");
            assert_eq!(row["eventType"], "deployment");
            assert!(row["_id"].as_str().is_some_and(|s| s.len() == 36));
            assert!(row["retentionDate"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(row["time"].as_str().is_some_and(|s| s.contains('.')));
        }

        let release_payload = json!({
            "action": "published",
            "release": {
                "id": 777,
                "tag_name": "v2.4.0",
                "name": "Checkout 2.4.0",
                "body": "Includes fix #88",
                "draft": false,
                "prerelease": false,
                "target_commitish": "main",
                "html_url": "https://github.com/acme/checkout/releases/tag/v2.4.0",
                "published_at": "2026-12-15T14:00:00Z"
            },
            "repository": { "html_url": "https://github.com/acme/checkout" }
        });
        let rel = parse_github_release(&release_payload);
        assert!(rel.is_some());
        if let Some(rel) = rel {
            let entry = build_release_change_entry(&repo, &rel, Some("deliv-2"), now);
            assert_eq!(entry.title, "Released checkout v2.4.0");
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::RELEASE_TAG)
                    .map(String::as_str),
                Some("v2.4.0")
            );
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::BRANCH)
                    .map(String::as_str),
                Some("main")
            );
            assert_eq!(
                entry
                    .attributes
                    .get(change_event_attr::PULL_REQUEST)
                    .map(String::as_str),
                Some("88")
            );
        }

        // Draft releases and transient deployment states are ignored.
        assert!(parse_github_release(&json!({
            "action": "published",
            "release": { "tag_name": "v1", "draft": true }
        }))
        .is_none());
        assert!(parse_github_deployment_status(&json!({
            "action": "created",
            "deployment": { "sha": "1a2b3c4" },
            "deployment_status": { "state": "in_progress" }
        }))
        .is_none());
    }

    fn entry(value: Value) -> Option<ParsedChangeEventEntry> {
        value.as_object().and_then(parse_change_event_entry)
    }

    fn time_of(time: Value) -> Option<String> {
        entry(json!({ "title": "Deploy", "time": time }))
            .and_then(|parsed| parsed.time)
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    }

    #[test]
    fn a_time_is_read_as_new_date_reads_it() {
        let at = |text: &str| Some(text.to_string());
        assert_eq!(time_of(json!("2024-01-15")), at("2024-01-15T00:00:00.000Z"));
        // Without an offset a date-time is the server's local time, UTC.
        assert_eq!(
            time_of(json!("2024-01-15 10:20:30")),
            at("2024-01-15T10:20:30.000Z")
        );
        assert_eq!(
            time_of(json!("Mon, 15 Jan 2024 10:20:30 GMT")),
            at("2024-01-15T10:20:30.000Z")
        );
        assert_eq!(
            time_of(json!("2024-01-15T10:20:30.123+02:00")),
            at("2024-01-15T08:20:30.123Z")
        );
        // A number written as a string is no date, nor is a blank or a word.
        for not_a_date in ["1705314030", "", "  ", "soon"] {
            assert_eq!(time_of(json!(not_a_date)), None, "{not_a_date:?}");
        }
        // A number is seconds below 10^12, else milliseconds.
        assert_eq!(
            time_of(json!(1_705_314_030)),
            at("2024-01-15T10:20:30.000Z")
        );
        assert_eq!(
            time_of(json!(1_705_314_030_123_u64)),
            at("2024-01-15T10:20:30.123Z")
        );
        assert_eq!(time_of(json!(true)), None);
        // `time ?? timestamp`.
        let parsed = entry(json!({ "title": "t", "time": null, "timestamp": "2024-01-15" }));
        assert!(parsed.and_then(|parsed| parsed.time).is_some());
    }

    #[test]
    fn a_release_address_is_no_field_a_pipeline_sets() {
        let parsed = entry(json!({
            "title": "Release",
            "url": "https://example.com/r/1",
            "releaseUrl": "https://example.com/r/2"
        }));
        assert_eq!(
            parsed.map(|parsed| parsed.attributes),
            Some(BTreeMap::new())
        );
    }

    #[test]
    fn numbers_are_written_and_values_cut_as_javascript_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parsed = entry(json!({
            "title": format!("{}\u{1F600}", "a".repeat(499)),
            "version": 1e21,
            "pullRequest": 12.5,
            "attributes": { "big": 1e21, "small": 0.000001, "whole": 42, "flag": false }
        }));
        let parsed = parsed.ok_or("an entry with a title")?;
        // 500 UTF-16 code units: the cut splits the emoji, which leaves U+FFFD.
        assert_eq!(parsed.title, format!("{}\u{FFFD}", "a".repeat(499)));
        let attribute = |key: &str| parsed.attributes.get(key).map(String::as_str);
        assert_eq!(attribute(change_event_attr::SERVICE_VERSION), Some("1e+21"));
        assert_eq!(attribute(change_event_attr::PULL_REQUEST), Some("12.5"));
        assert_eq!(attribute("big"), Some("1e+21"));
        assert_eq!(attribute("small"), Some("0.000001"));
        assert_eq!(attribute("whole"), Some("42"));
        assert_eq!(attribute("flag"), Some("false"));
        // A title of null with a name of null is no title, and no version makes one.
        assert!(entry(json!({ "title": null, "name": null, "version": "1.0" })).is_none());
        assert_eq!(
            entry(json!({ "title": null, "version": "1.0" })).map(|parsed| parsed.title),
            Some("Deploy 1.0".to_string())
        );
        Ok(())
    }

    #[test]
    fn an_event_out_of_its_window_keeps_the_time_it_was_sent_with_as_string_date_writes_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-12-19T10:00:00Z")?.with_timezone(&Utc);
        let row_of = |time: Value| {
            let parsed = entry(json!({ "title": "Deploy", "time": time }))?;
            Some(build_change_event_db_row(
                &parsed, "proj-1", None, 30, None, now,
            ))
        };
        let old = row_of(json!("2020-01-01T00:00:00Z")).ok_or("an old event")?;
        assert_eq!(
            old["attributes"][change_event_attr::ORIGINAL_TIME],
            "Wed Jan 01 2020 00:00:00 GMT+0000 (Coordinated Universal Time)"
        );
        assert_eq!(old["time"], format_clickhouse_datetime64(now));
        // 60.5 minutes ahead is past the hour: recorded as it arrived.
        let ahead = row_of(json!("2026-12-19T11:00:30Z")).ok_or("an event ahead")?;
        assert_eq!(ahead["time"], format_clickhouse_datetime64(now));
        assert_eq!(
            ahead["attributes"][change_event_attr::ORIGINAL_TIME],
            "Sat Dec 19 2026 11:00:30 GMT+0000 (Coordinated Universal Time)"
        );
        // An hour ahead exactly keeps its time.
        let hour = row_of(json!("2026-12-19T11:00:00Z")).ok_or("an event an hour ahead")?;
        assert!(hour["attributes"]
            .get(change_event_attr::ORIGINAL_TIME)
            .is_none());
        assert_ne!(hour["time"], format_clickhouse_datetime64(now));
        Ok(())
    }

    #[test]
    fn attribute_keys_are_sorted_as_javascript_sorts_strings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parsed = entry(json!({
            "title": "Deploy",
            "attributes": { "\u{FF5E}": "a", "\u{1F600}": "b", "z": "c" }
        }));
        let parsed = parsed.ok_or("an entry with a title")?;
        let row = build_change_event_db_row(&parsed, "proj-1", None, 30, None, Utc::now());
        // By UTF-16 code units the emoji's surrogate (0xD83D) comes before U+FF5E.
        assert_eq!(row["attributeKeys"], json!(["z", "\u{1F600}", "\u{FF5E}"]));
        Ok(())
    }

    #[test]
    fn public_change_event_parser_strips_reserved_prefix_and_promotes_top_level_fields() {
        let raw = json!({
            "version": "3.0.0",
            "commit": "abcdef123456",
            "environment": "staging",
            "branch": "release/3.0",
            "attributes": {
                "oneuptime.ai_run.id": "forged",
                "team": "payments",
                "retries": 2
            }
        });
        let entries = extract_change_event_entries(&raw);
        assert_eq!(entries.len(), 1);
        let parsed = parse_change_event_entry(entries[0]);
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p.title, "Deploy 3.0.0");
            assert_eq!(p.event_type, "deployment");
            assert!(!p.attributes.contains_key("oneuptime.ai_run.id"));
            assert_eq!(
                p.attributes.get("team").map(String::as_str),
                Some("payments")
            );
            assert_eq!(
                p.attributes
                    .get(change_event_attr::SERVICE_VERSION)
                    .map(String::as_str),
                Some("3.0.0")
            );
            assert_eq!(
                p.attributes
                    .get(change_event_attr::COMMIT_SHA)
                    .map(String::as_str),
                Some("abcdef123456")
            );
        }
    }

    #[test]
    fn extract_entries_service_name_and_attribute_edge_cases() {
        // Array, events wrapper, non-array events, empty object, primitive.
        assert_eq!(
            extract_change_event_entries(&json!([{"title": "a"}, 42, {"title": "b"}])).len(),
            2
        );
        assert_eq!(
            extract_change_event_entries(&json!({"events": [{"title": "c"}]})).len(),
            1
        );
        assert!(extract_change_event_entries(&json!({"events": "bad"})).is_empty());
        assert!(extract_change_event_entries(&json!({})).is_empty());
        assert!(extract_change_event_entries(&json!("scalar")).is_empty());

        // Service name precedence: pinned > entry > header > empty.
        let with_entry = json!({"serviceName": "  entry-svc  "})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            resolve_change_event_service_name(&with_entry, Some("hdr"), Some("  pinned  ")),
            "pinned"
        );
        assert_eq!(
            resolve_change_event_service_name(&with_entry, Some("hdr"), Some("   ")),
            "entry-svc"
        );
        let empty_obj = Map::new();
        assert_eq!(
            resolve_change_event_service_name(&empty_obj, Some(" hdr-svc "), None),
            "hdr-svc"
        );
        assert_eq!(
            resolve_change_event_service_name(&empty_obj, Some("  "), None),
            ""
        );

        // Attribute cap (MAX_CHANGE_EVENT_ATTRIBUTES), type fallback, description, non-scalar skip,
        // and explicit attribute winning over top-level field.
        let mut attrs = Map::new();
        attrs.insert(" ".to_string(), json!("blank-key"));
        attrs.insert("oneuptime.secret".to_string(), json!("stripped"));
        attrs.insert("nested".to_string(), json!({"skip": true}));
        attrs.insert("service.version".to_string(), json!("explicit-v1"));
        for idx in 0..(MAX_CHANGE_EVENT_ATTRIBUTES + 5) {
            attrs.insert(format!("z{idx:03}"), json!(format!("v{idx}")));
        }
        let parsed = entry(json!({
            "type": "  CONFIG-CHANGE  ",
            "title": "  Rotate key  ",
            "description": "  rotated staging key  ",
            "version": "ignored-by-explicit-attr",
            "attributes": attrs
        }));
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p.event_type, "config-change");
            assert_eq!(p.description, "rotated staging key");
            assert_eq!(
                p.attributes.get("service.version").map(String::as_str),
                Some("explicit-v1")
            );
            assert!(!p.attributes.contains_key("nested"));
            assert!(!p.attributes.contains_key("oneuptime.secret"));
            assert_eq!(p.attributes.len(), MAX_CHANGE_EVENT_ATTRIBUTES);
        }

        // Row builder with entity and system_attributes.
        let p = entry(json!({"title": "Deploy"})).unwrap_or_else(|| ParsedChangeEventEntry {
            time: None,
            event_type: "deployment".into(),
            title: "Deploy".into(),
            description: String::new(),
            attributes: BTreeMap::new(),
        });
        let entity = ChangeEventEntityRef {
            primary_entity_id: "svc-1".into(),
            primary_entity_type: "Service".into(),
        };
        let sys = BTreeMap::from([("oneuptime.change.source".to_string(), "api".to_string())]);
        let row = build_change_event_db_row(&p, "proj-1", Some(&entity), 0, Some(&sys), Utc::now());
        assert_eq!(row["primaryEntityId"], "svc-1");
        assert_eq!(row["primaryEntityType"], "Service");
        assert_eq!(row["attributes"]["oneuptime.change.source"], "api");
    }

    #[test]
    fn github_deployment_and_release_edge_cases_cover_rollback_inactive_failure_and_pr_caps() {
        let now = Utc::now();
        let repo = GitHubChangeRepository {
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
        };

        // Ignored actions and bad SHA.
        assert!(parse_github_deployment_status(&json!({"action": "edited"})).is_none());
        assert!(parse_github_deployment_status(&json!({
            "action": "created",
            "deployment": {"sha": "not-hex"},
            "deployment_status": {"state": "success"}
        }))
        .is_none());
        assert!(parse_github_release(&json!({"action": "created"})).is_none());

        // Rollback via task name + previous_commit_sha + string IDs + >20 PRs + missing repo URL/desc.
        let many_prs: String = (0..25).map(|n| format!(" #{n}")).collect();
        let rollback_payload = json!({
            "action": "created",
            "deployment": {
                "id": "101",
                "sha": "abcdef1234567890",
                "ref": "abcdef1234567890",
                "task": "deploy:rollback",
                "payload": {
                    "previous_commit_sha": "1234567890abcdef"
                }
            },
            "deployment_status": {
                "id": "0",
                "state": "success",
                "environment_url": "https://prod.example",
                "description": format!("foo#999 bar#0 {many_prs}")
            }
        });
        let ds = parse_github_deployment_status(&rollback_payload);
        assert!(ds.is_some());
        if let Some(mut ds) = ds {
            assert!(ds.is_rollback);
            assert_eq!(ds.deployment_id, Some(101));
            assert_eq!(ds.deployment_status_id, None);
            assert_eq!(ds.pull_request_numbers.len(), MAX_PULL_REQUESTS_ON_CHANGE);

            let e_ok = build_deployment_status_change_entry(&repo, &ds, Some(" "), now);
            assert_eq!(e_ok.event_type, "rollback");
            assert!(e_ok.title.starts_with("Rolled back api to "));
            assert_eq!(
                e_ok.attributes
                    .get(change_event_attr::IS_ROLLBACK)
                    .map(String::as_str),
                Some("true")
            );
            assert_eq!(
                e_ok.attributes
                    .get(change_event_attr::PREVIOUS_COMMIT_SHA)
                    .map(String::as_str),
                Some("1234567890abcdef")
            );
            assert!(!e_ok.attributes.contains_key(change_event_attr::BRANCH));
            assert_eq!(
                e_ok.attributes
                    .get(change_event_attr::REPOSITORY_URL)
                    .map(String::as_str),
                Some("https://github.com/acme/api")
            );

            // Inactive & failure states with no description or git_ref -> fallback short SHA + default description.
            ds.is_rollback = false;
            ds.description = None;
            ds.git_ref = None;
            ds.state = "inactive".to_string();
            let e_inact = build_deployment_status_change_entry(&repo, &ds, None, now);
            assert!(e_inact.title.contains("deactivated"));
            assert!(e_inact.description.contains("GitHub deployment status"));
            assert_eq!(
                e_inact
                    .attributes
                    .get(change_event_attr::STATUS)
                    .map(String::as_str),
                Some("cancelled")
            );

            ds.state = "failure".to_string();
            let e_fail = build_deployment_status_change_entry(&repo, &ds, None, now);
            assert!(e_fail.title.contains("Deployment failed"));
            assert_eq!(
                e_fail
                    .attributes
                    .get(change_event_attr::STATUS)
                    .map(String::as_str),
                Some("failed")
            );
        }

        // Release with commit SHA target_commitish, blank name (falls back to tag_name), no body, no repo URL.
        let rel_payload = json!({
            "action": "released",
            "release": {
                "id": "555",
                "tag_name": "v1.2.3",
                "name": "   ",
                "target_commitish": "deadbeef1234"
            }
        });
        let rel = parse_github_release(&rel_payload);
        assert!(rel.is_some());
        if let Some(rel) = rel {
            assert_eq!(rel.name, "v1.2.3");
            assert_eq!(rel.commit_sha.as_deref(), Some("deadbeef1234"));
            assert_eq!(rel.branch, None);
            let built = build_release_change_entry(&repo, &rel, None, now);
            assert_eq!(
                built
                    .attributes
                    .get(change_event_attr::COMMIT_SHA)
                    .map(String::as_str),
                Some("deadbeef1234")
            );
            assert!(built.description.contains("GitHub release v1.2.3"));
        }
    }

    #[tokio::test]
    async fn write_and_buffer_change_events_serialize_ndjson_rows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parsed = entry(json!({"title": "Deploy v9"})).ok_or("parsed entry")?;

        // Test append_change_event_to_buffer via LocalDiskWal.
        let dir = tempfile::tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
        let buffered =
            append_change_event_to_buffer(&wal, "proj-wal", &parsed, None, 30, None).await?;
        assert_eq!(buffered["projectId"], "proj-wal");
        let records = wal.read_all_sync()?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].1.table, "ChangeEventV1");

        // Test write_change_event_to_clickhouse against mock HTTP server.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = Arc::clone(&seen);
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        seen_clone
                            .lock()
                            .push(String::from_utf8_lossy(&raw).into_owned());
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        break;
                    }
                }
            }
        });
        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        let written =
            write_change_event_to_clickhouse(&client, "proj-ch", &parsed, None, 30, None).await?;
        assert_eq!(written["projectId"], "proj-ch");
        assert_eq!(seen.lock().len(), 1);
        server.abort();
        Ok(())
    }
}
