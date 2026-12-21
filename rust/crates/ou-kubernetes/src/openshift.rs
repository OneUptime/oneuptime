//! OpenShift's own objects, from the kubernetes-agent chart's openshift preset (Node's
//! `OpenShiftObjectParser`): Routes, DeploymentConfigs, ClusterOperators and
//! ClusterVersions, and the state each one is in.

use crate::js::parse_int_or_zero;
use crate::object_parser::{
    parse_conditions, parse_metadata, read_pod_template_security, ParsedObject, POD_TEMPLATE_PATH,
};
use crate::otlp_kv::{array_items, kv_node, kv_record, kv_string};
use serde_json::{json, Map, Value};

/// `OPENSHIFT_KIND_BY_RESOURCE_TYPE`.
pub const OPENSHIFT_KIND_BY_RESOURCE_TYPE: [(&str, &str); 4] = [
    ("routes", "Route"),
    ("deploymentconfigs", "DeploymentConfig"),
    ("clusteroperators", "ClusterOperator"),
    ("clusterversions", "ClusterVersion"),
];

/// `MAX_CLUSTER_VERSION_HISTORY`.
pub const MAX_CLUSTER_VERSION_HISTORY: usize = 10;

fn kv_array<'a>(kv_list: Option<&'a Value>, key: &str) -> Vec<&'a Value> {
    kv_node(kv_list, key).map_or_else(Vec::new, |node| array_items(Some(node)))
}

fn kv_integer(kv_list: Option<&Value>, key: &str) -> i64 {
    parse_int_or_zero(&kv_string(kv_list, key))
}

fn read_conditions(status: Option<&Value>) -> Vec<Value> {
    parse_conditions(kv_node(status, "conditions"))
}

fn read_backend(kv_list: Option<&Value>) -> Value {
    let weight = kv_string(kv_list, "weight");
    json!({
        "kind": kv_string(kv_list, "kind"),
        "name": kv_string(kv_list, "name"),
        "weight": if weight.is_empty() { Value::Null } else { json!(parse_int_or_zero(&weight)) },
    })
}

fn metadata_of(object: &Value) -> Option<crate::object_parser::Metadata> {
    kv_node(Some(object), "metadata").map(parse_metadata)
}

