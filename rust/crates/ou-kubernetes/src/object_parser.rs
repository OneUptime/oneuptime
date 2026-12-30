//! A k8sobjects record's object, parsed into what a cluster's inventory row keeps of it
//! (Node's `KubernetesObjectParser`): its metadata, and its `spec` and `status` in the
//! shape the Dashboard and the health rules read. Each parser mirrors Node's, field for
//! field: a field Node left out (`undefined`) is left out here, so the stored JSON is
//! the same.

use crate::js::{parse_int, parse_int_or_zero, utf16_len, utf16_prefix};
use crate::node_benchmark::{
    is_node_benchmark_pod, read_node_benchmark_message, NODE_BENCHMARK_CONTAINER,
};
use crate::otlp_kv::{
    array_items, array_strings, count_array_values, entries, kv_nested_string, kv_node, kv_record,
    kv_string, kv_string_list, kv_value, KvValue,
};
use crate::plain::kv_list_to_plain;
use crate::pod_security::read_pod_security;
use ou_config::each_once;
use serde_json::{json, Map, Value};

/// `KubernetesObjectMetadata`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metadata {
    /// `metadata.name`.
    pub name: String,
    /// `metadata.namespace` (`""` for cluster-scoped objects).
    pub namespace: String,
    /// `metadata.uid`.
    pub uid: String,
    /// `metadata.resourceVersion` (`""` when the record carried none).
    pub resource_version: String,
    /// `metadata.creationTimestamp`.
    pub creation_timestamp: String,
    /// `metadata.labels`, as text.
    pub labels: Map<String, Value>,
    /// `metadata.annotations`, as text.
    pub annotations: Map<String, Value>,
    /// `metadata.ownerReferences`: `{kind, name, uid}` each.
    pub owner_references: Vec<Value>,
}

/// A parsed object: its metadata, and the `spec` / `status` its row stores (`None`
/// where Node's typed object had none).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedObject {
    /// The object's metadata.
    pub metadata: Metadata,
    /// What the row stores as `spec`.
    pub spec: Option<Value>,
    /// What the row stores as `status`.
    pub status: Option<Value>,
}

/// `KUBERNETES_STATUS_MESSAGE_MAX_LENGTH`: the longest kubelet / scheduler message kept.
pub const KUBERNETES_STATUS_MESSAGE_MAX_LENGTH: usize = 1024;

/// `shortenKubernetesMessage`: trimmed, and cut to the maximum with an ellipsis.
pub fn shorten_kubernetes_message(message: &str) -> String {
    let trimmed = message.trim();
    if utf16_len(trimmed) <= KUBERNETES_STATUS_MESSAGE_MAX_LENGTH {
        return trimmed.to_string();
    }
    format!(
        "{}…",
        utf16_prefix(trimmed, KUBERNETES_STATUS_MESSAGE_MAX_LENGTH - 1)
    )
}

