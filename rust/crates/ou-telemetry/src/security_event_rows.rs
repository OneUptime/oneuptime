//! A security event as the row ClickHouse keeps of it (`SecurityEventRow.ts`): filed under a
//! service of its project, under a time-ordered id, and kept as long as that service or the
//! project says. Whatever stores security events makes its rows here.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_security::log_parsers::helpers::{fold_resource_id_observables, get_resource_id_match_key};
use ou_security::log_parsers::log_line::SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A source time older than this is not kept: the row is stamped with when it was stored
/// (`MAX_SECURITY_EVENT_AGE_IN_DAYS`).
pub const MAX_SECURITY_EVENT_AGE_IN_DAYS: i64 = 366;
/// Nor one more than this ahead of now (`MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES`).
pub const MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES: i64 = 60;
/// The product that the events of **Send a test attack** name (`SETUP_TEST_PRODUCT_NAME`). They
/// are the test's alone: no other rule, no threat intel feed and no monitor counts them, and no
/// SIEM is sent them.
pub const SETUP_TEST_PRODUCT_NAME: &str = "OneUptime setup test";
/// A trace, span or session id longer than this is no id (`MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH`).
const MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH: usize = 128;

/// The service a pipeline's rows are filed under, and how long they are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryServiceMetadata {
    /// The service's id: the rows' `primaryEntityId`.
    pub service_id: Uuid,
    /// The rows' `primaryEntityType`.
    pub entity_type: &'static str,
    /// The days its security events are kept.
    pub retention_days: i64,
}

/// Whether a row keeps `time`, or is stamped with when it is stored instead: a time older than
/// a year or more than an hour ahead is not kept (`isSecurityEventTimeKept`).
pub fn is_security_event_time_kept(time: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let age_days = (now - time).num_days();
    let ahead_minutes = (time - now).num_seconds() as f64 / 60.0;
    age_days <= MAX_SECURITY_EVENT_AGE_IN_DAYS
        && ahead_minutes <= MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES as f64
}

/// A row's `_id`: time-ordered, as Node's `ObjectID.generateTimeOrdered` makes them.
pub fn time_ordered_id() -> String {
    Uuid::now_v7().to_string()
}

/// When a row stored `now` for `retention_days` days is dropped, as ClickHouse keeps it.
pub fn retention_date(now: DateTime<Utc>, retention_days: i64) -> String {
    format_clickhouse_datetime(now + Duration::days(retention_days.max(1)))
}

fn telemetry_id(value: Option<&String>) -> String {
    let id = value.map(|v| v.trim()).unwrap_or("");
    if id.chars().count() > MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH {
        String::new()
    } else {
        id.to_string()
    }
}

fn attribute_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A normalized security event as its `SecurityEventItemV1` row, stored `now` under `service`
/// (`buildSecurityEventDbRow`): a time older than a year or an hour ahead is replaced by when it
/// was stored, the original kept in `oneuptime.original_time`; the cloud resource attribute and
/// the observables' Azure resource IDs by their keys; ids of the trace, span and session trimmed.
pub fn build_security_event_row(
    event: &NormalizedEvent,
    project_id: Uuid,
    service: &TelemetryServiceMetadata,
    now: DateTime<Utc>,
) -> Value {
    let mut attributes: Map<String, Value> = Map::new();
    for (key, value) in &event.attributes {
        attributes.insert(key.clone(), Value::String(attribute_text(value)));
    }
    let mut time = event.time;
    if !is_security_event_time_kept(time, now) {
        attributes.insert(
            "oneuptime.original_time".to_string(),
            Value::String(event.time.to_rfc3339()),
        );
        time = now;
    }
    if let Some(Value::String(resource)) = attributes.get(SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE) {
        let key = get_resource_id_match_key(resource);
        attributes.insert(
            SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE.to_string(),
            Value::String(key),
        );
    }
    let mut keys: Vec<String> = attributes.keys().cloned().collect();
    keys.sort();
    let mut row = Map::new();
    row.insert("_id".into(), json!(time_ordered_id()));
    row.insert("createdAt".into(), json!(format_clickhouse_datetime(now)));
    row.insert("projectId".into(), json!(project_id.to_string()));
    row.insert(
        "primaryEntityId".into(),
        json!(service.service_id.to_string()),
    );
    row.insert("primaryEntityType".into(), json!(service.entity_type));
    row.insert("time".into(), json!(format_clickhouse_datetime64(time)));
    row.insert("eventUid".into(), json!(event.event_uid));
    row.insert("categoryUid".into(), json!(event.category_uid));
    row.insert("categoryName".into(), json!(event.category_name));
    row.insert("classUid".into(), json!(event.class_uid));
    row.insert("className".into(), json!(event.class_name));
    row.insert("activityName".into(), json!(event.activity_name));
    row.insert("severityId".into(), json!(event.severity_id));
    row.insert("severityName".into(), json!(event.severity_name));
    row.insert("statusName".into(), json!(event.status_name));
    row.insert("message".into(), json!(event.message));
    row.insert("vendorName".into(), json!(event.vendor_name));
    row.insert("productName".into(), json!(event.product_name));
    row.insert("ruleId".into(), json!(event.rule_id));
    row.insert("ruleName".into(), json!(event.rule_name));
    row.insert("mitreTactics".into(), json!(event.mitre_tactics));
    row.insert("mitreTechniques".into(), json!(event.mitre_techniques));
    row.insert("principalUser".into(), json!(event.principal_user));
    row.insert("principalHost".into(), json!(event.principal_host));
    row.insert("principalIp".into(), json!(event.principal_ip));
    row.insert("principalProcess".into(), json!(event.principal_process));
    row.insert("processName".into(), json!(event.process_name));
    row.insert("processPath".into(), json!(event.process_path));
    row.insert(
        "processCommandLine".into(),
        json!(event.process_command_line),
    );
    row.insert("parentProcessName".into(), json!(event.parent_process_name));
    row.insert("parentProcessPath".into(), json!(event.parent_process_path));
    row.insert(
        "parentProcessCommandLine".into(),
        json!(event.parent_process_command_line),
    );
    row.insert("targetUser".into(), json!(event.target_user));
    row.insert("targetHost".into(), json!(event.target_host));
    row.insert("targetIp".into(), json!(event.target_ip));
    row.insert("targetPort".into(), json!(event.target_port));
    row.insert("targetResource".into(), json!(event.target_resource));
    row.insert(
        "observables".into(),
        json!(fold_resource_id_observables(&event.observables)),
    );
    row.insert(
        "traceId".into(),
        json!(telemetry_id(event.trace_id.as_ref())),
    );
    row.insert("spanId".into(), json!(telemetry_id(event.span_id.as_ref())));
    row.insert(
        "sessionId".into(),
        json!(telemetry_id(event.session_id.as_ref())),
    );
    row.insert(
        "requestOutcome".into(),
        json!(event.request_outcome.clone().unwrap_or_default()),
    );
    row.insert("attributes".into(), Value::Object(attributes));
    row.insert("attributeKeys".into(), json!(keys));
    row.insert(
        "retentionDate".into(),
        json!(retention_date(now, service.retention_days)),
    );
    Value::Object(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_too_old_or_too_far_ahead_is_not_kept() {
        let now = Utc::now();
        assert!(is_security_event_time_kept(now - Duration::days(30), now));
        assert!(!is_security_event_time_kept(now - Duration::days(400), now));
        assert!(!is_security_event_time_kept(
            now + Duration::minutes(90),
            now
        ));
    }
}
