//! A security event as the row ClickHouse keeps of it (`SecurityEventRow.ts`): filed under a
//! service of its project, under a time-ordered id, and kept as long as that service or the
//! project says. Whatever stores security events makes its rows here.

use crate::kept_names::kept_name;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_security::log_parsers::helpers::{fold_resource_id_observables, get_resource_id_match_key};
use ou_security::log_parsers::log_line::SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE;
use ou_security::normalized_event::NormalizedEvent;
use ou_wire::storable_text;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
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

fn storable_strings(items: &[String]) -> Vec<String> {
    items
        .iter()
        .map(|item| storable_text(item).into_owned())
        .collect()
}

/// A name that a table of security events, or a summary of it, is ordered by.
fn name_text(name: &str) -> String {
    kept_name(&storable_text(name)).to_string()
}

fn telemetry_id(value: Option<&String>) -> String {
    let id = value.map(|v| v.trim()).unwrap_or("");
    let cleaned = storable_text(id);
    if cleaned.chars().count() > MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH {
        String::new()
    } else {
        cleaned.into_owned()
    }
}

fn attribute_text(value: &Value) -> String {
    match value {
        Value::String(s) => storable_text(s).into_owned(),
        Value::Null => String::new(),
        other => storable_text(&other.to_string()).into_owned(),
    }
}