/// `parseMetadata`.
pub fn parse_metadata(kv_list: &Value) -> Metadata {
    let owner_references: Vec<Value> = kv_node(Some(kv_list), "ownerReferences")
        .map(|refs| {
            array_items(Some(refs))
                .into_iter()
                .map(|owner| {
                    json!({
                        "kind": kv_string(Some(owner), "kind"),
                        "name": kv_string(Some(owner), "name"),
                        "uid": kv_string(Some(owner), "uid"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Metadata {
        name: kv_string(Some(kv_list), "name"),
        namespace: kv_string(Some(kv_list), "namespace"),
        uid: kv_string(Some(kv_list), "uid"),
        resource_version: kv_string(Some(kv_list), "resourceVersion"),
        creation_timestamp: kv_string(Some(kv_list), "creationTimestamp"),
        labels: kv_node(Some(kv_list), "labels")
            .map(|labels| kv_record(Some(labels)))
            .unwrap_or_default(),
        annotations: kv_node(Some(kv_list), "annotations")
            .map(|annotations| kv_record(Some(annotations)))
            .unwrap_or_default(),
        owner_references,
    }
}

/// `POD_TEMPLATE_PATH`: where a workload holds its pod template.
pub const POD_TEMPLATE_PATH: &[&str] = &["template"];

/// `CRON_JOB_POD_TEMPLATE_PATH`: where a CronJob holds its Jobs' pod template.
pub const CRON_JOB_POD_TEMPLATE_PATH: &[&str] = &["jobTemplate", "spec", "template"];

/// `readPodTemplateSecurity`: what a workload's pod template says about its pods'
/// security, or `None` when it holds no template.
pub fn read_pod_template_security(spec: Option<&Value>, template_path: &[&str]) -> Option<Value> {
    let mut template = spec?;
    for key in template_path {
        template = kv_node(Some(template), key)?;
    }
    let pod_spec = kv_node(Some(template), "spec")?;
    let annotations = kv_node(Some(template), "metadata")
        .map(|metadata| parse_metadata(metadata).annotations)
        .unwrap_or_default();
    Some(read_pod_security(
        &kv_list_to_plain(Some(pod_spec)),
        &annotations,
    ))
}

fn with_template_security(spec: &mut Value, security: Option<Value>) {
    if let (Some(map), Some(security)) = (spec.as_object_mut(), security) {
        map.insert("security".into(), security);
    }
}

const REDACTED_SECRET_VALUE: &str = "[REDACTED]";

const SENSITIVE_ENV_SUBSTRINGS: [&str; 22] = [
    "PASSWORD",
    "PASSWD",
    "SECRET",
    "TOKEN",
    "API_KEY",
    "APIKEY",
    "PRIVATE_KEY",
    "PRIVATEKEY",
    "ACCESS_KEY",
    "CREDENTIAL",
    "AUTH",
    "DATABASE_URL",
    "DB_URL",
    "CONNECTION_STRING",
    "DSN",
    "SIGNING_KEY",
    "ENCRYPTION_KEY",
    "BEARER",
    "COOKIE",
    "SESSION_KEY",
    "JWT",
    "WEBHOOK_URL",
];

const SENSITIVE_ARG_FLAGS: [&str; 12] = [
    "--password",
    "--passwd",
    "--secret",
    "--token",
    "--api-key",
    "--apikey",
    "--client-secret",
    "--access-key",
    "--private-key",
    "--auth",
    "--dsn",
    "--database-url",
];

fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    SENSITIVE_ENV_SUBSTRINGS
        .iter()
        .any(|needle| upper.contains(needle))
}

fn looks_like_secret_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || trimmed.starts_with("ghp_")
        || trimmed.starts_with("gho_")
        || trimmed.starts_with("github_pat_")
        || trimmed.starts_with("sk-")
        || trimmed.starts_with("AKIA")
        || trimmed.starts_with("ASIA")
        || trimmed.starts_with("xoxb-")
        || trimmed.starts_with("xoxp-")
        || trimmed.starts_with("-----BEGIN ")
    {
        return true;
    }
    // URL containing embedded credentials (`scheme://user:pass@host`)
    if let Some(after_scheme) = trimmed.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if let Some((userinfo, _)) = authority.split_once('@') {
            if userinfo.contains(':') {
                return true;
            }
        }
    }
    false
}

fn redact_container_args(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push(REDACTED_SECRET_VALUE.to_string());
            redact_next = false;
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if SENSITIVE_ARG_FLAGS.contains(&lower.as_str()) {
            out.push(arg);
            redact_next = true;
            continue;
        }
        if let Some((flag, val)) = arg.split_once('=') {
            let flag_lower = flag.to_ascii_lowercase();
            if SENSITIVE_ARG_FLAGS.contains(&flag_lower.as_str())
                || is_sensitive_env_name(flag.trim_start_matches('-'))
                || looks_like_secret_value(val)
            {
                out.push(format!("{flag}={REDACTED_SECRET_VALUE}"));
                continue;
            }
        }
        if looks_like_secret_value(&arg) {
            out.push(REDACTED_SECRET_VALUE.to_string());
        } else {
            out.push(arg);
        }
    }
    out
}

fn parse_container_env(env: Option<&Value>) -> Vec<Value> {
    let Some(env) = env else {
        return Vec::new();
    };
    array_items(Some(env))
        .into_iter()
        .map(|variable| {
            let name = kv_string(Some(variable), "name");
            let direct = kv_string(Some(variable), "value");
            let value = if !direct.is_empty() {
                if is_sensitive_env_name(&name) || looks_like_secret_value(&direct) {
                    REDACTED_SECRET_VALUE.to_string()
                } else {
                    direct
                }
            } else if let Some(value_from) = kv_node(Some(variable), "valueFrom") {
                if let Some(secret) = kv_node(Some(value_from), "secretKeyRef") {
                    format!(
                        "<Secret: {}/{}>",
                        kv_string(Some(secret), "name"),
                        kv_string(Some(secret), "key")
                    )
                } else if let Some(config_map) = kv_node(Some(value_from), "configMapKeyRef") {
                    format!(
                        "<ConfigMap: {}/{}>",
                        kv_string(Some(config_map), "name"),
                        kv_string(Some(config_map), "key")
                    )
                } else if let Some(field) = kv_node(Some(value_from), "fieldRef") {
                    format!("<FieldRef: {}>", kv_string(Some(field), "fieldPath"))
                } else {
                    "<from valueFrom>".to_string()
                }
            } else {
                String::new()
            };
            json!({ "name": name, "value": value })
        })
        .collect()
}

/// `parseContainerSpec`.
pub fn parse_container_spec(container: &Value) -> Value {
    let kv = Some(container);
    let ports: Vec<Value> = kv_node(kv, "ports")
        .map(|ports| {
            array_items(Some(ports))
                .into_iter()
                .map(|port| {
                    let protocol = kv_string(Some(port), "protocol");
                    json!({
                        "name": kv_string(Some(port), "name"),
                        "containerPort": parse_int_or_zero(&kv_string(Some(port), "containerPort")),
                        "protocol": if protocol.is_empty() { "TCP".to_string() } else { protocol },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let env = parse_container_env(kv_node(kv, "env"));
    let volume_mounts: Vec<Value> = kv_node(kv, "volumeMounts")
        .map(|mounts| {
            array_items(Some(mounts))
                .into_iter()
                .map(|mount| {
                    json!({
                        "name": kv_string(Some(mount), "name"),
                        "mountPath": kv_string(Some(mount), "mountPath"),
                        "readOnly": kv_string(Some(mount), "readOnly") == "true",
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let resources = kv_node(kv, "resources");
    let requests = kv_node(resources, "requests")
        .map(|requests| kv_record(Some(requests)))
        .unwrap_or_default();
    let limits = kv_node(resources, "limits")
        .map(|limits| kv_record(Some(limits)))
        .unwrap_or_default();
    json!({
        "name": kv_string(kv, "name"),
        "image": kv_string(kv, "image"),
        "command": array_strings(kv_node(kv, "command")),
        "args": redact_container_args(array_strings(kv_node(kv, "args"))),
        "env": env,
        "ports": ports,
        "resources": { "requests": requests, "limits": limits },
        "volumeMounts": volume_mounts,
    })
}

/// `parseConditions`.
pub fn parse_conditions(conditions: Option<&Value>) -> Vec<Value> {
    let Some(conditions) = conditions else {
        return Vec::new();
    };
    array_items(Some(conditions))
        .into_iter()
        .map(|condition| {
            json!({
                "type": kv_string(Some(condition), "type"),
                "status": kv_string(Some(condition), "status"),
                "reason": kv_string(Some(condition), "reason"),
                "message": kv_string(Some(condition), "message"),
                "lastTransitionTime": kv_string(Some(condition), "lastTransitionTime"),
            })
        })
        .collect()
}

/// A container state (`running` / `waiting` / `terminated`) and its details.
struct ContainerState {
    state: String,
    reason: String,
    message: String,
    exit_code: Option<i64>,
    started_at: String,
    finished_at: String,
}

fn parse_container_state(state: Option<KvValue<'_>>) -> Option<ContainerState> {
    let node = state?.node()?;
    let first = entries(Some(node)).first()?;
    let state = first
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if state.is_empty() {
        return None;
    }
    let detail = first
        .get("value")
        .and_then(|value| {
            value
                .get("kvlistValue")
                .or_else(|| value.get("kvlist_value"))
        })
        .filter(|detail| crate::js::is_truthy(Some(detail)));
    let exit_code_text = detail.map_or_else(String::new, |d| kv_string(Some(d), "exitCode"));
    Some(ContainerState {
        state,
        reason: detail.map_or_else(String::new, |d| kv_string(Some(d), "reason")),
        message: detail.map_or_else(String::new, |d| {
            shorten_kubernetes_message(&kv_string(Some(d), "message"))
        }),
        exit_code: if exit_code_text.is_empty() {
            None
        } else {
            parse_int(&exit_code_text)
        },
        started_at: detail.map_or_else(String::new, |d| kv_string(Some(d), "startedAt")),
        finished_at: detail.map_or_else(String::new, |d| kv_string(Some(d), "finishedAt")),
    })
}

fn read_pod_node_benchmark(status: &Value) -> Option<Value> {
    let statuses = kv_node(Some(status), "containerStatuses")?;
    for container in array_items(Some(statuses)) {
        if kv_string(Some(container), "name") != NODE_BENCHMARK_CONTAINER {
            continue;
        }
        let state = kv_node(Some(container), "state");
        let first = entries(state).first()?;
        if first.get("key").and_then(Value::as_str) != Some("terminated") {
            return None;
        }
        let detail = first
            .get("value")
            .and_then(|value| {
                value
                    .get("kvlistValue")
                    .or_else(|| value.get("kvlist_value"))
            })
            .filter(|detail| crate::js::is_truthy(Some(detail)))?;
        let finished_at = kv_string(Some(detail), "finishedAt");
        return read_node_benchmark_message(
            &kv_string(Some(detail), "message"),
            (!finished_at.is_empty()).then_some(finished_at.as_str()),
        );
    }
    None
}

fn parse_container_statuses(statuses: Option<&Value>) -> Vec<Value> {
    let Some(statuses) = statuses else {
        return Vec::new();
    };
    array_items(Some(statuses))
        .into_iter()
        .map(|container| {
            let current = parse_container_state(kv_value(Some(container), "state"));
            let last = parse_container_state(kv_value(Some(container), "lastState"))
                .filter(|last| last.state == "terminated");
            let mut status = Map::new();
            status.insert("name".into(), json!(kv_string(Some(container), "name")));
            status.insert(
                "ready".into(),
                json!(kv_string(Some(container), "ready") == "true"),
            );
            status.insert(
                "restartCount".into(),
                json!(parse_int_or_zero(&kv_string(
                    Some(container),
                    "restartCount"
                ))),
            );
            status.insert(
                "state".into(),
                json!(current
                    .as_ref()
                    .map(|c| c.state.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Unknown".to_string())),
            );
            status.insert(
                "reason".into(),
                json!(current
                    .as_ref()
                    .map(|c| c.reason.clone())
                    .unwrap_or_default()),
            );
            status.insert("image".into(), json!(kv_string(Some(container), "image")));
            if let Some(current) = &current {
                if !current.message.is_empty() {
                    status.insert("message".into(), json!(current.message));
                }
                if current.state == "terminated" {
                    if let Some(code) = current.exit_code {
                        status.insert("exitCode".into(), json!(code));
                    }
                }
                if !current.started_at.is_empty() {
                    status.insert("startedAt".into(), json!(current.started_at));
                }
            }
            if let Some(last) = last {
                status.insert("lastTerminationReason".into(), json!(last.reason));
                status.insert(
                    "lastTerminationExitCode".into(),
                    last.exit_code.map_or(Value::Null, |code| json!(code)),
                );
                status.insert("lastTerminatedAt".into(), json!(last.finished_at));
            }
            Value::Object(status)
        })
        .collect()
}

fn metadata_node(object: &Value) -> Option<&Value> {
    kv_node(Some(object), "metadata")
}

/// `parsePodObject`.
pub fn parse_pod_object(object: &Value) -> Option<ParsedObject> {
    let metadata = parse_metadata(metadata_node(object)?);
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");

    let containers: Vec<Value> = kv_node(spec, "containers")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(parse_container_spec)
                .collect()
        })
        .unwrap_or_default();
    let init_containers: Vec<Value> = kv_node(spec, "initContainers")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(parse_container_spec)
                .collect()
        })
        .unwrap_or_default();

    let volumes: Vec<Value> = kv_node(spec, "volumes")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|volume| {
                    let name = kv_string(Some(volume), "name");
                    let mut kind = "unknown".to_string();
                    let mut source = String::new();
                    for entry in entries(Some(volume)) {
                        let key = entry.get("key").and_then(Value::as_str).unwrap_or_default();
                        if key == "name" {
                            continue;
                        }
                        kind = key.to_string();
                        if let Some(inner) = entry
                            .get("value")
                            .and_then(|value| {
                                value
                                    .get("kvlistValue")
                                    .or_else(|| value.get("kvlist_value"))
                            })
                            .filter(|inner| crate::js::is_truthy(Some(inner)))
                        {
                            source = [
                                kv_string(Some(inner), "name"),
                                kv_string(Some(inner), "path"),
                                kv_string(Some(inner), "claimName"),
                            ]
                            .into_iter()
                            .find(|text| !text.is_empty())
                            .unwrap_or_else(|| kind.clone());
                        }
                        break;
                    }
                    json!({ "name": name, "type": kind, "source": source })
                })
                .collect()
        })
        .unwrap_or_default();

    let tolerations: Vec<Value> = kv_node(spec, "tolerations")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|toleration| {
                    json!({
                        "key": kv_string(Some(toleration), "key"),
                        "operator": kv_string(Some(toleration), "operator"),
                        "value": kv_string(Some(toleration), "value"),
                        "effect": kv_string(Some(toleration), "effect"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let node_selector = kv_node(spec, "nodeSelector")
        .map(|selector| kv_record(Some(selector)))
        .unwrap_or_default();

    let mut pod_status = Map::new();
    let read = |key: &str| status.map_or_else(String::new, |s| kv_string(Some(s), key));
    pod_status.insert("phase".into(), json!(read("phase")));
    pod_status.insert("podIP".into(), json!(read("podIP")));
    pod_status.insert("hostIP".into(), json!(read("hostIP")));
    pod_status.insert("qosClass".into(), json!(read("qosClass")));
    pod_status.insert(
        "conditions".into(),
        Value::Array(parse_conditions(kv_node(status, "conditions"))),
    );
    pod_status.insert(
        "containerStatuses".into(),
        Value::Array(parse_container_statuses(kv_node(
            status,
            "containerStatuses",
        ))),
    );
    pod_status.insert(
        "initContainerStatuses".into(),
        Value::Array(parse_container_statuses(kv_node(
            status,
            "initContainerStatuses",
        ))),
    );
    let reason = read("reason");
    if !reason.is_empty() {
        pod_status.insert("reason".into(), json!(reason));
    }
    let message = shorten_kubernetes_message(&read("message"));
    if !message.is_empty() {
        pod_status.insert("message".into(), json!(message));
    }
    let start_time = read("startTime");
    if !start_time.is_empty() {
        pod_status.insert("startTime".into(), json!(start_time));
    }

    let node_benchmark = if is_node_benchmark_pod(&metadata.labels) {
        status.and_then(read_pod_node_benchmark)
    } else {
        None
    };

    let mut pod_spec = Map::new();
    pod_spec.insert("containers".into(), Value::Array(containers));
    pod_spec.insert("initContainers".into(), Value::Array(init_containers));
    pod_spec.insert(
        "serviceAccountName".into(),
        json!(spec.map_or_else(String::new, |s| kv_string(Some(s), "serviceAccountName"))),
    );
    pod_spec.insert(
        "nodeName".into(),
        json!(spec.map_or_else(String::new, |s| kv_string(Some(s), "nodeName"))),
    );
    pod_spec.insert("nodeSelector".into(), Value::Object(node_selector));
    pod_spec.insert("tolerations".into(), Value::Array(tolerations));
    pod_spec.insert("volumes".into(), Value::Array(volumes));
    if let Some(spec) = spec {
        pod_spec.insert(
            "security".into(),
            read_pod_security(&kv_list_to_plain(Some(spec)), &metadata.annotations),
        );
    }
    if let Some(node_benchmark) = node_benchmark {
        pod_spec.insert("nodeBenchmark".into(), node_benchmark);
    }

    Some(ParsedObject {
        metadata,
        spec: Some(Value::Object(pod_spec)),
        status: Some(Value::Object(pod_status)),
    })
}

/// `parseNodeObject`.
pub fn parse_node_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let status = kv_node(Some(object), "status");
    let spec = kv_node(Some(object), "spec");
    let node_info = kv_node(status, "nodeInfo");
    let info = |key: &str| node_info.map_or_else(String::new, |n| kv_string(Some(n), key));
    let addresses: Vec<Value> = kv_node(status, "addresses")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|address| {
                    json!({
                        "type": kv_string(Some(address), "type"),
                        "address": kv_string(Some(address), "address"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let node_status = json!({
        "conditions": parse_conditions(kv_node(status, "conditions")),
        "nodeInfo": {
            "osImage": info("osImage"),
            "kernelVersion": info("kernelVersion"),
            "containerRuntimeVersion": info("containerRuntimeVersion"),
            "kubeletVersion": info("kubeletVersion"),
            "architecture": info("architecture"),
            "operatingSystem": info("operatingSystem"),
        },
        "allocatable": kv_node(status, "allocatable").map(|a| kv_record(Some(a))).unwrap_or_default(),
        "capacity": kv_node(status, "capacity").map(|c| kv_record(Some(c))).unwrap_or_default(),
        "addresses": addresses,
    });
    let node_spec = spec.map(|spec| {
        let taints: Vec<Value> = kv_node(Some(spec), "taints")
            .map(|list| {
                array_items(Some(list))
                    .into_iter()
                    .map(|taint| {
                        json!({
                            "key": kv_string(Some(taint), "key"),
                            "value": kv_string(Some(taint), "value"),
                            "effect": kv_string(Some(taint), "effect"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut node_spec = json!({
            "unschedulable": kv_string(Some(spec), "unschedulable") == "true",
            "taints": taints,
        });
        let provider_id = kv_string(Some(spec), "providerID");
        if let (Some(map), false) = (node_spec.as_object_mut(), provider_id.is_empty()) {
            map.insert("providerID".into(), json!(provider_id));
        }
        node_spec
    });
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: node_spec,
        status: Some(node_status),
    })
}

fn match_labels(spec: Option<&Value>) -> Map<String, Value> {
    kv_node(kv_node(spec, "selector"), "matchLabels")
        .map(|labels| kv_record(Some(labels)))
        .unwrap_or_default()
}

fn number_of(kv: Option<&Value>, key: &str) -> i64 {
    kv.map_or(0, |kv| parse_int_or_zero(&kv_string(Some(kv), key)))
}

fn text_of(kv: Option<&Value>, key: &str) -> String {
    kv.map_or_else(String::new, |kv| kv_string(Some(kv), key))
}

/// `parseDeploymentObject`.
pub fn parse_deployment_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "replicas": number_of(spec, "replicas"),
        "strategy": text_of(kv_node(spec, "strategy"), "type"),
        "selector": match_labels(spec),
        "paused": text_of(spec, "paused") == "true",
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "replicas": number_of(status, "replicas"),
            "readyReplicas": number_of(status, "readyReplicas"),
            "availableReplicas": number_of(status, "availableReplicas"),
            "unavailableReplicas": number_of(status, "unavailableReplicas"),
            "conditions": parse_conditions(kv_node(status, "conditions")),
            "updatedReplicas": number_of(status, "updatedReplicas"),
        })),
    })
}

/// `parseStatefulSetObject`.
pub fn parse_stateful_set_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "replicas": number_of(spec, "replicas"),
        "serviceName": text_of(spec, "serviceName"),
        "podManagementPolicy": text_of(spec, "podManagementPolicy"),
        "updateStrategy": text_of(kv_node(spec, "updateStrategy"), "type"),
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "replicas": number_of(status, "replicas"),
            "readyReplicas": number_of(status, "readyReplicas"),
            "currentReplicas": number_of(status, "currentReplicas"),
            "updatedReplicas": number_of(status, "updatedReplicas"),
            "availableReplicas": number_of(status, "availableReplicas"),
            "currentRevision": text_of(status, "currentRevision"),
            "updateRevision": text_of(status, "updateRevision"),
        })),
    })
}

/// `parseDaemonSetObject`.
pub fn parse_daemon_set_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "updateStrategy": text_of(kv_node(spec, "updateStrategy"), "type"),
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "desiredNumberScheduled": number_of(status, "desiredNumberScheduled"),
            "currentNumberScheduled": number_of(status, "currentNumberScheduled"),
            "numberReady": number_of(status, "numberReady"),
            "numberMisscheduled": number_of(status, "numberMisscheduled"),
            "numberAvailable": number_of(status, "numberAvailable"),
            "updatedNumberScheduled": number_of(status, "updatedNumberScheduled"),
            "numberUnavailable": number_of(status, "numberUnavailable"),
        })),
    })
}

/// `parseReplicaSetObject`.
pub fn parse_replica_set_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "replicas": number_of(spec, "replicas"),
        "selector": match_labels(spec),
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "replicas": number_of(status, "replicas"),
            "readyReplicas": number_of(status, "readyReplicas"),
            "availableReplicas": number_of(status, "availableReplicas"),
        })),
    })
}

