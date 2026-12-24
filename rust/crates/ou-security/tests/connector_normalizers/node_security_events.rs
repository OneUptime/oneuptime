//! Security events as the last Node server read them (`node_security_events.json`): each name the
//! docs give for a field, severities and times as people write them, every OCSF class, what is
//! kept of long, deep and listed fields, and the events of Node's own tests of its normalizers.

use chrono::Utc;
use ou_security::event_normalizer::{normalize, SecurityEventFormat};
use ou_security::log_parsers::json::{parse, JsObject, JsValue};
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde_json::{json, Map, Value};

use crate::support::iso;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CASES: &str = include_str!("../fixtures/node_security_events.json");

fn says_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Number(number) => number.as_i64() == Some(0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(object) => object.is_empty(),
        Value::Bool(_) => false,
    }
}

/// An event as the fixture has Node's: by Node's names, without what is empty, and `now` for a
/// time that is when it was read.
fn as_node(event: &NormalizedEvent) -> Value {
    let mut read: Map<String, Value> = [
        ("eventUid", json!(event.event_uid)),
        ("categoryUid", json!(event.category_uid)),
        ("categoryName", json!(event.category_name)),
        ("classUid", json!(event.class_uid)),
        ("className", json!(event.class_name)),
        ("activityName", json!(event.activity_name)),
        ("severityId", json!(event.severity_id)),
        ("severityName", json!(event.severity_name)),
        ("statusName", json!(event.status_name)),
        ("message", json!(event.message)),
        ("vendorName", json!(event.vendor_name)),
        ("productName", json!(event.product_name)),
        ("ruleId", json!(event.rule_id)),
        ("ruleName", json!(event.rule_name)),
        ("mitreTactics", json!(event.mitre_tactics)),
        ("mitreTechniques", json!(event.mitre_techniques)),
        ("principalUser", json!(event.principal_user)),
        ("principalHost", json!(event.principal_host)),
        ("principalIp", json!(event.principal_ip)),
        ("principalProcess", json!(event.principal_process)),
        ("processName", json!(event.process_name)),
        ("processPath", json!(event.process_path)),
        ("processCommandLine", json!(event.process_command_line)),
        ("parentProcessName", json!(event.parent_process_name)),
        ("parentProcessPath", json!(event.parent_process_path)),
        (
            "parentProcessCommandLine",
            json!(event.parent_process_command_line),
        ),
        ("targetUser", json!(event.target_user)),
        ("targetHost", json!(event.target_host)),
        ("targetIp", json!(event.target_ip)),
        ("targetPort", json!(event.target_port)),
        ("targetResource", json!(event.target_resource)),
        ("observables", json!(event.observables)),
        ("attributes", json!(event.attributes)),
    ]
    .into_iter()
    .filter(|(_, value)| !says_nothing(value))
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    let of_now = (Utc::now() - event.time).num_seconds().abs() < 60;
    let time = if of_now {
        "now".to_owned()
    } else {
        iso(event.time)
    };
    read.insert("time".to_owned(), json!(time));
    if event.stored_time_range == StoredTimeRange::Anywhere {
        read.insert("storedTimeRange".to_owned(), Value::Null);
    }
    Value::Object(read)
}

/// An event as it was sent, and what Node made of it.
struct Case {
    name: String,
    /// Its fields are in the order they were sent in.
    event: JsObject,
    format: Option<SecurityEventFormat>,
    node: Value,
}

fn cases() -> Result<Vec<Case>, Box<dyn std::error::Error>> {
    let Some(JsValue::Array(sent)) = parse(CASES) else {
        return Err("the fixture is no list".into());
    };
    let read: Vec<Value> = serde_json::from_str(CASES)?;
    Ok(read
        .into_iter()
        .zip(sent)
        .map(|(case, sent)| {
            let event = sent
                .as_object()
                .and_then(|case| case.get("event"))
                .and_then(JsValue::as_object)
                .cloned()
                .unwrap_or_default();
            Case {
                name: case["name"].as_str().unwrap_or_default().to_owned(),
                event,
                format: case["format"].as_str().and_then(SecurityEventFormat::parse),
                node: case["node"].clone(),
            }
        })
        .collect())
}

#[test]
fn security_events_are_read_as_node_read_them() -> TestResult {
    let cases = cases()?;
    assert!(cases.len() > 350);
    for Case {
        name,
        event,
        format,
        node,
    } in cases
    {
        let read = normalize(&event, format);
        // The same event sent again is the same event.
        assert_eq!(
            read.as_ref().map(|event| event.event_uid.as_str()),
            normalize(&event, format)
                .as_ref()
                .map(|event| event.event_uid.as_str()),
            "{name}"
        );
        assert_eq!(
            read.as_ref().map(as_node).unwrap_or_default(),
            node,
            "{name}"
        );
    }
    Ok(())
}
