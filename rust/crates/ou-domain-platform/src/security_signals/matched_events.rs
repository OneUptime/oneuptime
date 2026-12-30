//! The events a detection keeps of what it matched (#9619), as Node's
//! `Types/SecurityCase/SecurityDetectionMatchedEvents.ts` and
//! `Server/Utils/SecurityCase/SecurityDetectionMatchedEventsReader.ts` keep and read them: a
//! compact snapshot of each event, at most 25 and 64 KB a detection, and how many of the
//! matches each request outcome had - so the case shows what matched after the events pass
//! their retention or the rule changes.

use crate::security_data_hooks::network_address_block::{AddressFamily, NetworkAddressBlock};
use crate::threat_intel::range_sql::{
    address_family_sql, canonical_observable_sql, range_network_sql,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The most events a detection keeps (`SECURITY_DETECTION_MATCHED_EVENTS_MAX`).
pub const MATCHED_EVENTS_MAX: usize = 25;
/// The most bytes they take (`SECURITY_DETECTION_MATCHED_EVENTS_MAX_BYTES`).
pub const MATCHED_EVENTS_MAX_BYTES: usize = 64 * 1024;
/// The detections one firing's read keeps events for in full.
const FIRING_DETECTIONS: usize = 40;

const TEXT_MAX_LENGTH: usize = 1000;
const VALUE_MAX_LENGTH: usize = 300;
const LIST_MAX: usize = 20;
const ATTRIBUTES_MAX: usize = 40;
const ATTRIBUTE_VALUE_MAX_LENGTH: usize = 500;
const SNAPSHOT_TEXT_MAX_LENGTH: usize = 4000;
const SNAPSHOT_LIST_MAX: usize = 100;

/// The attributes a kept event shows first (`SECURITY_DETECTION_MATCHED_EVENT_KEY_ATTRIBUTES`).
const KEY_ATTRIBUTES: [&str; 16] = [
    "oneuptime.request.client_address_trust",
    "oneuptime.request.forwarded_by",
    "oneuptime.request.claimed_client_address",
    "oneuptime.request.claimed_client_address_from",
    "url.original",
    "http.route",
    "http.request.method",
    "http.response.status_code",
    "oneuptime.request.span_id",
    "oneuptime.exception.fingerprint",
    "oneuptime.exception.type",
    "oneuptime.log.id",
    "oneuptime.log.service",
    "oneuptime.log.resource.id",
    "oneuptime.log.resource.type",
    "oneuptime.log.format",
];

/// The security event columns a kept event is read from (`SECURITY_CASE_EVENT_SNAPSHOT_COLUMNS`).
pub const SNAPSHOT_COLUMNS: [&str; 29] = [
    "time",
    "eventUid",
    "primaryEntityId",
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
    "targetPort",
    "processName",
    "processCommandLine",
    "observables",
    "mitreTactics",
    "mitreTechniques",
    "attributes",
    "traceId",
    "spanId",
    "sessionId",
    "requestOutcome",
];

/// What a detection keeps of the events it matched.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchedEvents {
    /// The events, each a compact snapshot (a JSON object).
    pub events: Vec<Map<String, Value>>,
    /// How many matches each request outcome had.
    pub outcomes: BTreeMap<String, u64>,
}

impl MatchedEvents {
    /// As the `matchedEvents` column keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "events": self.events.iter().cloned().map(Value::Object).collect::<Vec<_>>(),
            "outcomes": self.outcomes,
        })
    }
}

/// One group's share of what a firing keeps (`getSecurityDetectionMatchedEventsShare`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchedEventsShare {
    /// Events kept.
    pub max_events: usize,
    /// Bytes they take.
    pub max_bytes: usize,
}

/// The share each of `group_count` groups of one firing keeps.
pub fn matched_events_share(group_count: usize) -> MatchedEventsShare {
    let groups = group_count.max(1);
    MatchedEventsShare {
        max_events: (MATCHED_EVENTS_MAX * FIRING_DETECTIONS / groups).clamp(1, MATCHED_EVENTS_MAX),
        max_bytes: (MATCHED_EVENTS_MAX_BYTES * FIRING_DETECTIONS / groups)
            .clamp(1, MATCHED_EVENTS_MAX_BYTES),
    }
}