/// `parseJobObject`.
pub fn parse_job_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "completions": number_of(spec, "completions"),
        "parallelism": number_of(spec, "parallelism"),
        "backoffLimit": number_of(spec, "backoffLimit"),
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, POD_TEMPLATE_PATH),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "active": number_of(status, "active"),
            "succeeded": number_of(status, "succeeded"),
            "failed": number_of(status, "failed"),
            "startTime": text_of(status, "startTime"),
            "completionTime": text_of(status, "completionTime"),
            "conditions": parse_conditions(kv_node(status, "conditions")),
        })),
    })
}

/// `parseCronJobObject`.
pub fn parse_cron_job_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "schedule": text_of(spec, "schedule"),
        "suspend": text_of(spec, "suspend") == "true",
        "concurrencyPolicy": text_of(spec, "concurrencyPolicy"),
        "successfulJobsHistoryLimit": number_of(spec, "successfulJobsHistoryLimit"),
        "failedJobsHistoryLimit": number_of(spec, "failedJobsHistoryLimit"),
    });
    with_template_security(
        &mut spec_value,
        read_pod_template_security(spec, CRON_JOB_POD_TEMPLATE_PATH),
    );
    // status.active is the list of the Jobs it runs now: count them.
    let active_count = status.map_or(0, |status| {
        let counted = count_array_values(kv_value(Some(status), "active").as_ref());
        if counted > 0 {
            i64::try_from(counted).unwrap_or(i64::MAX)
        } else {
            parse_int_or_zero(&kv_string(Some(status), "active"))
        }
    });
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(spec_value),
        status: Some(json!({
            "lastScheduleTime": text_of(status, "lastScheduleTime"),
            "activeCount": active_count,
            "lastSuccessfulTime": text_of(status, "lastSuccessfulTime"),
        })),
    })
}

