//! The verdict the ingest stores on the row it builds from a k8sobjects record
//! (`healthSeverity`), worked out at the time the agent saw the object: the cases of
//! Node's `KubernetesObjectParserDiagnosis.test.ts` ("the inventory row ingest
//! builds") and `KubernetesWhyItFailed.test.ts` ("ingest stores them, and flags a
//! namespace stuck deleting"), through this crate's extractor and parser.

use super::*;
use crate::inventory::{extract_inventory_resource, ExtractedRecord};

// --- OTLP value-wrapper builders (the wire encoding) ---

fn kv(entries: Vec<(&str, Value)>) -> Value {
    json!({
        "values": entries
            .into_iter()
            .map(|(key, value)| json!({ "key": key, "value": value }))
            .collect::<Vec<_>>(),
    })
}

fn str_value(value: &str) -> Value {
    json!({ "stringValue": value })
}

fn int_value(value: i64) -> Value {
    json!({ "intValue": value })
}

fn bool_value(value: bool) -> Value {
    json!({ "boolValue": value })
}

fn obj(kv_list: Value) -> Value {
    json!({ "kvlistValue": kv_list })
}

fn objects(items: Vec<Value>) -> Value {
    json!({
        "arrayValue": {
            "values": items
                .into_iter()
                .map(|item| json!({ "kvlistValue": item }))
                .collect::<Vec<_>>(),
        },
    })
}

fn strings(items: &[&str]) -> Value {
    json!({
        "arrayValue": {
            "values": items.iter().map(|item| json!({ "stringValue": item })).collect::<Vec<_>>(),
        },
    })
}

fn container_status(entries: Vec<(&str, Value)>) -> Value {
    let mut all = vec![
        ("name", str_value("app")),
        ("image", str_value("registry.example.com/app:2.0")),
    ];
    all.extend(entries);
    kv(all)
}

/// `record(resourceType, object)`: what the ingest makes of the object, seen at
/// `SEEN`.
fn record(resource_type: &str, object: Value) -> Result<ExtractedRecord, String> {
    let log_body = json!({ "kvlistValue": object }).to_string();
    extract_inventory_resource(resource_type, &log_body, seen(), None)
        .ok_or_else(|| format!("a {resource_type} record"))
}

fn crash_looping_pod(created_at: &str) -> Value {
    kv(vec![
        ("kind", str_value("Pod")),
        (
            "metadata",
            obj(kv(vec![
                ("name", str_value("checkout-7d9f8b6c5-x2k4q")),
                ("namespace", str_value("payments")),
                ("creationTimestamp", str_value(created_at)),
            ])),
        ),
        ("spec", obj(kv(vec![]))),
        (
            "status",
            obj(kv(vec![
                ("phase", str_value("Running")),
                (
                    "containerStatuses",
                    objects(vec![container_status(vec![
                        ("ready", bool_value(false)),
                        (
                            "state",
                            obj(kv(vec![(
                                "waiting",
                                obj(kv(vec![("reason", str_value("CrashLoopBackOff"))])),
                            )])),
                        ),
                    ])]),
                ),
            ])),
        ),
    ])
}

fn pending_pod(name: &str, created_at: &str) -> Value {
    kv(vec![
        ("kind", str_value("Pod")),
        (
            "metadata",
            obj(kv(vec![
                ("name", str_value(name)),
                ("namespace", str_value("payments")),
                ("creationTimestamp", str_value(created_at)),
            ])),
        ),
        ("status", obj(kv(vec![("phase", str_value("Pending"))]))),
    ])
}

fn ready_condition() -> Value {
    kv(vec![
        ("type", str_value("Ready")),
        ("status", str_value("True")),
    ])
}

#[test]
fn the_row_carries_a_crash_looping_pods_verdict_critical() -> Result<(), String> {
    let extracted = record("pods", crash_looping_pod("2026-11-01T09:00:00Z"))?;
    assert_eq!(extracted.resource.health_severity, Some(Severity::Critical));
    Ok(())
}