fn parse_route(object: &Value) -> Option<ParsedObject> {
    let metadata = metadata_of(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let tls = kv_node(spec, "tls");
    let port = kv_node(spec, "port");
    let ingress: Vec<Value> = kv_array(status, "ingress")
        .into_iter()
        .map(|router| {
            json!({
                "host": kv_string(Some(router), "host"),
                "routerName": kv_string(Some(router), "routerName"),
                "routerCanonicalHostname": kv_string(Some(router), "routerCanonicalHostname"),
                "conditions": read_conditions(Some(router)),
            })
        })
        .collect();
    Some(ParsedObject {
        metadata,
        spec: Some(json!({
            "host": kv_string(spec, "host"),
            "path": kv_string(spec, "path"),
            "to": read_backend(kv_node(spec, "to")),
            "alternateBackends": kv_array(spec, "alternateBackends")
                .into_iter()
                .map(|backend| read_backend(Some(backend)))
                .collect::<Vec<_>>(),
            "targetPort": kv_string(port, "targetPort"),
            "tlsTermination": kv_string(tls, "termination"),
            "insecureEdgeTerminationPolicy": kv_string(tls, "insecureEdgeTerminationPolicy"),
            "wildcardPolicy": kv_string(spec, "wildcardPolicy"),
        })),
        status: Some(json!({ "ingress": ingress })),
    })
}

fn parse_deployment_config(object: &Value) -> Option<ParsedObject> {
    let metadata = metadata_of(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let selector = kv_node(spec, "selector");
    let triggers: Vec<Value> = kv_array(spec, "triggers")
        .into_iter()
        .map(|trigger| kv_string(Some(trigger), "type"))
        .filter(|kind| !kind.is_empty())
        .map(Value::String)
        .collect();
    let mut spec_value = json!({
        "replicas": kv_integer(spec, "replicas"),
        "strategy": kv_string(kv_node(spec, "strategy"), "type"),
        "selector": selector.map_or_else(Map::new, |selector| kv_record(Some(selector))),
        "triggers": triggers,
        "paused": kv_string(spec, "paused") == "true",
    });
    if let (Some(map), Some(security)) = (
        spec_value.as_object_mut(),
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    ) {
        map.insert("security".into(), security);
    }
    Some(ParsedObject {
        metadata,
        spec: Some(spec_value),
        status: Some(json!({
            "latestVersion": kv_integer(status, "latestVersion"),
            "replicas": kv_integer(status, "replicas"),
            "readyReplicas": kv_integer(status, "readyReplicas"),
            "availableReplicas": kv_integer(status, "availableReplicas"),
            "unavailableReplicas": kv_integer(status, "unavailableReplicas"),
            "updatedReplicas": kv_integer(status, "updatedReplicas"),
            "conditions": read_conditions(status),
        })),
    })
}

fn parse_cluster_operator(object: &Value) -> Option<ParsedObject> {
    let metadata = metadata_of(object)?;
    let status = kv_node(Some(object), "status");
    let versions: Vec<Value> = kv_array(status, "versions")
        .into_iter()
        .map(|version| {
            json!({
                "name": kv_string(Some(version), "name"),
                "version": kv_string(Some(version), "version"),
            })
        })
        .collect();
    Some(ParsedObject {
        metadata,
        spec: None,
        status: Some(json!({
            "conditions": read_conditions(status),
            "versions": versions,
        })),
    })
}

fn parse_cluster_version(object: &Value) -> Option<ParsedObject> {
    let metadata = metadata_of(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let history: Vec<Value> = kv_array(status, "history")
        .into_iter()
        .map(|update| {
            json!({
                "version": kv_string(Some(update), "version"),
                "state": kv_string(Some(update), "state"),
                "startedTime": kv_string(Some(update), "startedTime"),
                "completionTime": kv_string(Some(update), "completionTime"),
            })
        })
        .filter(|update| {
            update
                .get("version")
                .and_then(Value::as_str)
                .is_some_and(|version| !version.is_empty())
        })
        .collect();
    let current_version = history
        .iter()
        .find(|update| update.get("state").and_then(Value::as_str) == Some("Completed"))
        .and_then(|update| update.get("version").cloned())
        .unwrap_or_else(|| Value::String(String::new()));
    Some(ParsedObject {
        metadata,
        spec: Some(json!({
            "channel": kv_string(spec, "channel"),
            "clusterID": kv_string(spec, "clusterID"),
            "desiredUpdate": kv_string(kv_node(spec, "desiredUpdate"), "version"),
        })),
        status: Some(json!({
            "desiredVersion": kv_string(kv_node(status, "desired"), "version"),
            "currentVersion": current_version,
            "history": history.into_iter().take(MAX_CLUSTER_VERSION_HISTORY).collect::<Vec<_>>(),
            "conditions": read_conditions(status),
            "availableUpdateCount": kv_array(status, "availableUpdates").len(),
        })),
    })
}

/// `parseOpenShiftObject`.
pub fn parse_openshift_object(resource_type: &str, object: &Value) -> Option<ParsedObject> {
    match resource_type.trim().to_lowercase().as_str() {
        "routes" => parse_route(object),
        "deploymentconfigs" => parse_deployment_config(object),
        "clusteroperators" => parse_cluster_operator(object),
        "clusterversions" => parse_cluster_version(object),
        _ => None,
    }
}

/// `getConditionStatus`: the status of the condition of `kind`, or `""`.
pub fn condition_status(conditions: &[Value], kind: &str) -> String {
    conditions
        .iter()
        .find(|condition| condition.get("type").and_then(Value::as_str) == Some(kind))
        .and_then(|condition| condition.get("status").and_then(Value::as_str))
        .unwrap_or_default()
        .to_string()
}

/// `getClusterOperatorState`.
pub fn cluster_operator_state(conditions: &[Value]) -> &'static str {
    if condition_status(conditions, "Available") == "False" {
        "Unavailable"
    } else if condition_status(conditions, "Degraded") == "True" {
        "Degraded"
    } else if condition_status(conditions, "Progressing") == "True" {
        "Progressing"
    } else if condition_status(conditions, "Available") == "True" {
        "Available"
    } else {
        "Unknown"
    }
}

/// `getClusterVersionState`.
pub fn cluster_version_state(conditions: &[Value]) -> &'static str {
    if condition_status(conditions, "Failing") == "True" {
        "Failing"
    } else if condition_status(conditions, "Progressing") == "True" {
        "Updating"
    } else if condition_status(conditions, "Available") == "True" {
        "Available"
    } else {
        "Unknown"
    }
}

/// `getRouteState`.
pub fn route_state(ingress: &[Value]) -> &'static str {
    let answers: Vec<String> = ingress
        .iter()
        .map(|router| {
            let conditions = router
                .get("conditions")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            condition_status(conditions, "Admitted")
        })
        .collect();
    if answers.iter().any(|answer| answer == "True") {
        "Admitted"
    } else if answers.iter().any(|answer| answer == "False") {
        "Rejected"
    } else {
        "Pending"
    }
}