/// `parseNamespaceObject`.
pub fn parse_namespace_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    // The controller's own first, then an operator's, each once.
    let finalizers = each_once(
        kv_string_list(spec, "finalizers")
            .into_iter()
            .chain(kv_string_list(Some(metadata_kv), "finalizers")),
    );
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(json!({ "finalizers": finalizers })),
        status: Some(json!({
            "phase": text_of(status, "phase"),
            "conditions": parse_conditions(kv_node(status, "conditions")),
        })),
    })
}

/// `parsePVCObject`.
pub fn parse_pvc_object(object: &Value) -> Option<ParsedObject> {
    let metadata = parse_metadata(metadata_node(object)?);
    if metadata.name.is_empty() {
        return None;
    }
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let mut spec_value = json!({
        "accessModes": array_strings(kv_node(spec, "accessModes")),
        "storageClassName": text_of(spec, "storageClassName"),
        "volumeName": text_of(spec, "volumeName"),
        "resources": {
            "requests": {
                "storage": kv_node(spec, "resources")
                    .map_or_else(String::new, |r| kv_nested_string(Some(r), "requests", "storage")),
            },
        },
    });
    let volume_mode = text_of(spec, "volumeMode");
    if let (Some(map), false) = (spec_value.as_object_mut(), volume_mode.is_empty()) {
        map.insert("volumeMode".into(), json!(volume_mode));
    }
    Some(ParsedObject {
        metadata,
        spec: Some(spec_value),
        status: Some(json!({
            "phase": text_of(status, "phase"),
            "capacity": {
                "storage": status.map_or_else(String::new, |s| kv_nested_string(Some(s), "capacity", "storage")),
            },
        })),
    })
}