fn cut(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return text.to_string();
    }
    String::from_utf16_lossy(&units[..max])
}

fn read_text(value: Option<&Value>, max: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    };
    cut(&text, max)
}

fn read_list(value: Option<&Value>, max_items: usize, max_len: usize) -> Vec<Value> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut list: Vec<String> = Vec::new();
    for item in items {
        let text = read_text(Some(item), SNAPSHOT_TEXT_MAX_LENGTH);
        if !text.is_empty() && !list.contains(&text) {
            list.push(text);
        }
        if list.len() >= SNAPSHOT_LIST_MAX {
            break;
        }
    }
    list.into_iter()
        .take(max_items)
        .map(|text| Value::String(cut(&text, max_len)))
        .collect()
}

/// A ClickHouse or ISO time as an ISO string, `""` when it is none (`readTime`).
pub fn read_time_iso(value: Option<&Value>) -> String {
    let Some(Value::String(text)) = value else {
        return String::new();
    };
    if text.is_empty() {
        return String::new();
    }
    parse_time(text)
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(at.with_timezone(&Utc));
    }
    ou_db_ch::parse_datetime_str(trimmed).ok()
}

fn read_port(value: Option<&Value>) -> Value {
    let port = match value {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    match port {
        Some(port) if (1..=65535).contains(&port) => json!(port),
        _ => Value::Null,
    }
}

fn compact_attributes(value: Option<&Value>) -> Map<String, Value> {
    let mut kept = Map::new();
    let Some(Value::Object(attributes)) = value else {
        return kept;
    };
    let mut keys: Vec<&str> = KEY_ATTRIBUTES
        .iter()
        .copied()
        .filter(|key| {
            attributes
                .get(*key)
                .is_some_and(|v| !read_text(Some(v), 1).is_empty())
        })
        .collect();
    let mut rest: Vec<&str> = attributes
        .keys()
        .map(String::as_str)
        .filter(|key| !KEY_ATTRIBUTES.contains(key))
        .collect();
    rest.sort_unstable();
    keys.extend(rest);
    for key in keys {
        if kept.len() >= ATTRIBUTES_MAX {
            break;
        }
        let text = read_text(attributes.get(key), ATTRIBUTE_VALUE_MAX_LENGTH);
        if !key.is_empty() && !text.is_empty() {
            kept.insert(key.to_string(), Value::String(text));
        }
    }
    kept
}

/// A security event row (or a kept event) as a detection keeps it; `None` for a row with
/// neither an id nor a time (`buildSecurityDetectionMatchedEvent`).
pub fn build_matched_event(row: &Map<String, Value>) -> Option<Map<String, Value>> {
    let time = read_time_iso(row.get("time"));
    let event_uid = read_text(row.get("eventUid"), VALUE_MAX_LENGTH);
    if event_uid.is_empty() && time.is_empty() {
        return None;
    }
    let value = |column: &str| json!(read_text(row.get(column), VALUE_MAX_LENGTH));
    let text = |column: &str| json!(read_text(row.get(column), TEXT_MAX_LENGTH));
    let source = row.get("primaryEntityId").or_else(|| row.get("sourceId"));
    let mut event = Map::new();
    event.insert("time".into(), json!(time));
    event.insert("eventUid".into(), json!(event_uid));
    event.insert(
        "sourceId".into(),
        json!(read_text(source, VALUE_MAX_LENGTH)),
    );
    for column in [
        "severityName",
        "className",
        "categoryName",
        "activityName",
        "statusName",
    ] {
        event.insert(column.into(), value(column));
    }
    event.insert("message".into(), text("message"));
    for column in [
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
        event.insert(column.into(), value(column));
    }
    event.insert("targetPort".into(), read_port(row.get("targetPort")));
    event.insert("processName".into(), value("processName"));
    event.insert("processCommandLine".into(), text("processCommandLine"));
    for column in ["observables", "mitreTactics", "mitreTechniques"] {
        event.insert(
            column.into(),
            Value::Array(read_list(row.get(column), LIST_MAX, VALUE_MAX_LENGTH)),
        );
    }
    event.insert(
        "attributes".into(),
        Value::Object(compact_attributes(row.get("attributes"))),
    );
    event.insert("traceId".into(), json!(read_text(row.get("traceId"), 100)));
    event.insert("spanId".into(), json!(read_text(row.get("spanId"), 100)));
    event.insert(
        "sessionId".into(),
        json!(read_text(row.get("sessionId"), 200)),
    );
    event.insert(
        "requestOutcome".into(),
        json!(read_text(row.get("requestOutcome"), 100)),
    );
    event.insert("hunt".into(), Value::Null);
    event.insert(
        "retentionDate".into(),
        json!(read_time_iso(row.get("retentionDate"))),
    );
    Some(event)
}

fn identity_of(event: &Map<String, Value>) -> String {
    let uid = event.get("eventUid").and_then(Value::as_str).unwrap_or("");
    if !uid.is_empty() {
        return format!("uid:{uid}");
    }
    let time = event.get("time").and_then(Value::as_str).unwrap_or("");
    let message = event.get("message").and_then(Value::as_str).unwrap_or("");
    format!("at:{time}:{message}")
}

fn time_of(event: &Map<String, Value>) -> i64 {
    event
        .get("time")
        .and_then(Value::as_str)
        .and_then(parse_time)
        .map_or(i64::MAX, |at| at.timestamp_millis())
}

fn json_length(value: &Value) -> usize {
    value.to_string().encode_utf16().count()
}

/// What a detection keeps once a firing's events join what it kept: the kept first, then the
/// firing's, earliest first, each once, up to the share's events and bytes; the outcomes added
/// up (`keepSecurityDetectionMatchedEvents`).
pub fn keep_matched_events(
    kept: Option<&MatchedEvents>,
    firing: &MatchedEvents,
    share: Option<MatchedEventsShare>,
) -> MatchedEvents {
    let max_events = share.map_or(MATCHED_EVENTS_MAX, |s| {
        s.max_events.clamp(1, MATCHED_EVENTS_MAX)
    });
    let max_bytes = share.map_or(MATCHED_EVENTS_MAX_BYTES, |s| {
        s.max_bytes.clamp(1, MATCHED_EVENTS_MAX_BYTES)
    });
    let mut events: Vec<Map<String, Value>> = kept.map(|k| k.events.clone()).unwrap_or_default();
    let mut seen: BTreeSet<String> = events.iter().map(identity_of).collect();
    let mut bytes = json_length(&Value::Array(
        events.iter().cloned().map(Value::Object).collect(),
    ));
    let mut added: Vec<&Map<String, Value>> = firing.events.iter().collect();
    added.sort_by_key(|event| time_of(event));
    for event in added {
        if events.len() >= max_events {
            break;
        }
        let identity = identity_of(event);
        if seen.contains(&identity) {
            continue;
        }
        let size = json_length(&Value::Object(event.clone())) + 1;
        if !events.is_empty() && bytes + size > max_bytes {
            break;
        }
        seen.insert(identity);
        events.push(event.clone());
        bytes += size;
    }
    let mut outcomes: BTreeMap<String, u64> = BTreeMap::new();
    for source in [kept.map(|k| &k.outcomes), Some(&firing.outcomes)]
        .into_iter()
        .flatten()
    {
        for (outcome, count) in source {
            if *count > 0 {
                *outcomes.entry(outcome.clone()).or_insert(0) += count;
            }
        }
    }
    MatchedEvents { events, outcomes }
}

/// What a stored `matchedEvents` column holds; `None` when it holds nothing
/// (`readSecurityDetectionMatchedEvents`).
pub fn read_matched_events(value: Option<&Value>) -> Option<MatchedEvents> {
    let record = value?.as_object()?;
    let mut events = Vec::new();
    if let Some(Value::Array(items)) = record.get("events") {
        for item in items {
            if let Some(stored) = item.as_object() {
                if let Some(event) = build_matched_event(stored) {
                    if events.len() < MATCHED_EVENTS_MAX {
                        events.push(event);
                    }
                }
            }
        }
    }
    let mut outcomes = BTreeMap::new();
    if let Some(Value::Object(stored)) = record.get("outcomes") {
        for (outcome, count) in stored {
            let count = count.as_f64().unwrap_or(0.0);
            if count.is_finite() && count >= 1.0 {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                outcomes.insert(outcome.clone(), count.trunc() as u64);
            }
        }
    }
    if events.is_empty() && outcomes.is_empty() {
        return None;
    }
    Some(MatchedEvents { events, outcomes })
}

/// The read of the events behind each of a firing's groups: the rule's condition, by its group
/// expression, over `[start, end)` (`MatchedEventsRead`).
#[derive(Debug, Clone)]
pub struct MatchedEventsRead<'a> {
    /// The ClickHouse database.
    pub database: &'a str,
    /// The project.
    pub project_id: &'a str,
    /// From.
    pub start: DateTime<Utc>,
    /// Up to, not including.
    pub end: DateTime<Utc>,
    /// The condition the run read with, restrictions included.
    pub condition: &'a Statement,
    /// What the run grouped by; `None` for a rule that groups nothing.
    pub group_expression: Option<&'a Statement>,
    /// The groups' values.
    pub group_values: &'a [String],
    /// Group by each of an event's observables, written as a threat intel feed's indicators are
    /// kept, in place of `group_expression`: the event is kept under each indicator it carries
    /// (`groupByObservable`).
    pub group_by_observable: bool,
    /// With `group_by_observable`: the address ranges among the groups, each one's group value
    /// its text (`groupRanges`), and the addresses inside them the source saw, written as
    /// indicators are kept (`groupRangeAddresses`). An event naming one of those addresses is
    /// kept under the first range that holds it.
    pub group_ranges: &'a [NetworkAddressBlock],
    /// See `group_ranges`.
    pub group_range_addresses: &'a [String],
    /// Event classes the source never reads, such as its own Detection Findings
    /// (`excludeClassUids`).
    pub exclude_class_uids: &'a [i64],
}

