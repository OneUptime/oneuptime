//! Kubernetes API server audit events (`KubernetesAuditLogParser.ts`), one JSON document per
//! line, as the API server writes them to `--audit-log-path`.
//!
//! An audit log records every request, most of them a controller reading or renewing a lease.
//! Only what a security team looks at becomes an event: a refusal (401, 403); a shell or a
//! tunnel into a pod; secrets read or changed by anyone but the control plane; changes to who
//! may do what, to admission webhooks, CRDs, network policies and service accounts; a pod a
//! person created, or a privileged pod anyone created; a namespace or a node deleted. The
//! event keeps the whole record as attributes, as the rule library reads it.

use serde_json::{Map, Value};

use super::client_address_trust::{
    mark_client_address_trust, no_client_address, resolve_client_address, ClientAddressEvidence,
    ClientAddressReading, TrustedProxies,
};
use super::format::SecurityLogFormat;
use super::helpers::{
    flatten_payload, parse_event_time, read_number, read_string, read_string_array, read_value,
    read_value_of,
};
use super::js::{js_len, js_lower, js_prefix, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    build_log_security_event, read_attribute, LogSecurityEventInput, SecurityLogLine,
    MAX_JSON_LINE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// OCSF API Activity.
pub const KUBERNETES_API_ACTIVITY_CLASS_UID: i32 = 6003;

const AUDIT_API_VERSION_PREFIX: &str = "audit.k8s.io/";

const SKIPPED_STAGES: [&str; 2] = ["RequestReceived", "ResponseStarted"];

const WRITE_VERBS: [&str; 5] = ["create", "update", "patch", "delete", "deletecollection"];

const INTERACTIVE_SUBRESOURCES: [&str; 3] = ["exec", "attach", "portforward"];

const SENSITIVE_RESOURCES: [&str; 9] = [
    "roles",
    "rolebindings",
    "clusterroles",
    "clusterrolebindings",
    "serviceaccounts",
    "mutatingwebhookconfigurations",
    "validatingwebhookconfigurations",
    "customresourcedefinitions",
    "networkpolicies",
];

const DELETION_RESOURCES: [&str; 2] = ["namespaces", "nodes"];

const MAX_AUDIT_ATTRIBUTES: usize = 400;
const MAX_AUDIT_ATTRIBUTE_VALUE_LENGTH: usize = 1000;

/// `isKubernetesAuditRecord`.
pub fn is_kubernetes_audit_record(record: &JsObject) -> bool {
    read_string(record, "apiVersion").starts_with(AUDIT_API_VERSION_PREFIX)
        && read_string(record, "kind") == "Event"
}

/// `isControlPlaneUser`: the control plane's own accounts, whose routine writes are not news.
pub fn is_control_plane_user(username: &str) -> bool {
    username.starts_with("system:node:")
        || username.starts_with("system:kube-")
        || username == "system:apiserver"
        || username.starts_with("system:serviceaccount:kube-system:")
}

fn is_true(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Bool(true)))
        || matches!(value, Some(JsValue::String(text)) if text == "true")
}

/// `isPrivilegedPodRequest`: privileged, or sharing the node's namespaces.
pub fn is_privileged_pod_request(record: &JsObject) -> bool {
    let Some(JsValue::Object(spec)) = read_value(record, "requestObject.spec") else {
        return false;
    };

    if is_true(spec.get("hostPID"))
        || is_true(spec.get("hostNetwork"))
        || is_true(spec.get("hostIPC"))
    {
        return true;
    }

    for key in ["containers", "initContainers", "ephemeralContainers"] {
        let Some(JsValue::Array(containers)) = spec.get(key) else {
            continue;
        };

        for container in containers {
            if matches!(container, JsValue::Object(_))
                && is_true(read_value_of(container, "securityContext.privileged"))
            {
                return true;
            }
        }
    }

    false
}

/// `isSecurityRelevantAuditRecord`.
pub fn is_security_relevant_audit_record(record: &JsObject) -> bool {
    let stage = read_string(record, "stage");

    if !stage.is_empty() && SKIPPED_STAGES.contains(&stage.as_str()) {
        return false;
    }

    let code = read_number(record, "responseStatus.code");

    if code == Some(401.0) || code == Some(403.0) {
        return true;
    }

    let subresource = read_string(record, "objectRef.subresource");

    if INTERACTIVE_SUBRESOURCES.contains(&subresource.as_str()) {
        return true;
    }

    let username = read_string(record, "user.username");
    let is_control_plane = is_control_plane_user(&username);
    let resource = read_string(record, "objectRef.resource");
    let verb = js_lower(&read_string(record, "verb"));

    if resource == "secrets" {
        return !is_control_plane;
    }

    if !WRITE_VERBS.contains(&verb.as_str()) {
        return false;
    }

    if resource == "pods" && verb == "create" && subresource.is_empty() {
        return !is_control_plane || is_privileged_pod_request(record);
    }

    if SENSITIVE_RESOURCES.contains(&resource.as_str()) {
        return !is_control_plane;
    }

    if DELETION_RESOURCES.contains(&resource.as_str()) && verb.starts_with("delete") {
        return !is_control_plane;
    }

    false
}