/// `parsePVObject`.
pub fn parse_pv_object(object: &Value) -> Option<ParsedObject> {
    let metadata = parse_metadata(metadata_node(object)?);
    if metadata.name.is_empty() {
        return None;
    }
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let claim_ref = kv_node(spec, "claimRef");
    Some(ParsedObject {
        metadata,
        spec: Some(json!({
            "capacity": {
                "storage": spec.map_or_else(String::new, |s| kv_nested_string(Some(s), "capacity", "storage")),
            },
            "accessModes": array_strings(kv_node(spec, "accessModes")),
            "storageClassName": text_of(spec, "storageClassName"),
            "persistentVolumeReclaimPolicy": text_of(spec, "persistentVolumeReclaimPolicy"),
            "claimRef": {
                "name": text_of(claim_ref, "name"),
                "namespace": text_of(claim_ref, "namespace"),
            },
        })),
        status: Some(json!({ "phase": text_of(status, "phase") })),
    })
}

/// `parseHPAObject`.
pub fn parse_hpa_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let target_ref = kv_node(spec, "scaleTargetRef");
    let metrics: Vec<Value> = kv_node(spec, "metrics")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|metric| {
                    let resource = kv_node(Some(metric), "resource");
                    let target = kv_node(resource, "target");
                    let target_value = ["averageUtilization", "averageValue", "value"]
                        .into_iter()
                        .map(|key| text_of(target, key))
                        .find(|text| !text.is_empty())
                        .unwrap_or_default();
                    json!({
                        "type": kv_string(Some(metric), "type"),
                        "resourceName": text_of(resource, "name"),
                        "targetType": text_of(target, "type"),
                        "targetValue": target_value,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(json!({
            "minReplicas": number_of(spec, "minReplicas"),
            "maxReplicas": number_of(spec, "maxReplicas"),
            "scaleTargetRef": {
                "kind": text_of(target_ref, "kind"),
                "name": text_of(target_ref, "name"),
            },
            "metrics": metrics,
        })),
        status: Some(json!({
            "currentReplicas": number_of(status, "currentReplicas"),
            "desiredReplicas": number_of(status, "desiredReplicas"),
            "conditions": parse_conditions(kv_node(status, "conditions")),
        })),
    })
}

/// `parseServiceObject`.
pub fn parse_service_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let ports: Vec<Value> = kv_node(spec, "ports")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|port| {
                    json!({
                        "name": kv_string(Some(port), "name"),
                        "protocol": kv_string(Some(port), "protocol"),
                        "port": parse_int_or_zero(&kv_string(Some(port), "port")),
                        "targetPort": kv_string(Some(port), "targetPort"),
                        "nodePort": parse_int_or_zero(&kv_string(Some(port), "nodePort")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let ingress: Vec<Value> = kv_node(kv_node(status, "loadBalancer"), "ingress")
        .map(|list| {
            array_items(Some(list))
                .into_iter()
                .map(|address| {
                    let hostname = kv_string(Some(address), "hostname");
                    if hostname.is_empty() {
                        kv_string(Some(address), "ip")
                    } else {
                        hostname
                    }
                })
                .filter(|address| !address.is_empty())
                .map(Value::String)
                .collect()
        })
        .unwrap_or_default();
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(json!({
            "type": text_of(spec, "type"),
            "clusterIP": text_of(spec, "clusterIP"),
            "externalName": text_of(spec, "externalName"),
            "sessionAffinity": text_of(spec, "sessionAffinity"),
            "selector": kv_node(spec, "selector").map(|s| kv_record(Some(s))).unwrap_or_default(),
            "ports": ports,
        })),
        status: Some(json!({ "loadBalancerIngress": ingress })),
    })
}

/// `parseVPAObject`.
pub fn parse_vpa_object(object: &Value) -> Option<ParsedObject> {
    let metadata_kv = metadata_node(object)?;
    let spec = kv_node(Some(object), "spec");
    let status = kv_node(Some(object), "status");
    let target_ref = kv_node(spec, "targetRef");
    let update_policy = kv_node(spec, "updatePolicy");
    let record = |kv: Option<&Value>| kv.map(|kv| kv_record(Some(kv))).unwrap_or_default();
    let recommendations: Vec<Value> = kv_node(
        kv_node(status, "recommendation"),
        "containerRecommendations",
    )
    .map(|list| {
        array_items(Some(list))
            .into_iter()
            .map(|recommendation| {
                let r = Some(recommendation);
                json!({
                    "containerName": kv_string(r, "containerName"),
                    "target": record(kv_node(r, "target")),
                    "lowerBound": record(kv_node(r, "lowerBound")),
                    "upperBound": record(kv_node(r, "upperBound")),
                })
            })
            .collect()
    })
    .unwrap_or_default();
    Some(ParsedObject {
        metadata: parse_metadata(metadata_kv),
        spec: Some(json!({
            "targetRef": {
                "kind": text_of(target_ref, "kind"),
                "name": text_of(target_ref, "name"),
            },
            "updatePolicy": { "updateMode": text_of(update_policy, "updateMode") },
            "resourcePolicy": text_of(spec, "resourcePolicy"),
        })),
        status: Some(json!({
            "recommendation": { "containerRecommendations": recommendations },
        })),
    })
}

/// A k8sobjects record: the object (its kvlist), and the watch event that sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectLogRecord {
    /// The object's kvlist.
    pub object: Value,
    /// `ADDED` / `MODIFIED` / `DELETED` in watch mode; `None` in pull mode.
    pub watch_event_type: Option<String>,
}