impl MatchedEventsRead<'_> {
    /// Whether the read keeps events by group (`groupExpression || groupByObservable`).
    pub fn is_grouped(&self) -> bool {
        self.group_expression.is_some() || self.group_by_observable
    }

    /// How many groups the read keeps events for: the ones it names, once each, or the one group
    /// of a source that does not group (`getMatchedEventsReadGroupCount`).
    pub fn group_count(&self) -> usize {
        if !self.is_grouped() {
            return 1;
        }
        self.group_values
            .iter()
            .collect::<BTreeSet<&String>>()
            .len()
    }
}

/// The first address of a range, as text the database reads: "198.51.100.0", "2001:db8::"
/// (`getRangeNetworkText`).
pub fn range_network_text(block: &NetworkAddressBlock) -> &str {
    block
        .text
        .split_once('/')
        .map_or(block.text.as_str(), |(network, _)| network)
}

/// The text of the first of `ranges` that holds `address`, '' for none: how the events a match
/// keeps are each filed under their range (`buildFirstRangeHoldingSql`).
pub fn push_first_range_holding(
    stmt: &mut Statement,
    address: &str,
    ranges: &[NetworkAddressBlock],
) {
    stmt.push_sql(&format!(
        "arrayFirst((__range_text, __range_network, __range_family, __range_length) -> __range_family = {} AND {} = {}, ",
        address_family_sql(address),
        range_network_sql(address, "__range_family", "__range_length"),
        range_network_sql("__range_network", "__range_family", "__range_length"),
    ));
    // A feed's ranges are indicators, which no record ClickHouse keeps may hold.
    let texts: Vec<String> = ranges.iter().map(|range| range.text.clone()).collect();
    let networks: Vec<String> = ranges
        .iter()
        .map(|range| range_network_text(range).to_string())
        .collect();
    stmt.push_text_array_param(&texts, ParamOptions::keep_out_of_plan());
    stmt.push_sql(", ");
    stmt.push_text_array_param(&networks, ParamOptions::keep_out_of_plan());
    stmt.push_sql(", ");
    let families: Vec<String> = ranges
        .iter()
        .map(|range| match range.family {
            AddressFamily::V4 => "4".to_string(),
            AddressFamily::V6 => "6".to_string(),
        })
        .collect();
    stmt.push_param(ChParamType::ArrayInt32, format!("[{}]", families.join(",")));
    stmt.push_sql(", ");
    let lengths: Vec<String> = ranges
        .iter()
        .map(|range| range.prefix_length.to_string())
        .collect();
    stmt.push_param(ChParamType::ArrayInt32, format!("[{}]", lengths.join(",")));
    stmt.push_sql(")");
}