#[test]
fn the_row_carries_no_verdict_for_what_needs_nothing() -> Result<(), String> {
    let healthy = kv(vec![
        ("kind", str_value("Deployment")),
        (
            "metadata",
            obj(kv(vec![
                ("name", str_value("checkout")),
                ("namespace", str_value("payments")),
            ])),
        ),
        ("spec", obj(kv(vec![("replicas", int_value(2))]))),
        ("status", obj(kv(vec![("availableReplicas", int_value(2))]))),
    ]);
    assert_eq!(
        record("deployments", healthy)?.resource.health_severity,
        None
    );
    Ok(())
}

#[test]
fn the_row_is_judged_at_the_time_the_agent_saw_it_a_pod_pending_three_minutes_is_starting(
) -> Result<(), String> {
    let pending = record("pods", pending_pod("new-pod", "2026-11-01T11:57:00Z"))?;
    assert_eq!(pending.resource.health_severity, None);
    let stuck = record("pods", pending_pod("old-pod", "2026-11-01T11:00:00Z"))?;
    assert_eq!(stuck.resource.health_severity, Some(Severity::Warning));
    Ok(())
}

#[test]
fn the_row_stores_a_cordoned_nodes_spec_and_no_verdict_for_it() -> Result<(), String> {
    let cordoned = record(
        "nodes",
        kv(vec![
            ("kind", str_value("Node")),
            ("metadata", obj(kv(vec![("name", str_value("node-3"))]))),
            ("spec", obj(kv(vec![("unschedulable", bool_value(true))]))),
            (
                "status",
                obj(kv(vec![("conditions", objects(vec![ready_condition()]))])),
            ),
        ]),
    )?;
    assert_eq!(
        cordoned.resource.spec,
        Some(json!({ "unschedulable": true, "taints": [] }))
    );
    assert_eq!(cordoned.resource.health_severity, None);
    Ok(())
}

#[test]
fn the_row_carries_a_nodes_pressure_as_a_warning() -> Result<(), String> {
    let pressured = record(
        "nodes",
        kv(vec![
            ("kind", str_value("Node")),
            ("metadata", obj(kv(vec![("name", str_value("node-5"))]))),
            (
                "status",
                obj(kv(vec![(
                    "conditions",
                    objects(vec![
                        ready_condition(),
                        kv(vec![
                            ("type", str_value("MemoryPressure")),
                            ("status", str_value("True")),
                        ]),
                    ]),
                )])),
            ),
        ]),
    )?;
    assert_eq!(pressured.resource.health_severity, Some(Severity::Warning));
    Ok(())
}

#[test]
fn ingest_stores_a_namespaces_finalizers_and_conditions_and_flags_it_stuck_deleting(
) -> Result<(), String> {
    let terminating = kv(vec![
        (
            "metadata",
            obj(kv(vec![
                ("name", str_value("old-shop")),
                ("creationTimestamp", str_value("2026-08-01T00:00:00Z")),
                ("finalizers", strings(&["example.com/cleanup"])),
            ])),
        ),
        (
            "spec",
            obj(kv(vec![("finalizers", strings(&["kubernetes"]))])),
        ),
        (
            "status",
            obj(kv(vec![
                ("phase", str_value("Terminating")),
                (
                    "conditions",
                    objects(vec![kv(vec![
                        ("type", str_value("NamespaceContentRemaining")),
                        ("status", str_value("True")),
                        ("reason", str_value("SomeResourcesRemain")),
                        (
                            "message",
                            str_value(
                                "Some resources are remaining: pods. has 2 resource instances",
                            ),
                        ),
                        ("lastTransitionTime", str_value(&ago(30))),
                    ])]),
                ),
            ])),
        ),
    ]);
    let extracted = record("namespaces", terminating)?;
    assert_eq!(extracted.resource.kind, "Namespace");
    assert_eq!(extracted.resource.namespace_key, "");
    assert_eq!(
        extracted
            .resource
            .spec
            .as_ref()
            .and_then(|spec| spec.get("finalizers")),
        Some(&json!(["kubernetes", "example.com/cleanup"]))
    );
    assert_eq!(
        extracted
            .resource
            .status
            .as_ref()
            .and_then(|status| status.pointer("/conditions/0/type")),
        Some(&json!("NamespaceContentRemaining"))
    );
    assert_eq!(extracted.resource.health_severity, Some(Severity::Warning));
    Ok(())
}
