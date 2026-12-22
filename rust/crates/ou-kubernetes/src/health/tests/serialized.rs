//! What the routes return: an assessment, a finding and a count-dependent text,
//! serialized as `JSON.stringify` wrote Node's objects (camelCase keys, a missing
//! `message`, `since`, `container` or `podCount` left out, `severity` null when
//! nothing is wrong). The expected JSON is what Node's rules gave for the same rows.

use super::*;

fn crash_looping_pod() -> HealthRow {
    pod()
        .name("checkout-7d9f8b6c5-aaaaa")
        .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
        .labels(json!({ "pod-template-hash": "7d9f8b6c5" }))
        .conditions([condition("Ready", "False").at(ago(30))])
        .containers([container()
            .ready(false)
            .restarts(7)
            .waiting("CrashLoopBackOff")
            .message("back-off restarting failed container")
            .last_termination("OOMKilled", Some(137), &ago(2))])
        .row()
}

#[test]
fn an_assessment_serializes_as_nodes_object() {
    assert_eq!(
        to_json(&assess_pod(&crash_looping_pod(), seen())),
        json!({
            "severity": "critical",
            "status": { "text": "{{reason}}", "values": { "reason": "CrashLoopBackOff" } },
            "tone": "danger",
            "reasons": [
                { "text": "{{reason}}", "values": { "reason": "CrashLoopBackOff" } },
                { "text": "Last restart: {{reason}}", "values": { "reason": "OOMKilled" } },
            ],
            "message": "back-off restarting failed container",
            "since": 1_793_532_600_000_i64,
            "container": "app",
        })
    );
    assert_eq!(
        to_json(&assess_pod(&pod().conditions([]).row(), seen())),
        json!({ "severity": null, "status": { "text": "Running" }, "tone": "positive", "reasons": [] })
    );
}

#[test]
fn findings_serialize_as_nodes_objects() {
    let deployment = workload("Deployment")
        .spec(json!({ "replicas": 3 }))
        .status(json!({ "availableReplicas": 1, "conditions": [] }))
        .row();
    let node = HealthRow {
        kind: Some("Node".to_string()),
        namespace_key: Some(String::new()),
        name: Some("node-2".to_string()),
        is_ready: Some(true),
        has_memory_pressure: Some(true),
        spec: Some(json!({})),
        status: Some(json!({ "conditions": [] })),
        last_seen_at: Some(seen()),
        ..HealthRow::default()
    };
    assert_eq!(
        to_json(&attention_findings(
            &[deployment, crash_looping_pod(), node],
            seen(),
            true
        )),
        json!([
            {
                "key": "Deployment:payments/checkout",
                "kind": "Deployment",
                "namespace": "payments",
                "name": "checkout",
                "severity": "critical",
                "reasons": [
                    {
                        "text": "{{available}} of {{desired}} available",
                        "values": { "available": "1", "desired": "3" },
                    },
                    { "text": "{{reason}}", "values": { "reason": "CrashLoopBackOff" } },
                    { "text": "Last restart: {{reason}}", "values": { "reason": "OOMKilled" } },
                ],
                "message": "back-off restarting failed container",
                "podCount": 1,
            },
            {
                "key": "Node:node-2",
                "kind": "Node",
                "namespace": "",
                "name": "node-2",
                "severity": "warning",
                "reasons": [{ "text": "Memory pressure" }],
            },
        ])
    );
}

#[test]
fn a_count_dependent_text_serializes_with_its_one_form_and_count() {
    let daemon_set = workload("DaemonSet")
        .name("fluent-bit")
        .namespace("logging")
        .status(json!({
            "desiredNumberScheduled": 5,
            "numberReady": 5,
            "numberMisscheduled": 2,
        }))
        .row();
    assert_eq!(
        to_json(&assess_daemon_set(&daemon_set, seen())),
        json!({
            "severity": "warning",
            "status": { "text": "Ready" },
            "tone": "warning",
            "reasons": [{
                "text": "Runs on {{count}} nodes it should not",
                "plural": { "one": "Runs on {{count}} node it should not", "count": 2 },
            }],
        })
    );
}