fn push_from_where(stmt: &mut Statement, read: &MatchedEventsRead<'_>) {
    stmt.push_sql(" FROM ");
    stmt.push_identifier(read.database);
    stmt.push_sql(".SecurityEventItemV1");
    if read.group_by_observable {
        stmt.push_sql(" ARRAY JOIN observables AS keptObservable");
    }
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, read.project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.start),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.end),
    );
    stmt.push_sql(" AND (");
    stmt.append(read.condition);
    stmt.push_sql(")");
    for class_uid in read.exclude_class_uids {
        // The code's own numbers.
        stmt.push_sql(&format!(" AND classUid != {class_uid}"));
    }
    if read.is_grouped() {
        // People and addresses: no record ClickHouse keeps of the query may hold them.
        stmt.push_sql(" AND has(");
        stmt.push_text_array_param(read.group_values, ParamOptions::keep_out_of_plan());
        stmt.push_sql(", ");
        push_group(stmt, read);
        stmt.push_sql(")");
    }
}

/// What each event is kept under (`getGroupExpression`).
fn push_group(stmt: &mut Statement, read: &MatchedEventsRead<'_>) {
    if read.group_by_observable {
        let canonical = canonical_observable_sql("keptObservable");
        if read.group_ranges.is_empty() || read.group_range_addresses.is_empty() {
            stmt.push_sql(&canonical);
            return;
        }
        stmt.push_sql("if(has(");
        stmt.push_text_array_param(read.group_values, ParamOptions::keep_out_of_plan());
        stmt.push_sql(&format!(", {canonical}), {canonical}, if(has("));
        // The events' own addresses: no record ClickHouse keeps may hold them.
        stmt.push_text_array_param(read.group_range_addresses, ParamOptions::keep_out_of_plan());
        stmt.push_sql(&format!(", {canonical}), "));
        push_first_range_holding(stmt, "keptObservable", read.group_ranges);
        stmt.push_sql(", ''))");
        return;
    }
    match read.group_expression {
        Some(group) => {
            stmt.append(group);
        }
        None => {
            stmt.push_sql("''");
        }
    }
}

