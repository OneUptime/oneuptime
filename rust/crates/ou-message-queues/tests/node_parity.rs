//! The crate beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_messaging.json` was written by `Common/Types/MessageQueue` of the Node
//! server (`9d77202ce4e`): `MessagingSystem.ts`, `MessageQueueIdentity.ts` and
//! `MessagingTelemetryResolver.ts`, over the inputs of its own fixtures
//! (`Tests/Types/MessageQueue/MessagingTelemetryFixtures.ts`) and the cases listed in the
//! generator. The sections of the resolver (`spans`, `metrics`, `temporary`, `spanKinds`)
//! wait for its port.

use ou_message_queues::discovery::{
    discovered_message_queue_broker_address, is_message_queue_auto_create_candidate,
    merge_discovered_message_queues, message_queue_creation_source, message_queue_min_spans,
    resolve_messaging_metric_discovery_rows, resolve_messaging_span_discovery_rows,
    DiscoveredMessageQueue, Evidence, MetricDiscoveryRow, SpanDiscoveryRow,
};
use ou_message_queues::discovery_sql::{
    build_messaging_metric_discovery_sql, build_messaging_metric_projects_sql,
    build_messaging_span_discovery_sql, message_queue_discovery_metric_names,
    message_queue_discovery_query_settings, message_queue_late_metric_names, DiscoveryWindow,
};
use ou_message_queues::identity::{
    azure_namespace_from_host, build_message_queue_display_name, build_message_queue_identifier,
    canonicalize_broker_scope, parse_message_queue_identifier, to_message_queue_identity,
    MessageQueueIdentity,
};
use ou_message_queues::resolver::{
    has_messaging_trigger, is_temporary_messaging_destination,
    messaging_metric_resolver_input_attributes, messaging_resolver_input_attributes,
    resolve_messaging_metric_datapoint, resolve_messaging_span, ResolvedMessagingDestination,
};
use ou_message_queues::system::{
    is_excluded_messaging_system, is_known_messaging_system, messaging_broker_scope,
    messaging_identity_system, messaging_system_display_name, more_specific_messaging_system,
    normalize_messaging_system, BrokerScope,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_messaging.json");

/// One section of what Node answered.
fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn identity_json(identity: Option<MessageQueueIdentity>) -> Value {
    identity.map_or(Value::Null, |identity| {
        json!({
            "system": identity.system,
            "brokerScope": identity.broker_scope,
            "destination": identity.destination,
        })
    })
}

#[test]
fn every_system_spelling_reads_as_node_read_it() -> TestResult {
    for case in section("systems")? {
        let raw = text(&case["raw"]);
        assert_eq!(
            json!(normalize_messaging_system(raw)),
            case["normalized"],
            "normalized {raw:?}"
        );
        assert_eq!(
            json!(messaging_identity_system(raw)),
            case["identitySystem"],
            "identity system {raw:?}"
        );
        let scope = match messaging_broker_scope(raw) {
            BrokerScope::None => "none",
            BrokerScope::AzureNamespace => "azure-namespace",
        };
        assert_eq!(json!(scope), case["brokerScope"], "scope {raw:?}");
        assert_eq!(
            json!(messaging_system_display_name(raw)),
            case["displayName"],
            "display name {raw:?}"
        );
        assert_eq!(
            json!(is_excluded_messaging_system(raw)),
            case["isExcluded"],
            "excluded {raw:?}"
        );
        assert_eq!(
            json!(is_known_messaging_system(raw)),
            case["isKnown"],
            "known {raw:?}"
        );
    }
    for case in section("moreSpecific")? {
        let (current, candidate) = (text(&case["current"]), text(&case["candidate"]));
        assert_eq!(
            json!(more_specific_messaging_system(current, candidate)),
            case["system"],
            "{current:?} then {candidate:?}"
        );
    }
    Ok(())
}

#[test]
fn every_queue_s_identity_and_identifier_are_node_s() -> TestResult {
    for case in section("identities")? {
        let (system, destination) = (text(&case["system"]), text(&case["destination"]));
        let scope = case["scope"].as_str();
        let identity = to_message_queue_identity(system, scope, destination);
        assert_eq!(
            identity_json(identity.clone()),
            case["identity"],
            "identity of {system:?} {scope:?} {destination:?}"
        );
        let identifier = match identity {
            Some(identity) => build_message_queue_identifier(&identity),
            None => build_message_queue_identifier(&MessageQueueIdentity {
                system: system.to_string(),
                broker_scope: scope.unwrap_or_default().to_string(),
                destination: destination.to_string(),
            }),
        };
        assert_eq!(
            json!(identifier),
            case["identifier"],
            "identifier of {system:?} {scope:?} {destination:?}"
        );
        assert_eq!(
            json!(canonicalize_broker_scope(system, scope)),
            case["canonicalScope"],
            "scope of {system:?} {scope:?}"
        );
    }
    for case in section("identifiers")? {
        let identifier = text(&case["identifier"]);
        assert_eq!(
            identity_json(parse_message_queue_identifier(identifier)),
            case["identity"],
            "{identifier:?}"
        );
    }
    for case in section("hosts")? {
        let host = text(&case["host"]);
        assert_eq!(
            json!(azure_namespace_from_host(host)),
            case["namespace"],
            "{host:?}"
        );
    }
    for case in section("displayNames")? {
        let destination = text(&case["destination"]);
        assert_eq!(
            json!(build_message_queue_display_name(destination)),
            case["name"],
            "{destination:?}"
        );
    }
    Ok(())
}

/// An attribute's text as the telemetry store keeps it (Node's `storedText`): a string as it
/// is, a number or boolean as JavaScript writes it, an array as its JSON.
fn stored_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(match (number.as_i64(), number.as_f64()) {
            (Some(integer), _) => integer.to_string(),
            (None, Some(float)) if float.fract() == 0.0 && float.abs() < 1e21 => {
                format!("{float:.0}")
            }
            (None, Some(float)) => float.to_string(),
            _ => number.to_string(),
        }),
        Value::Array(_) => serde_json::to_string(value).ok(),
        _ => None,
    }
}