/// `extractObjectRecordFromLogBody`: the object of a k8sobjects record's stored body (the
/// OTLP JSON of its kvlist), and the watch event that sent it.
pub fn extract_object_record_from_log_body(body: &str) -> Option<ObjectLogRecord> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let top = parsed
        .get("kvlistValue")
        .filter(|kv| crate::js::is_truthy(Some(kv)))
        .or_else(|| {
            parsed
                .get("kvlist_value")
                .filter(|kv| crate::js::is_truthy(Some(kv)))
        })?;
    if let Some(object) = kv_node(Some(top), "object") {
        let event = kv_string(Some(top), "type");
        return Some(ObjectLogRecord {
            object: object.clone(),
            watch_event_type: (!event.is_empty()).then_some(event),
        });
    }
    let has_kind = match kv_value(Some(top), "kind") {
        Some(KvValue::Text(kind)) => !kind.is_empty(),
        Some(KvValue::Node(_)) => true,
        None => false,
    };
    if has_kind || kv_node(Some(top), "metadata").is_some() {
        return Some(ObjectLogRecord {
            object: top.clone(),
            watch_event_type: None,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        json!({ "stringValue": text })
    }
    fn kv(pairs: Vec<(&str, Value)>) -> Value {
        json!({ "values": pairs.into_iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>() })
    }
    fn kvl(pairs: Vec<(&str, Value)>) -> Value {
        json!({ "kvlistValue": kv(pairs) })
    }
    fn arr(items: Vec<Value>) -> Value {
        json!({ "arrayValue": { "values": items } })
    }

    fn pod() -> Value {
        kv(vec![
            ("apiVersion", s("v1")),
            ("kind", s("Pod")),
            (
                "metadata",
                kvl(vec![
                    ("name", s("web-1")),
                    ("namespace", s("shop")),
                    ("uid", s("u-1")),
                    ("resourceVersion", s("42")),
                    ("creationTimestamp", s("2026-01-01T00:00:00Z")),
                    ("labels", kvl(vec![("app", s("web"))])),
                    (
                        "ownerReferences",
                        arr(vec![kvl(vec![
                            ("kind", s("ReplicaSet")),
                            ("name", s("web-7d9f8")),
                            ("uid", s("rs-1")),
                        ])]),
                    ),
                ]),
            ),
            (
                "spec",
                kvl(vec![
                    ("nodeName", s("node-a")),
                    (
                        "containers",
                        arr(vec![kvl(vec![
                            ("name", s("app")),
                            ("image", s("shop/web:1")),
                            ("command", arr(vec![s("run")])),
                            (
                                "ports",
                                arr(vec![kvl(vec![(
                                    "containerPort",
                                    json!({"intValue": "8080"}),
                                )])]),
                            ),
                            (
                                "env",
                                arr(vec![
                                    kvl(vec![("name", s("MODE")), ("value", s("prod"))]),
                                    kvl(vec![
                                        ("name", s("TOKEN")),
                                        (
                                            "valueFrom",
                                            kvl(vec![(
                                                "secretKeyRef",
                                                kvl(vec![
                                                    ("name", s("creds")),
                                                    ("key", s("token")),
                                                ]),
                                            )]),
                                        ),
                                    ]),
                                ]),
                            ),
                            (
                                "resources",
                                kvl(vec![("limits", kvl(vec![("memory", s("256Mi"))]))]),
                            ),
                        ])]),
                    ),
                    (
                        "volumes",
                        arr(vec![kvl(vec![
                            ("name", s("data")),
                            (
                                "persistentVolumeClaim",
                                kvl(vec![("claimName", s("data-web-1"))]),
                            ),
                        ])]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![
                    ("phase", s("Running")),
                    ("podIP", s("10.0.0.5")),
                    (
                        "conditions",
                        arr(vec![kvl(vec![("type", s("Ready")), ("status", s("True"))])]),
                    ),
                    (
                        "containerStatuses",
                        arr(vec![kvl(vec![
                            ("name", s("app")),
                            ("ready", json!({"boolValue": true})),
                            ("restartCount", json!({"intValue": "2"})),
                            ("image", s("shop/web:1")),
                            (
                                "state",
                                kvl(vec![(
                                    "running",
                                    kvl(vec![("startedAt", s("2026-01-01T00:01:00Z"))]),
                                )]),
                            ),
                            (
                                "lastState",
                                kvl(vec![(
                                    "terminated",
                                    kvl(vec![
                                        ("reason", s("OOMKilled")),
                                        ("exitCode", json!({"intValue": "137"})),
                                        ("finishedAt", s("2026-01-01T00:00:59Z")),
                                    ]),
                                )]),
                            ),
                        ])]),
                    ),
                ]),
            ),
        ])
    }

    #[test]
    fn parses_a_pod_as_node_stored_it() {
        let parsed = parse_pod_object(&pod());
        let Some(parsed) = parsed else {
            return assert!(parsed.is_some());
        };
        assert_eq!(parsed.metadata.name, "web-1");
        assert_eq!(parsed.metadata.namespace, "shop");
        assert_eq!(parsed.metadata.resource_version, "42");
        assert_eq!(
            parsed.metadata.owner_references,
            vec![json!({"kind": "ReplicaSet", "name": "web-7d9f8", "uid": "rs-1"})]
        );
        let spec = parsed.spec.unwrap_or_default();
        assert_eq!(spec["nodeName"], json!("node-a"));
        assert_eq!(
            spec["containers"][0],
            json!({
                "name": "app", "image": "shop/web:1", "command": ["run"], "args": [],
                "env": [{"name": "MODE", "value": "prod"}, {"name": "TOKEN", "value": "<Secret: creds/token>"}],
                "ports": [{"name": "", "containerPort": 8080, "protocol": "TCP"}],
                "resources": {"requests": {}, "limits": {"memory": "256Mi"}},
                "volumeMounts": []
            })
        );
        assert_eq!(
            spec["volumes"],
            json!([{"name": "data", "type": "persistentVolumeClaim", "source": "data-web-1"}])
        );
        assert_eq!(spec["security"]["version"], json!(1));
        let status = parsed.status.unwrap_or_default();
        assert_eq!(
            status["containerStatuses"][0],
            json!({
                "name": "app", "ready": true, "restartCount": 2, "state": "running", "reason": "",
                "image": "shop/web:1", "startedAt": "2026-01-01T00:01:00Z",
                "lastTerminationReason": "OOMKilled", "lastTerminationExitCode": 137,
                "lastTerminatedAt": "2026-01-01T00:00:59Z"
            })
        );
        assert_eq!(status["phase"], json!("Running"));
        assert!(status.get("reason").is_none());
    }

    #[test]
    fn reads_watch_and_pull_records() {
        let object = pod();
        let watch = json!({"kvlistValue": kv(vec![
            ("type", s("DELETED")),
            ("object", json!({"kvlistValue": object.clone()})),
        ])});
        let record = extract_object_record_from_log_body(&watch.to_string());
        assert_eq!(
            record.as_ref().and_then(|r| r.watch_event_type.clone()),
            Some("DELETED".to_string())
        );
        let pull = json!({ "kvlistValue": object });
        let record = extract_object_record_from_log_body(&pull.to_string());
        assert_eq!(
            record.as_ref().map(|r| r.watch_event_type.clone()),
            Some(None)
        );
        assert_eq!(extract_object_record_from_log_body("plain text"), None);
        assert_eq!(
            extract_object_record_from_log_body(r#"{"stringValue":"x"}"#),
            None
        );
    }

    #[test]
    fn shortens_long_messages() {
        let long = "x".repeat(2000);
        let short = shorten_kubernetes_message(&long);
        assert_eq!(utf16_len(&short), KUBERNETES_STATUS_MESSAGE_MAX_LENGTH);
        assert!(short.ends_with('…'));
        assert_eq!(shorten_kubernetes_message("  ok "), "ok");
    }

    #[test]
    fn parses_all_remaining_kubernetes_object_kinds_and_pod_edge_cases() {
        let meta_kv = |name: &str| {
            (
                "metadata",
                kvl(vec![
                    ("name", s(name)),
                    ("namespace", s("prod")),
                    ("annotations", kvl(vec![("team", s("core"))])),
                    ("finalizers", arr(vec![s("example.com/cleanup")])),
                ]),
            )
        };
        let pod_template = (
            "template",
            kvl(vec![
                (
                    "metadata",
                    kvl(vec![("annotations", kvl(vec![("sec", s("1"))]))]),
                ),
                (
                    "spec",
                    kvl(vec![(
                        "containers",
                        arr(vec![kvl(vec![("name", s("web")), ("image", s("web:1"))])]),
                    )]),
                ),
            ]),
        );

        // Pod edge cases: initContainers, volumeMounts, env configMapKeyRef/fieldRef/other/empty,
        // emptyDir fallback volume, tolerations, status reason/message/startTime.
        let rich_pod = kv(vec![
            meta_kv("rich-pod"),
            (
                "spec",
                kvl(vec![
                    (
                        "initContainers",
                        arr(vec![kvl(vec![
                            ("name", s("init")),
                            ("image", s("busybox")),
                            (
                                "env",
                                arr(vec![
                                    kvl(vec![
                                        ("name", s("CM")),
                                        (
                                            "valueFrom",
                                            kvl(vec![(
                                                "configMapKeyRef",
                                                kvl(vec![("name", s("cfg")), ("key", s("k"))]),
                                            )]),
                                        ),
                                    ]),
                                    kvl(vec![
                                        ("name", s("NODE")),
                                        (
                                            "valueFrom",
                                            kvl(vec![(
                                                "fieldRef",
                                                kvl(vec![("fieldPath", s("spec.nodeName"))]),
                                            )]),
                                        ),
                                    ]),
                                    kvl(vec![("name", s("OTHER")), ("valueFrom", kvl(vec![]))]),
                                    kvl(vec![("name", s("EMPTY"))]),
                                ]),
                            ),
                            (
                                "volumeMounts",
                                arr(vec![kvl(vec![
                                    ("name", s("tmp")),
                                    ("mountPath", s("/tmp")),
                                    ("readOnly", json!({"boolValue": true})),
                                ])]),
                            ),
                        ])]),
                    ),
                    (
                        "volumes",
                        arr(vec![kvl(vec![
                            ("name", s("tmp")),
                            ("emptyDir", kvl(vec![])),
                        ])]),
                    ),
                    (
                        "tolerations",
                        arr(vec![kvl(vec![
                            ("key", s("dedicated")),
                            ("operator", s("Equal")),
                            ("value", s("gpu")),
                            ("effect", s("NoSchedule")),
                        ])]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![
                    ("phase", s("Pending")),
                    ("reason", s("Evicted")),
                    ("message", s("disk pressure")),
                    ("startTime", s("2026-01-01T00:00:00Z")),
                ]),
            ),
        ]);
        let parsed_pod = parse_pod_object(&rich_pod);
        assert!(parsed_pod.is_some());
        if let Some(p) = parsed_pod {
            let spec = p.spec.unwrap_or_default();
            assert_eq!(
                spec["initContainers"][0]["env"][0]["value"],
                json!("<ConfigMap: cfg/k>")
            );
            assert_eq!(
                spec["initContainers"][0]["env"][1]["value"],
                json!("<FieldRef: spec.nodeName>")
            );
            assert_eq!(
                spec["initContainers"][0]["env"][2]["value"],
                json!("<from valueFrom>")
            );
            assert_eq!(spec["initContainers"][0]["env"][3]["value"], json!(""));
            assert_eq!(
                spec["initContainers"][0]["volumeMounts"][0]["readOnly"],
                json!(true)
            );
            assert_eq!(spec["volumes"][0]["source"], json!("emptyDir"));
            assert_eq!(spec["tolerations"][0]["effect"], json!("NoSchedule"));
            let status = p.status.unwrap_or_default();
            assert_eq!(status["reason"], json!("Evicted"));
            assert_eq!(status["message"], json!("disk pressure"));
            assert_eq!(status["startTime"], json!("2026-01-01T00:00:00Z"));
        }

        // Node with addresses, taints, providerID
        let node = kv(vec![
            meta_kv("node-1"),
            (
                "spec",
                kvl(vec![
                    ("unschedulable", json!({"boolValue": true})),
                    ("providerID", s("aws:///us-east-1a/i-123")),
                    (
                        "taints",
                        arr(vec![kvl(vec![
                            ("key", s("role")),
                            ("value", s("edge")),
                            ("effect", s("NoSchedule")),
                        ])]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![(
                    "addresses",
                    arr(vec![kvl(vec![
                        ("type", s("InternalIP")),
                        ("address", s("10.0.0.1")),
                    ])]),
                )]),
            ),
        ]);
        let parsed_node = parse_node_object(&node);
        assert!(parsed_node
            .as_ref()
            .and_then(|n| n.spec.as_ref())
            .is_some_and(|sp| {
                sp["providerID"] == json!("aws:///us-east-1a/i-123")
                    && sp["taints"][0]["key"] == json!("role")
            }));

        // StatefulSet, DaemonSet, ReplicaSet, Job, CronJob (list active + int active), Namespace
        let sts = kv(vec![
            meta_kv("db"),
            (
                "spec",
                kvl(vec![
                    ("replicas", json!({"intValue": "3"})),
                    ("serviceName", s("db-headless")),
                    ("podManagementPolicy", s("Parallel")),
                    ("updateStrategy", kvl(vec![("type", s("RollingUpdate"))])),
                    pod_template.clone(),
                ]),
            ),
            (
                "status",
                kvl(vec![("readyReplicas", json!({"intValue": "3"}))]),
            ),
        ]);
        assert!(parse_stateful_set_object(&sts).is_some());

        let ds = kv(vec![
            meta_kv("agent"),
            (
                "spec",
                kvl(vec![
                    ("updateStrategy", kvl(vec![("type", s("RollingUpdate"))])),
                    pod_template.clone(),
                ]),
            ),
            (
                "status",
                kvl(vec![("numberReady", json!({"intValue": "2"}))]),
            ),
        ]);
        assert!(parse_daemon_set_object(&ds).is_some());

        let rs = kv(vec![
            meta_kv("web-rs"),
            (
                "spec",
                kvl(vec![
                    ("replicas", json!({"intValue": "2"})),
                    (
                        "selector",
                        kvl(vec![("matchLabels", kvl(vec![("app", s("web"))]))]),
                    ),
                    pod_template.clone(),
                ]),
            ),
            (
                "status",
                kvl(vec![("availableReplicas", json!({"intValue": "2"}))]),
            ),
        ]);
        assert!(parse_replica_set_object(&rs).is_some());

        let job = kv(vec![
            meta_kv("migrate"),
            (
                "spec",
                kvl(vec![
                    ("completions", json!({"intValue": "1"})),
                    pod_template.clone(),
                ]),
            ),
            ("status", kvl(vec![("succeeded", json!({"intValue": "1"}))])),
        ]);
        assert!(parse_job_object(&job).is_some());

        let cj = kv(vec![
            meta_kv("nightly"),
            (
                "spec",
                kvl(vec![
                    ("schedule", s("0 2 * * *")),
                    ("suspend", json!({"boolValue": false})),
                    ("jobTemplate", kvl(vec![("spec", kvl(vec![pod_template]))])),
                ]),
            ),
            (
                "status",
                kvl(vec![(
                    "active",
                    arr(vec![kvl(vec![("name", s("nightly-1"))])]),
                )]),
            ),
        ]);
        assert_eq!(
            parse_cron_job_object(&cj)
                .and_then(|p| p.status)
                .map(|st| st["activeCount"].clone()),
            Some(json!(1))
        );
        let cj_int = kv(vec![
            meta_kv("nightly-2"),
            ("status", kvl(vec![("active", json!({"intValue": "2"}))])),
        ]);
        assert_eq!(
            parse_cron_job_object(&cj_int)
                .and_then(|p| p.status)
                .map(|st| st["activeCount"].clone()),
            Some(json!(2))
        );

        let ns = kv(vec![
            meta_kv("prod"),
            (
                "spec",
                kvl(vec![("finalizers", arr(vec![s("kubernetes")]))]),
            ),
            ("status", kvl(vec![("phase", s("Active"))])),
        ]);
        assert!(parse_namespace_object(&ns).is_some());

        // PVC (named + empty name) & PV (named + empty name)
        let pvc = kv(vec![
            meta_kv("data-pvc"),
            (
                "spec",
                kvl(vec![
                    ("accessModes", arr(vec![s("ReadWriteOnce")])),
                    ("storageClassName", s("gp3")),
                    ("volumeMode", s("Filesystem")),
                    (
                        "resources",
                        kvl(vec![("requests", kvl(vec![("storage", s("10Gi"))]))]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![
                    ("phase", s("Bound")),
                    ("capacity", kvl(vec![("storage", s("10Gi"))])),
                ]),
            ),
        ]);
        assert!(parse_pvc_object(&pvc).is_some());
        assert!(parse_pvc_object(&kv(vec![("metadata", kvl(vec![]))])).is_none());

        let pv = kv(vec![
            meta_kv("pv-1"),
            (
                "spec",
                kvl(vec![
                    ("capacity", kvl(vec![("storage", s("10Gi"))])),
                    ("accessModes", arr(vec![s("ReadWriteOnce")])),
                    (
                        "claimRef",
                        kvl(vec![("name", s("data-pvc")), ("namespace", s("prod"))]),
                    ),
                ]),
            ),
            ("status", kvl(vec![("phase", s("Bound"))])),
        ]);
        assert!(parse_pv_object(&pv).is_some());
        assert!(parse_pv_object(&kv(vec![("metadata", kvl(vec![]))])).is_none());

        // HPA, Service (hostname & ip ingress), VPA
        let hpa = kv(vec![
            meta_kv("web-hpa"),
            (
                "spec",
                kvl(vec![
                    ("minReplicas", json!({"intValue": "2"})),
                    ("maxReplicas", json!({"intValue": "10"})),
                    (
                        "scaleTargetRef",
                        kvl(vec![("kind", s("Deployment")), ("name", s("web"))]),
                    ),
                    (
                        "metrics",
                        arr(vec![kvl(vec![
                            ("type", s("Resource")),
                            (
                                "resource",
                                kvl(vec![
                                    ("name", s("cpu")),
                                    (
                                        "target",
                                        kvl(vec![
                                            ("type", s("Utilization")),
                                            ("averageUtilization", json!({"intValue": "80"})),
                                        ]),
                                    ),
                                ]),
                            ),
                        ])]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![("currentReplicas", json!({"intValue": "3"}))]),
            ),
        ]);
        assert!(parse_hpa_object(&hpa).is_some());

        let svc = kv(vec![
            meta_kv("web-svc"),
            (
                "spec",
                kvl(vec![
                    ("type", s("LoadBalancer")),
                    ("selector", kvl(vec![("app", s("web"))])),
                    (
                        "ports",
                        arr(vec![kvl(vec![
                            ("name", s("http")),
                            ("protocol", s("TCP")),
                            ("port", json!({"intValue": "80"})),
                            ("targetPort", s("8080")),
                            ("nodePort", json!({"intValue": "30080"})),
                        ])]),
                    ),
                ]),
            ),
            (
                "status",
                kvl(vec![(
                    "loadBalancer",
                    kvl(vec![(
                        "ingress",
                        arr(vec![
                            kvl(vec![("hostname", s("lb.example.com"))]),
                            kvl(vec![("ip", s("203.0.113.10"))]),
                        ]),
                    )]),
                )]),
            ),
        ]);
        let parsed_svc = parse_service_object(&svc);
        assert_eq!(
            parsed_svc
                .and_then(|p| p.status)
                .map(|st| st["loadBalancerIngress"].clone()),
            Some(json!(["lb.example.com", "203.0.113.10"]))
        );

        let vpa = kv(vec![
            meta_kv("web-vpa"),
            (
                "spec",
                kvl(vec![
                    (
                        "targetRef",
                        kvl(vec![("kind", s("Deployment")), ("name", s("web"))]),
                    ),
                    ("updatePolicy", kvl(vec![("updateMode", s("Auto"))])),
                ]),
            ),
            (
                "status",
                kvl(vec![(
                    "recommendation",
                    kvl(vec![(
                        "containerRecommendations",
                        arr(vec![kvl(vec![
                            ("containerName", s("web")),
                            ("target", kvl(vec![("cpu", s("200m"))])),
                            ("lowerBound", kvl(vec![("cpu", s("100m"))])),
                            ("upperBound", kvl(vec![("cpu", s("500m"))])),
                        ])]),
                    )]),
                )]),
            ),
        ]);
        assert!(parse_vpa_object(&vpa).is_some());

        // Snake-case kvlist_value and empty kvlist in extract_object_record_from_log_body
        let snake_pull = json!({"kvlist_value": kv(vec![("kind", kvl(vec![]))])});
        assert!(extract_object_record_from_log_body(&snake_pull.to_string()).is_some());
        let empty_kv = json!({"kvlist_value": kv(vec![])});
        assert!(extract_object_record_from_log_body(&empty_kv.to_string()).is_none());
    }

    #[test]
    fn container_env_and_args_redact_secrets_while_keeping_benign_values() {
        let container = kv(vec![
            ("name", s("app")),
            ("image", s("app:1")),
            (
                "args",
                arr(vec![
                    s("--port=8080"),
                    s("--password=supersecret"),
                    s("--token"),
                    s("ghp_1234567890abcdef"),
                    s("postgres://admin:p4ssw0rd@db.internal:5432/app"),
                ]),
            ),
            (
                "env",
                arr(vec![
                    kvl(vec![("name", s("NODE_ENV")), ("value", s("production"))]),
                    kvl(vec![("name", s("DB_PASSWORD")), ("value", s("hunter2"))]),
                    kvl(vec![
                        ("name", s("AWS_SECRET_ACCESS_KEY")),
                        ("value", s("wJalrXUtnFEMI")),
                    ]),
                    kvl(vec![
                        ("name", s("CUSTOM_HEADER")),
                        ("value", s("Bearer eyJhbGciOi...")),
                    ]),
                ]),
            ),
        ]);
        let parsed = parse_container_spec(&container);
        assert_eq!(
            parsed["env"],
            json!([
                { "name": "NODE_ENV", "value": "production" },
                { "name": "DB_PASSWORD", "value": "[REDACTED]" },
                { "name": "AWS_SECRET_ACCESS_KEY", "value": "[REDACTED]" },
                { "name": "CUSTOM_HEADER", "value": "[REDACTED]" },
            ])
        );
        assert_eq!(
            parsed["args"],
            json!([
                "--port=8080",
                "--password=[REDACTED]",
                "--token",
                "[REDACTED]",
                "[REDACTED]",
            ])
        );
    }
}