/// The statement of each group's earliest `limit_per_group` events (`buildMatchedEventsStatement`).
pub fn matched_events_statement(read: &MatchedEventsRead<'_>, limit_per_group: usize) -> Statement {
    let limit = limit_per_group.max(1);
    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_sql(&SNAPSHOT_COLUMNS.join(", "));
    stmt.push_sql(", retentionDate, ");
    push_group(&mut stmt, read);
    stmt.push_sql(" AS keptGroup");
    push_from_where(&mut stmt, read);
    stmt.push_sql(" ORDER BY time ASC LIMIT ");
    stmt.push_param(ChParamType::Int64, limit.to_string());
    stmt.push_sql(" BY keptGroup LIMIT ");
    stmt.push_param(
        ChParamType::Int64,
        (limit * read.group_values.len().max(1)).to_string(),
    );
    stmt
}

/// The statement of how many of each group's matches each request outcome had
/// (`buildMatchedOutcomesStatement`).
pub fn matched_outcomes_statement(read: &MatchedEventsRead<'_>) -> Statement {
    let mut stmt = Statement::from_sql("SELECT ");
    push_group(&mut stmt, read);
    stmt.push_sql(" AS keptGroup, requestOutcome, count() AS matched");
    push_from_where(&mut stmt, read);
    stmt.push_sql(" GROUP BY keptGroup, requestOutcome");
    stmt
}