/// A normalized security event as its `SecurityEventItemV1` row, stored `now` under `service`
/// (`buildSecurityEventDbRow`): a time older than a year or an hour ahead is replaced by when it
/// was stored, the original kept in `oneuptime.original_time`; the cloud resource attribute and
/// the observables' Azure resource IDs by their keys; ids of the trace, span and session trimmed;
/// U+0000 replaced with U+FFFD so downstream PostgreSQL writes never fail on embedded null bytes.
pub fn build_security_event_row(
    event: &NormalizedEvent,
    project_id: Uuid,
    service: &TelemetryServiceMetadata,
    now: DateTime<Utc>,
) -> Value {
    let mut attributes: Map<String, Value> = Map::new();
    for (key, value) in &event.attributes {
        let key_clean = storable_text(key);
        let gives_way =
            matches!(key_clean, Cow::Owned(_)) && event.attributes.contains_key(&*key_clean);
        if !gives_way && !attributes.contains_key(&*key_clean) {
            attributes.insert(key_clean.into_owned(), Value::String(attribute_text(value)));
        }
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
    let clean_observables = storable_strings(&event.observables);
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
    row.insert("eventUid".into(), json!(storable_text(&event.event_uid)));
    row.insert("categoryUid".into(), json!(event.category_uid));
    row.insert(
        "categoryName".into(),
        json!(storable_text(&event.category_name)),
    );
    row.insert("classUid".into(), json!(event.class_uid));
    row.insert("className".into(), json!(name_text(&event.class_name)));
    row.insert(
        "activityName".into(),
        json!(storable_text(&event.activity_name)),
    );
    row.insert("severityId".into(), json!(event.severity_id));
    row.insert(
        "severityName".into(),
        json!(name_text(&event.severity_name)),
    );
    row.insert(
        "statusName".into(),
        json!(storable_text(&event.status_name)),
    );
    row.insert("message".into(), json!(storable_text(&event.message)));
    row.insert("vendorName".into(), json!(name_text(&event.vendor_name)));
    row.insert("productName".into(), json!(name_text(&event.product_name)));
    row.insert("ruleId".into(), json!(storable_text(&event.rule_id)));
    row.insert("ruleName".into(), json!(storable_text(&event.rule_name)));
    row.insert(
        "mitreTactics".into(),
        json!(storable_strings(&event.mitre_tactics)),
    );
    row.insert(
        "mitreTechniques".into(),
        json!(storable_strings(&event.mitre_techniques)),
    );
    row.insert(
        "principalUser".into(),
        json!(storable_text(&event.principal_user)),
    );
    row.insert(
        "principalHost".into(),
        json!(storable_text(&event.principal_host)),
    );
    row.insert(
        "principalIp".into(),
        json!(storable_text(&event.principal_ip)),
    );
    row.insert(
        "principalProcess".into(),
        json!(storable_text(&event.principal_process)),
    );
    row.insert(
        "processName".into(),
        json!(storable_text(&event.process_name)),
    );
    row.insert(
        "processPath".into(),
        json!(storable_text(&event.process_path)),
    );
    row.insert(
        "processCommandLine".into(),
        json!(storable_text(&event.process_command_line)),
    );
    row.insert(
        "parentProcessName".into(),
        json!(storable_text(&event.parent_process_name)),
    );
    row.insert(
        "parentProcessPath".into(),
        json!(storable_text(&event.parent_process_path)),
    );
    row.insert(
        "parentProcessCommandLine".into(),
        json!(storable_text(&event.parent_process_command_line)),
    );
    row.insert(
        "targetUser".into(),
        json!(storable_text(&event.target_user)),
    );
    row.insert(
        "targetHost".into(),
        json!(storable_text(&event.target_host)),
    );
    row.insert("targetIp".into(), json!(storable_text(&event.target_ip)));
    row.insert("targetPort".into(), json!(event.target_port));
    row.insert(
        "targetResource".into(),
        json!(storable_text(&event.target_resource)),
    );
    row.insert(
        "observables".into(),
        json!(fold_resource_id_observables(&clean_observables)),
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
        json!(event
            .request_outcome
            .as_deref()
            .map(|value| storable_text(value).into_owned())
            .unwrap_or_default()),
    );
    row.insert("attributes".into(), Value::Object(attributes));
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

    #[test]
    fn null_bytes_in_event_fields_and_attributes_are_replaced() {
        let now = Utc::now();
        let mut attrs = Map::new();
        attrs.insert("user\0key".to_string(), json!("bad\0val"));
        let event = NormalizedEvent {
            time: now,
            principal_user: "ro\0ot".to_string(),
            message: "sign-in\0failed".to_string(),
            observables: vec!["ro\0ot".to_string()],
            attributes: attrs,
            ..NormalizedEvent::default()
        };
        let service = TelemetryServiceMetadata {
            service_id: Uuid::nil(),
            entity_type: "Service",
            retention_days: 30,
        };
        let row = build_security_event_row(&event, Uuid::nil(), &service, now);
        assert_eq!(row["principalUser"], json!("ro\u{FFFD}ot"));
        assert_eq!(row["message"], json!("sign-in\u{FFFD}failed"));
        assert_eq!(row["observables"], json!(["ro\u{FFFD}ot"]));
        assert_eq!(
            row["attributes"]["user\u{FFFD}key"],
            json!("bad\u{FFFD}val")
        );
    }

    /// The names that a table of security events is ordered by are held in the memory of all who
    /// read it, so no sender says how long they are.
    #[test]
    fn a_class_a_severity_a_vendor_and_a_product_are_stored_up_to_512_characters_long() {
        let now = Utc::now();
        let service = TelemetryServiceMetadata {
            service_id: Uuid::nil(),
            entity_type: "Service",
            retention_days: 30,
        };
        for length in [512, 513, 1 << 20] {
            let name = "a".repeat(length);
            let event = NormalizedEvent {
                time: now,
                class_name: name.clone(),
                severity_name: name.clone(),
                vendor_name: name.clone(),
                product_name: name.clone(),
                message: name.clone(),
                ..NormalizedEvent::default()
            };
            let row = build_security_event_row(&event, Uuid::nil(), &service, now);
            let stored = |key: &str| row[key].as_str().map(str::len);
            for key in ["className", "severityName", "vendorName", "productName"] {
                assert_eq!(stored(key), Some(512), "{key} of {length}");
            }
            assert_eq!(stored("message"), Some(length));
        }
    }
}