/// `getDeploymentConfigState`.
pub fn deployment_config_state(spec: &Value, status: &Value) -> &'static str {
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let replicas = number(spec, "replicas");
    let available = number(status, "availableReplicas");
    if spec.get("paused").and_then(Value::as_bool) == Some(true) {
        "Paused"
    } else if replicas == 0.0 {
        "Scaled to zero"
    } else if available >= replicas {
        "Available"
    } else if available > 0.0 {
        "Progressing"
    } else {
        "Unavailable"
    }
}

/// `getOpenShiftInventoryState`: an OpenShift object's state as its row's phase, and
/// whether it is healthy as its `isReady`.
pub fn openshift_inventory_state(kind: &str, object: &ParsedObject) -> Option<(String, bool)> {
    let empty = Value::Null;
    let status = object.status.as_ref().unwrap_or(&empty);
    let conditions = || {
        status
            .get("conditions")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    match kind {
        "ClusterOperator" => {
            let conditions = conditions();
            Some((
                cluster_operator_state(conditions).to_string(),
                condition_status(conditions, "Available") == "True"
                    && condition_status(conditions, "Degraded") != "True",
            ))
        }
        "ClusterVersion" => {
            let conditions = conditions();
            Some((
                cluster_version_state(conditions).to_string(),
                condition_status(conditions, "Available") == "True"
                    && condition_status(conditions, "Failing") != "True",
            ))
        }
        "Route" => {
            let ingress = status
                .get("ingress")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let state = route_state(ingress);
            Some((state.to_string(), state == "Admitted"))
        }
        "DeploymentConfig" => {
            let spec = object.spec.as_ref().unwrap_or(&empty);
            let state = deployment_config_state(spec, status);
            Some((
                state.to_string(),
                state == "Available" || state == "Scaled to zero",
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        json!({ "stringValue": text })
    }
    fn kv(pairs: Vec<(&str, Value)>) -> Value {
        json!({
            "values": pairs
                .into_iter()
                .map(|(k, v)| json!({"key": k, "value": v}))
                .collect::<Vec<_>>()
        })
    }
    fn kvl(pairs: Vec<(&str, Value)>) -> Value {
        json!({ "kvlistValue": kv(pairs) })
    }
    fn arr(items: Vec<Value>) -> Value {
        json!({ "arrayValue": { "values": items } })
    }
    fn meta(name: &str) -> (&'static str, Value) {
        (
            "metadata",
            kvl(vec![("name", s(name)), ("namespace", s("apps"))]),
        )
    }

    #[test]
    fn parses_all_openshift_kinds_and_unknown_returns_none() {
        // Route
        let route = kv(vec![
            meta("web-route"),
            (
                "spec",
                kvl(vec![
                    ("host", s("app.example.com")),
                    ("path", s("/api")),
                    (
                        "to",
                        kvl(vec![
                            ("kind", s("Service")),
                            ("name", s("web-v1")),
                            ("weight", json!({"intValue": "80"})),
                        ]),
                    ),
                    (
                        "alternateBackends",
                        arr(vec![kvl(vec![
                            ("kind", s("Service")),
                            ("name", s("web-v2")),
                        ])]),
                    ),
                    ("port", kvl(vec![("targetPort", s("8080"))])),
                    (
                        "tls",
                        kvl(vec![
                            ("termination", s("edge")),
                            ("insecureEdgeTerminationPolicy", s("Redirect")),
                        ]),
                    ),
                    ("wildcardPolicy", s("None")),
                ]),
            ),
            (
                "status",
                kvl(vec![(
                    "ingress",
                    arr(vec![kvl(vec![
                        ("host", s("app.example.com")),
                        ("routerName", s("default")),
                        ("routerCanonicalHostname", s("router.example.com")),
                        (
                            "conditions",
                            arr(vec![kvl(vec![
                                ("type", s("Admitted")),
                                ("status", s("True")),
                            ])]),
                        ),
                    ])]),
                )]),
            ),
        ]);
        let parsed_route = parse_openshift_object("Routes", &route);
        assert!(parsed_route.is_some());
        if let Some(p) = parsed_route {
            let spec = p.spec.as_ref().unwrap_or(&Value::Null);
            assert_eq!(spec["host"], json!("app.example.com"));
            assert_eq!(spec["to"]["weight"], json!(80));
            assert_eq!(spec["alternateBackends"][0]["weight"], Value::Null);
            assert_eq!(
                openshift_inventory_state("Route", &p),
                Some(("Admitted".to_string(), true))
            );
        }

        // DeploymentConfig with pod template security
        let dc = kv(vec![
            meta("api-dc"),
            (
                "spec",
                kvl(vec![
                    ("replicas", json!({"intValue": "3"})),
                    ("strategy", kvl(vec![("type", s("Rolling"))])),
                    ("selector", kvl(vec![("app", s("api"))])),
                    (
                        "triggers",
                        arr(vec![
                            kvl(vec![("type", s("ConfigChange"))]),
                            kvl(vec![("type", s(""))]),
                        ]),
                    ),
                    ("paused", json!({"boolValue": false})),
                    (
                        "template",
                        kvl(vec![(
                            "spec",
                            kvl(vec![(
                                "containers",
                                arr(vec![kvl(vec![("name", s("api")), ("image", s("api:1"))])]),
                            )]),
                        )]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![
                    ("latestVersion", json!({"intValue": "4"})),
                    ("replicas", json!({"intValue": "3"})),
                    ("readyReplicas", json!({"intValue": "3"})),
                    ("availableReplicas", json!({"intValue": "3"})),
                    ("unavailableReplicas", json!({"intValue": "0"})),
                    ("updatedReplicas", json!({"intValue": "3"})),
                    (
                        "conditions",
                        arr(vec![kvl(vec![
                            ("type", s("Available")),
                            ("status", s("True")),
                        ])]),
                    ),
                ]),
            ),
        ]);
        let parsed_dc = parse_openshift_object("deploymentconfigs", &dc);
        assert!(parsed_dc.is_some());
        if let Some(p) = parsed_dc {
            assert!(p.spec.as_ref().and_then(|s| s.get("security")).is_some());
            assert_eq!(
                openshift_inventory_state("DeploymentConfig", &p),
                Some(("Available".to_string(), true))
            );
        }

        // ClusterOperator
        let co = kv(vec![
            meta("authentication"),
            (
                "status",
                kvl(vec![
                    (
                        "versions",
                        arr(vec![kvl(vec![
                            ("name", s("operator")),
                            ("version", s("4.16.1")),
                        ])]),
                    ),
                    (
                        "conditions",
                        arr(vec![
                            kvl(vec![("type", s("Available")), ("status", s("True"))]),
                            kvl(vec![("type", s("Degraded")), ("status", s("False"))]),
                        ]),
                    ),
                ]),
            ),
        ]);
        let parsed_co = parse_openshift_object("clusteroperators", &co);
        assert!(parsed_co.is_some());
        if let Some(p) = parsed_co {
            assert_eq!(
                openshift_inventory_state("ClusterOperator", &p),
                Some(("Available".to_string(), true))
            );
        }

        // ClusterVersion with > MAX_CLUSTER_VERSION_HISTORY entries + empty version filtered out
        let mut history_items = vec![kvl(vec![("version", s("")), ("state", s("Partial"))])];
        for i in 0..12 {
            history_items.push(kvl(vec![
                ("version", s(&format!("4.16.{i}"))),
                ("state", s(if i == 1 { "Completed" } else { "Partial" })),
                ("startedTime", s("2026-01-01T00:00:00Z")),
                ("completionTime", s("2026-01-01T01:00:00Z")),
            ]));
        }
        let cv = kv(vec![
            meta("version"),
            (
                "spec",
                kvl(vec![
                    ("channel", s("stable-4.16")),
                    ("clusterID", s("cid-1")),
                    ("desiredUpdate", kvl(vec![("version", s("4.16.12"))])),
                ]),
            ),
            (
                "status",
                kvl(vec![
                    ("desired", kvl(vec![("version", s("4.16.12"))])),
                    ("history", arr(history_items)),
                    (
                        "availableUpdates",
                        arr(vec![kvl(vec![("version", s("4.16.13"))])]),
                    ),
                    (
                        "conditions",
                        arr(vec![
                            kvl(vec![("type", s("Available")), ("status", s("True"))]),
                            kvl(vec![("type", s("Failing")), ("status", s("False"))]),
                        ]),
                    ),
                ]),
            ),
        ]);
        let parsed_cv = parse_openshift_object("clusterversions", &cv);
        assert!(parsed_cv.is_some());
        if let Some(p) = parsed_cv {
            let status = p.status.as_ref().unwrap_or(&Value::Null);
            assert_eq!(status["currentVersion"], json!("4.16.1"));
            assert_eq!(
                status["history"].as_array().map(Vec::len),
                Some(MAX_CLUSTER_VERSION_HISTORY)
            );
            assert_eq!(status["availableUpdateCount"], json!(1));
            assert_eq!(
                openshift_inventory_state("ClusterVersion", &p),
                Some(("Available".to_string(), true))
            );
            assert_eq!(openshift_inventory_state("Pod", &p), None);
        }

        assert!(parse_openshift_object("unknown", &cv).is_none());
        assert!(parse_openshift_object("routes", &kv(vec![])).is_none());
    }

    #[test]
    fn evaluates_all_openshift_state_machines() {
        // ClusterOperator
        assert_eq!(
            cluster_operator_state(&[json!({"type": "Available", "status": "False"})]),
            "Unavailable"
        );
        assert_eq!(
            cluster_operator_state(&[
                json!({"type": "Available", "status": "True"}),
                json!({"type": "Degraded", "status": "True"}),
            ]),
            "Degraded"
        );
        assert_eq!(
            cluster_operator_state(&[
                json!({"type": "Available", "status": "True"}),
                json!({"type": "Progressing", "status": "True"}),
            ]),
            "Progressing"
        );
        assert_eq!(
            cluster_operator_state(&[json!({"type": "Available", "status": "True"})]),
            "Available"
        );
        assert_eq!(cluster_operator_state(&[]), "Unknown");

        // ClusterVersion
        assert_eq!(
            cluster_version_state(&[json!({"type": "Failing", "status": "True"})]),
            "Failing"
        );
        assert_eq!(
            cluster_version_state(&[json!({"type": "Progressing", "status": "True"})]),
            "Updating"
        );
        assert_eq!(
            cluster_version_state(&[json!({"type": "Available", "status": "True"})]),
            "Available"
        );
        assert_eq!(cluster_version_state(&[]), "Unknown");

        // Route
        assert_eq!(
            route_state(&[json!({"conditions": [{"type": "Admitted", "status": "True"}]})]),
            "Admitted"
        );
        assert_eq!(
            route_state(&[json!({"conditions": [{"type": "Admitted", "status": "False"}]})]),
            "Rejected"
        );
        assert_eq!(route_state(&[json!({"conditions": []})]), "Pending");

        // DeploymentConfig
        assert_eq!(
            deployment_config_state(&json!({"paused": true, "replicas": 2}), &json!({})),
            "Paused"
        );
        assert_eq!(
            deployment_config_state(&json!({"replicas": 0}), &json!({})),
            "Scaled to zero"
        );
        assert_eq!(
            deployment_config_state(&json!({"replicas": 3}), &json!({"availableReplicas": 3})),
            "Available"
        );
        assert_eq!(
            deployment_config_state(&json!({"replicas": 3}), &json!({"availableReplicas": 1})),
            "Progressing"
        );
        assert_eq!(
            deployment_config_state(&json!({"replicas": 3}), &json!({"availableReplicas": 0})),
            "Unavailable"
        );
    }
}