/// What each group keeps of the rows the two statements read (`readMatchedEventsRows`).
pub fn read_matched_events_rows(
    event_rows: &[Value],
    outcome_rows: &[Value],
    share: MatchedEventsShare,
) -> BTreeMap<String, MatchedEvents> {
    let mut events: BTreeMap<String, Vec<Map<String, Value>>> = BTreeMap::new();
    let mut outcomes: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for row in event_rows {
        let Some(row) = row.as_object() else {
            continue;
        };
        let group = read_text(row.get("keptGroup"), usize::MAX);
        let Some(event) = build_matched_event(row) else {
            continue;
        };
        let list = events.entry(group).or_default();
        if list.len() < share.max_events {
            list.push(event);
        }
    }
    for row in outcome_rows {
        let Some(row) = row.as_object() else {
            continue;
        };
        let group = read_text(row.get("keptGroup"), usize::MAX);
        let outcome = row
            .get("requestOutcome")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let count = match row.get("matched") {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
            Some(Value::String(s)) => s.parse::<u64>().unwrap_or(0),
            _ => 0,
        };
        if count == 0 {
            continue;
        }
        *outcomes
            .entry(group)
            .or_default()
            .entry(outcome)
            .or_insert(0) += count;
    }
    let groups: BTreeSet<String> = events.keys().chain(outcomes.keys()).cloned().collect();
    groups
        .into_iter()
        .map(|group| {
            let firing = MatchedEvents {
                events: events.remove(&group).unwrap_or_default(),
                outcomes: outcomes.remove(&group).unwrap_or_default(),
            };
            let kept = keep_matched_events(None, &firing, Some(share));
            (group, kept)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_data_hooks::network_address_block;

    fn event(uid: &str, time: &str) -> Map<String, Value> {
        let row = json!({ "eventUid": uid, "time": time, "message": "m" });
        build_matched_event(row.as_object().unwrap_or(&Map::new())).unwrap_or_default()
    }

    #[test]
    fn a_firing_adds_its_events_once_earliest_first_and_its_outcomes_add_up() {
        let kept = MatchedEvents {
            events: vec![event("a", "2026-01-01 00:00:02.000")],
            outcomes: BTreeMap::from([("Blocked".to_string(), 2)]),
        };
        let firing = MatchedEvents {
            events: vec![
                event("c", "2026-01-01 00:00:09.000"),
                event("a", "2026-01-01 00:00:02.000"),
                event("b", "2026-01-01 00:00:01.000"),
            ],
            outcomes: BTreeMap::from([("Blocked".to_string(), 1), ("Served".to_string(), 3)]),
        };
        let merged = keep_matched_events(Some(&kept), &firing, None);
        let uids: Vec<&str> = merged
            .events
            .iter()
            .filter_map(|e| e.get("eventUid").and_then(Value::as_str))
            .collect();
        assert_eq!(uids, vec!["a", "b", "c"]);
        assert_eq!(merged.outcomes.get("Blocked"), Some(&3));
        assert_eq!(merged.outcomes.get("Served"), Some(&3));
        let back = read_matched_events(Some(&merged.to_json()));
        assert_eq!(back.map(|m| m.events.len()), Some(3));
    }

    /// The users and addresses a detection groups by are in no text ClickHouse logs.
    #[test]
    fn the_events_of_a_group_are_read_without_writing_down_whom_it_is_about() {
        let condition = Statement::from_sql("1 = 1");
        let group = Statement::from_sql("principalUser");
        let named = ["ana@example.com".to_string(), "203.0.113.7".to_string()];
        let ranges: Vec<NetworkAddressBlock> = network_address_block::parse("198.51.100.0/24")
            .into_iter()
            .collect();
        for group_by_observable in [false, true] {
            let read = MatchedEventsRead {
                database: "oneuptime",
                project_id: "p1",
                start: Utc::now(),
                end: Utc::now(),
                condition: &condition,
                group_expression: Some(&group),
                group_values: &named,
                group_by_observable,
                group_ranges: &ranges,
                group_range_addresses: &named,
                exclude_class_uids: &[],
            };
            for statement in [
                matched_events_statement(&read, 10),
                matched_outcomes_statement(&read),
            ] {
                for value in &named {
                    let mut sent = statement.params.values().chain([&statement.sql]);
                    assert!(!sent.any(|sent| sent.contains(value.as_str())), "{value}");
                }
            }
        }
    }

    #[test]
    fn a_share_divides_a_firing_between_its_groups() {
        assert_eq!(matched_events_share(1).max_events, MATCHED_EVENTS_MAX);
        assert_eq!(matched_events_share(100).max_events, 10);
        assert_eq!(matched_events_share(5000).max_events, 1);
    }
}