fn resolved_json(resolved: Option<ResolvedMessagingDestination>) -> Value {
    resolved.map_or(Value::Null, |resolved| {
        json!({
            "system": resolved.system,
            "destination": resolved.destination,
            "brokerScope": resolved.broker_scope,
            "brokerAddress": resolved.broker_address,
            "direction": resolved.direction.as_str(),
            "consumerGroup": resolved.consumer_group,
            "isDeadLetter": resolved.is_dead_letter,
        })
    })
}

#[test]
fn every_span_names_the_queue_node_found() -> TestResult {
    let inputs = messaging_resolver_input_attributes();
    let mut failures = Vec::new();
    for case in section("spans")? {
        let name = text(&case["name"]);
        let attributes = case["attributes"].as_object().cloned().unwrap_or_default();
        let get = |key: &str| attributes.get(key).and_then(stored_text);
        let kind = case["kind"].as_str();
        assert_eq!(
            json!(has_messaging_trigger(&get)),
            case["hasTrigger"],
            "trigger of {name}"
        );
        let resolved = resolved_json(resolve_messaging_span(&get, kind));
        if resolved != case["resolved"] {
            failures.push(format!("{name}: {resolved} != {}", case["resolved"]));
        }
        // The same row, read back from the table: every input key's text, "" when absent.
        let stored: std::collections::HashMap<&str, String> = inputs
            .iter()
            .map(|key| {
                (
                    *key,
                    attributes
                        .get(*key)
                        .and_then(stored_text)
                        .unwrap_or_default(),
                )
            })
            .collect();
        let get_stored = |key: &str| stored.get(key).cloned();
        let stored_resolved = resolved_json(resolve_messaging_span(&get_stored, kind));
        if stored_resolved != case["storedResolved"] {
            failures.push(format!(
                "{name} (stored): {stored_resolved} != {}",
                case["storedResolved"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[test]
fn a_span_s_kind_reads_as_node_read_it() -> TestResult {
    let attributes = |key: &str| match key {
        "messaging.system" => Some("kafka".to_string()),
        "messaging.destination.name" => Some("orders".to_string()),
        _ => None,
    };
    for case in section("spanKinds")? {
        let kind = stored_text(&case["kind"]);
        assert_eq!(
            resolved_json(resolve_messaging_span(&attributes, kind.as_deref())),
            case["resolved"],
            "kind {}",
            case["kind"]
        );
    }
    Ok(())
}

#[test]
fn a_temporary_destination_is_none_as_node_had_it() -> TestResult {
    for case in section("temporary")? {
        let (system, destination) = (text(&case["system"]), text(&case["destination"]));
        assert_eq!(
            json!(is_temporary_messaging_destination(system, destination)),
            case["isTemporary"],
            "{system} {destination:?}"
        );
    }
    Ok(())
}

#[test]
fn the_span_input_attributes_are_node_s() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    assert_eq!(
        json!(messaging_resolver_input_attributes()),
        node["inputAttributes"]["spans"]
    );
    Ok(())
}

#[test]
fn every_datapoint_names_the_queue_node_found() -> TestResult {
    let inputs = messaging_metric_resolver_input_attributes();
    let mut failures = Vec::new();
    for case in section("metrics")? {
        let name = text(&case["name"]);
        let metric_name = text(&case["metricName"]);
        let attributes = case["attributes"].as_object().cloned().unwrap_or_default();
        let get = |key: &str| attributes.get(key).and_then(stored_text);
        let resolved = resolved_json(resolve_messaging_metric_datapoint(metric_name, &get));
        if resolved != case["resolved"] {
            failures.push(format!("{name}: {resolved} != {}", case["resolved"]));
        }
        let stored: std::collections::HashMap<&str, String> = inputs
            .iter()
            .map(|key| {
                (
                    *key,
                    attributes
                        .get(*key)
                        .and_then(stored_text)
                        .unwrap_or_default(),
                )
            })
            .collect();
        let get_stored = |key: &str| stored.get(key).cloned();
        let stored_resolved =
            resolved_json(resolve_messaging_metric_datapoint(metric_name, &get_stored));
        if stored_resolved != case["storedResolved"] {
            failures.push(format!(
                "{name} (stored): {stored_resolved} != {}",
                case["storedResolved"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[test]
fn the_datapoint_input_attributes_are_node_s() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    assert_eq!(
        json!(messaging_metric_resolver_input_attributes()),
        node["inputAttributes"]["metrics"]
    );
    Ok(())
}

fn row_attributes(row: &Value, count: usize) -> Vec<String> {
    (0..count)
        .map(|column| {
            row[format!("a{column}")]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

fn evidence_json(evidence: &Option<Evidence>) -> Value {
    evidence.as_ref().map_or(Value::Null, |evidence| {
        json!({
            "count": evidence.count,
            "errorCount": evidence.error_count,
            "directions": {
                "publish": evidence.directions.publish,
                "consume": evidence.directions.consume,
                "settle": evidence.directions.settle,
                "unknown": evidence.directions.unknown,
            },
            "brokerAddress": evidence.broker_address,
            "lastSeenAt": evidence.last_seen_unix_ms,
        })
    })
}

fn discovered_json(queues: &[DiscoveredMessageQueue]) -> Value {
    Value::Array(
        queues
            .iter()
            .map(|queue| {
                json!({
                    "identity": identity_json(Some(queue.identity.clone())),
                    "identifier": queue.identifier,
                    "system": queue.system,
                    "destination": queue.destination,
                    "spans": evidence_json(&queue.spans),
                    "brokerMetrics": evidence_json(&queue.broker_metrics),
                    "clientMetrics": evidence_json(&queue.client_metrics),
                })
            })
            .collect(),
    )
}

#[test]
fn discovery_folds_a_window_s_rows_into_node_s_queues() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let discovery = &node["discovery"];
    let span_inputs = messaging_resolver_input_attributes().len();
    let span_rows: Vec<SpanDiscoveryRow> = discovery["spanRows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|row| SpanDiscoveryRow {
            kind: row["kind"].as_str().map(str::to_string),
            attributes: row_attributes(row, span_inputs),
            span_count: count(&row["spanCount"]),
            error_count: count(&row["errorCount"]),
            last_seen_unix_ms: row["lastSeenUnixMs"].as_i64().unwrap_or_default(),
        })
        .collect();
    let metric_inputs = messaging_metric_resolver_input_attributes().len();
    let metric_rows: Vec<MetricDiscoveryRow> = discovery["metricRows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|row| MetricDiscoveryRow {
            name: text(&row["name"]).to_string(),
            attributes: row_attributes(row, metric_inputs),
            point_count: count(&row["pointCount"]),
            last_seen_unix_ms: row["lastSeenUnixMs"].as_i64().unwrap_or_default(),
        })
        .collect();
    assert!(!span_rows.is_empty() && !metric_rows.is_empty());
    let spans = resolve_messaging_span_discovery_rows(&span_rows);
    assert_eq!(discovered_json(&spans), discovery["spans"]);
    let metrics = resolve_messaging_metric_discovery_rows(&metric_rows);
    assert_eq!(discovered_json(&metrics), discovery["metrics"]);
    let merged = merge_discovered_message_queues(&[spans, metrics]);
    assert_eq!(discovered_json(&merged), discovery["merged"]);
    for case in discovery["policy"].as_array().cloned().unwrap_or_default() {
        let identifier = text(&case["identifier"]);
        let min_spans = case["minSpans"].as_i64().unwrap_or_default();
        let queue = merged
            .iter()
            .find(|queue| queue.identifier == identifier)
            .ok_or("the queue is there")?;
        assert_eq!(
            json!(is_message_queue_auto_create_candidate(queue, min_spans)),
            case["autoCreate"],
            "{identifier} at {min_spans}"
        );
        assert_eq!(
            json!(message_queue_creation_source(queue, min_spans)),
            case["source"],
            "{identifier} at {min_spans}"
        );
        assert_eq!(
            json!(discovered_message_queue_broker_address(queue)),
            case["brokerAddress"],
            "{identifier}"
        );
    }
    for case in section("minSpans")? {
        assert_eq!(
            json!(message_queue_min_spans(case["raw"].as_str())),
            case["minSpans"],
            "{}",
            case["raw"]
        );
    }
    Ok(())
}

#[test]
fn the_discovery_queries_are_node_s_word_for_word() -> TestResult {
    let node: Value = serde_json::from_str(NODE)?;
    let sql = &node["sql"];
    let window = DiscoveryWindow {
        project_id: text(&sql["window"]["projectId"]).to_string(),
        start_sql: text(&sql["window"]["startSql"]).to_string(),
        end_sql: text(&sql["window"]["endSql"]).to_string(),
        max_rows: sql["window"]["maxRows"].as_i64().unwrap_or_default(),
    };
    assert_eq!(
        build_messaging_span_discovery_sql(&window),
        text(&sql["span"])
    );
    let tiny = DiscoveryWindow {
        project_id: "o'brien\\x".to_string(),
        max_rows: 0,
        ..window.clone()
    };
    assert_eq!(
        build_messaging_span_discovery_sql(&tiny),
        text(&sql["spanTiny"])
    );
    assert_eq!(
        build_messaging_metric_discovery_sql(&window),
        text(&sql["metric"])
    );
    let seven = DiscoveryWindow {
        max_rows: 7,
        ..window.clone()
    };
    assert_eq!(
        build_messaging_metric_discovery_sql(&seven),
        text(&sql["metricTiny"])
    );
    assert_eq!(
        build_messaging_metric_projects_sql(&window.start_sql, &window.end_sql, 1000),
        text(&sql["projects"])
    );
    assert_eq!(
        json!(message_queue_discovery_metric_names()),
        sql["metricNames"]
    );
    assert_eq!(
        json!(message_queue_late_metric_names()),
        sql["lateMetricNames"]
    );
    assert_eq!(
        message_queue_discovery_query_settings(),
        text(&sql["settings"])
    );
    Ok(())
}