// The record's attributes, capped so one enormous request object stays bounded.
fn bounded_attributes(record: &JsObject) -> Map<String, Value> {
    let flattened = flatten_payload(record, 10);
    let mut bounded = Map::new();

    for (key, value) in flattened.iter().take(MAX_AUDIT_ATTRIBUTES) {
        let text = js_to_string(value);
        let kept = if js_len(&text) > MAX_AUDIT_ATTRIBUTE_VALUE_LENGTH {
            js_prefix(&text, MAX_AUDIT_ATTRIBUTE_VALUE_LENGTH).to_owned()
        } else {
            text
        };

        bounded.insert(key, Value::String(kept));
    }

    bounded
}

fn describe_target(record: &JsObject) -> String {
    let resource = read_string(record, "objectRef.resource");
    let subresource = read_string(record, "objectRef.subresource");
    let namespace = read_string(record, "objectRef.namespace");
    let name = read_string(record, "objectRef.name");
    let kind = if subresource.is_empty() {
        resource
    } else {
        format!("{resource}/{subresource}")
    };
    let object = [namespace, name]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");

    if object.is_empty() {
        kind
    } else {
        format!("{kind} {object}")
    }
}

/// `readKubernetesClientAddress`: Kubernetes lists in `sourceIPs` the hops of the
/// X-Forwarded-For the request carried, then the connection's own address; so the last is
/// the client, unless it is a proxy the project trusts.
pub fn read_kubernetes_client_address(
    record: &JsObject,
    trusted_proxies: Option<&TrustedProxies>,
) -> ClientAddressReading {
    let source_ips = read_string_array(record, "sourceIPs");

    let Some((peer, forwarded)) = source_ips.split_last() else {
        return no_client_address();
    };

    resolve_client_address(
        &ClientAddressEvidence {
            peer: peer.clone(),
            forwarded_for: forwarded.join(", "),
            ..ClientAddressEvidence::default()
        },
        trusted_proxies,
    )
}

/// `readKubernetesAuditRecord`: the audit record a line holds, if it holds one.
pub fn read_kubernetes_audit_record(line: &SecurityLogLine) -> Option<JsObject> {
    let body = js_trim(&line.body);

    if !body.starts_with('{')
        || js_len(body) > MAX_JSON_LINE_LENGTH
        || !body.contains(AUDIT_API_VERSION_PREFIX)
    {
        return None;
    }

    match parse_json(body) {
        Some(JsValue::Object(record)) if is_kubernetes_audit_record(&record) => Some(record),
        _ => None,
    }
}

/// `KubernetesAuditLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let Some(record) = read_kubernetes_audit_record(line) else {
        return Vec::new();
    };

    if !is_security_relevant_audit_record(&record) {
        return Vec::new();
    }

    let username = read_string(&record, "user.username");
    let verb = js_lower(&read_string(&record, "verb"));
    let audit_id = read_string(&record, "auditID");
    let code = read_number(&record, "responseStatus.code");
    let is_denied = code.is_some_and(|code| code >= 400.0);
    let subresource = read_string(&record, "objectRef.subresource");
    let target = describe_target(&record);
    let client = read_kubernetes_client_address(&record, line.trusted_proxies.as_ref());
    let source_ip = if !client.address.is_empty() {
        client.address.clone()
    } else {
        client
            .scrubbed
            .as_ref()
            .map(|scrubbed| scrubbed.value.clone())
            .unwrap_or_default()
    };
    let cluster = read_attribute(
        &line.attributes,
        &["k8s.cluster.name", "resource.k8s.cluster.name"],
    );

    let severity = if code == Some(401.0)
        || code == Some(403.0)
        || INTERACTIVE_SUBRESOURCES.contains(&subresource.as_str())
        || is_privileged_pod_request(&record)
    {
        OcsfSeverity::Medium
    } else {
        OcsfSeverity::Low
    };

    let mut attributes = bounded_attributes(&record);
    mark_client_address_trust(&mut attributes, &client);

    let who = if username.is_empty() {
        "Someone"
    } else {
        username.as_str()
    };
    let in_cluster = if cluster.is_empty() {
        String::new()
    } else {
        format!(" in {cluster}")
    };
    let message = if is_denied {
        format!(
            "{who} was refused {verb} {target}{in_cluster} ({})",
            code.map(super::js::js_number_to_string).unwrap_or_default()
        )
    } else {
        format!("{who} {verb} {target}{in_cluster}")
    };

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::KubernetesAudit,
        KUBERNETES_API_ACTIVITY_CLASS_UID,
        severity,
    );
    input.activity_name = verb;
    input.status_name = if is_denied { "Failure" } else { "Success" }.to_owned();
    input.message = message;
    input.time = parse_event_time(read_value(&record, "stageTimestamp"))
        .or_else(|| parse_event_time(read_value(&record, "requestReceivedTimestamp")));
    input.principal_user = username;
    input.principal_ip = source_ip;
    input.target_host = cluster;
    input.target_resource = target;
    input.attributes = attributes;

    if !audit_id.is_empty() {
        input.event_uid = format!("k8s-audit:{audit_id}");
    }

    vec![build_log_security_event(input)]
}
