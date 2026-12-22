//! `KubernetesAuditLogParser.test.ts` and `KubernetesAuditClientAddress.test.ts`: the audit
//! records a security team looks at become API Activity events, and the address one names is
//! the one only the API server could have written.

use chrono::SecondsFormat;
use ou_security::log_parsers::client_address_trust::{
    can_name_resolved_client_address, read_claimed_client_address, to_trusted_proxies,
    TrustedProxies, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE, CLIENT_ADDRESS_TRUST_ATTRIBUTE,
};
use ou_security::log_parsers::json::{parse as parse_json, JsObject, JsValue};
use ou_security::log_parsers::kubernetes_audit::{
    is_control_plane_user, is_privileged_pod_request, is_security_relevant_audit_record, parse,
    read_kubernetes_client_address,
};
use ou_security::log_parsers::scrubbed::{
    read_hidden_address, ScrubbedAddressKind, ScrubbedAddressRole,
};
use ou_security::log_parsers::SecurityLogLine;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::common::{log_line, log_line_attrs};

/// `auditEvent(overrides)`: one audit.k8s.io/v1 event, as the API server writes it.
pub fn audit_event(overrides: Value) -> Value {
    let mut base = json!({
        "kind": "Event",
        "apiVersion": "audit.k8s.io/v1",
        "level": "Metadata",
        "auditID": "1d2c7f0e-6c3a-4c1e-9a55-000000000001",
        "stage": "ResponseComplete",
        "requestURI": "/api/v1/namespaces/default/pods",
        "verb": "get",
        "user": { "username": "alice@example.com", "groups": ["system:authenticated"] },
        "sourceIPs": ["198.51.100.20"],
        "userAgent": "kubectl/v1.31.0",
        "objectRef": { "resource": "pods", "namespace": "default", "name": "web-7d9", "apiVersion": "v1" },
        "responseStatus": { "metadata": {}, "code": 200 },
        "requestReceivedTimestamp": "2026-10-19T09:59:59.000000Z",
        "stageTimestamp": "2026-10-19T10:00:00.000000Z",
    });

    if let (Value::Object(base), Value::Object(overrides)) = (&mut base, overrides) {
        for (key, value) in overrides {
            base.insert(key, value);
        }
    }

    base
}

fn parse_record(record: &Value, attributes: Value) -> Vec<NormalizedEvent> {
    parse(&log_line_attrs(&record.to_string(), attributes))
}

fn object(record: &Value) -> JsObject {
    match parse_json(&record.to_string()) {
        Some(JsValue::Object(object)) => object,
        _ => JsObject::default(),
    }
}

fn exec() -> Value {
    audit_event(json!({
        "verb": "create",
        "requestURI": "/api/v1/namespaces/default/pods/web-7d9/exec?command=sh",
        "objectRef": { "resource": "pods", "namespace": "default", "name": "web-7d9", "subresource": "exec", "apiVersion": "v1" },
        "responseStatus": { "metadata": {}, "code": 101 },
    }))
}

fn text<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

#[test]
fn a_shell_opened_in_a_pod_is_a_medium_api_activity_event_with_the_record_as_attributes() {
    let events = parse_record(&exec(), json!({ "k8s.cluster.name": "prod-eu" }));

    assert_eq!(events.len(), 1);

    let event = &events[0];

    assert_eq!(event.class_uid, 6003);
    assert_eq!(event.class_name, "API Activity");
    assert_eq!(event.category_name, "Application Activity");
    assert_eq!(event.activity_name, "create");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.severity_name, "Medium");
    assert_eq!(event.principal_user, "alice@example.com");
    assert_eq!(event.principal_ip, "198.51.100.20");
    assert_eq!(event.target_host, "prod-eu");
    assert_eq!(event.target_resource, "pods/exec default/web-7d9");
    assert_eq!(
        event.message,
        "alice@example.com create pods/exec default/web-7d9 in prod-eu"
    );
    assert_eq!(event.vendor_name, "Kubernetes");
    assert_eq!(event.product_name, "Kubernetes audit log");
    assert_eq!(
        event.event_uid,
        "k8s-audit:1d2c7f0e-6c3a-4c1e-9a55-000000000001"
    );
    assert_eq!(
        event.time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "2026-10-19T10:00:00.000Z"
    );
    assert_eq!(text(event, "objectRef.resource"), Some("pods"));
    assert_eq!(text(event, "objectRef.subresource"), Some("exec"));
    assert_eq!(text(event, "verb"), Some("create"));
    assert_eq!(text(event, "user.username"), Some("alice@example.com"));
}

#[test]
fn a_privileged_pod_a_controller_created_is_kept_flattened_the_way_the_rule_reads_it() {
    let record = audit_event(json!({
        "verb": "create",
        "user": { "username": "system:serviceaccount:kube-system:daemon-set-controller" },
        "objectRef": { "resource": "pods", "namespace": "monitoring", "apiVersion": "v1" },
        "requestObject": { "kind": "Pod", "spec": { "containers": [{ "name": "agent", "securityContext": { "privileged": true } }] } },
        "responseStatus": { "metadata": {}, "code": 201 },
    }));
    let events = parse_record(&record, json!({}));

    assert_eq!(events[0].severity_name, "Medium");
    assert_eq!(
        text(
            &events[0],
            "requestObject.spec.containers.0.securityContext.privileged"
        ),
        Some("true")
    );
}

#[test]
fn cluster_admin_granted_to_someone_is_kept() {
    let record = audit_event(json!({
        "verb": "create",
        "objectRef": { "resource": "clusterrolebindings", "name": "ops-admin", "apiGroup": "rbac.authorization.k8s.io" },
        "requestObject": { "kind": "ClusterRoleBinding", "roleRef": { "kind": "ClusterRole", "name": "cluster-admin" } },
        "responseStatus": { "metadata": {}, "code": 201 },
    }));
    let events = parse_record(&record, json!({}));

    assert_eq!(
        text(&events[0], "objectRef.resource"),
        Some("clusterrolebindings")
    );
    assert_eq!(
        text(&events[0], "requestObject.roleRef.name"),
        Some("cluster-admin")
    );
    assert_eq!(events[0].target_resource, "clusterrolebindings ops-admin");
}

#[test]
fn a_refused_request_is_a_medium_failure_whoever_made_it() {
    let record = audit_event(json!({
        "verb": "list",
        "user": { "username": "system:serviceaccount:default:app" },
        "objectRef": { "resource": "secrets", "namespace": "kube-system" },
        "responseStatus": { "metadata": {}, "code": 403 },
    }));
    let events = parse_record(&record, json!({}));

    assert_eq!(events[0].status_name, "Failure");
    assert_eq!(events[0].severity_name, "Medium");
    assert_eq!(
        events[0].message,
        "system:serviceaccount:default:app was refused list secrets kube-system (403)"
    );
}

#[test]
fn what_is_kept_and_what_is_not() {
    let cases = [
        ("exec", exec(), true),
        (
            "attach",
            audit_event(
                json!({ "verb": "create", "objectRef": { "resource": "pods", "subresource": "attach" } }),
            ),
            true,
        ),
        (
            "port-forward",
            audit_event(
                json!({ "verb": "create", "objectRef": { "resource": "pods", "subresource": "portforward" } }),
            ),
            true,
        ),
        (
            "401 from anyone",
            audit_event(
                json!({ "user": { "username": "system:anonymous" }, "responseStatus": { "code": 401 } }),
            ),
            true,
        ),
        (
            "secrets read by a workload",
            audit_event(
                json!({ "verb": "get", "user": { "username": "system:serviceaccount:monitoring:prom" }, "objectRef": { "resource": "secrets" } }),
            ),
            true,
        ),
        (
            "secrets read by the controller manager",
            audit_event(
                json!({ "verb": "get", "user": { "username": "system:kube-controller-manager" }, "objectRef": { "resource": "secrets" } }),
            ),
            false,
        ),
        (
            "a person creating a pod",
            audit_event(json!({ "verb": "create", "objectRef": { "resource": "pods" } })),
            true,
        ),
        (
            "a controller creating an ordinary pod",
            audit_event(
                json!({ "verb": "create", "user": { "username": "system:serviceaccount:kube-system:replicaset-controller" }, "objectRef": { "resource": "pods" } }),
            ),
            false,
        ),
        (
            "a role binding by a person",
            audit_event(json!({ "verb": "create", "objectRef": { "resource": "rolebindings" } })),
            true,
        ),
        (
            "a webhook changed",
            audit_event(
                json!({ "verb": "patch", "objectRef": { "resource": "mutatingwebhookconfigurations" } }),
            ),
            true,
        ),
        (
            "a namespace deleted",
            audit_event(
                json!({ "verb": "delete", "objectRef": { "resource": "namespaces", "name": "prod" } }),
            ),
            true,
        ),
        (
            "a kubelet renewing its lease",
            audit_event(
                json!({ "verb": "update", "user": { "username": "system:node:node-1" }, "objectRef": { "resource": "leases" } }),
            ),
            false,
        ),
        (
            "a person reading pods",
            audit_event(json!({ "verb": "get", "objectRef": { "resource": "pods" } })),
            false,
        ),
        (
            "a person scaling a deployment",
            audit_event(json!({ "verb": "patch", "objectRef": { "resource": "deployments" } })),
            false,
        ),
        (
            "a request still being received",
            audit_event(
                json!({ "stage": "RequestReceived", "verb": "create", "objectRef": { "resource": "pods", "subresource": "exec" } }),
            ),
            false,
        ),
    ];

    for (name, record, kept) in cases {
        assert_eq!(
            is_security_relevant_audit_record(&object(&record)),
            kept,
            "{name}"
        );
        assert_eq!(!parse_record(&record, json!({})).is_empty(), kept, "{name}");
    }
}

#[test]
fn the_control_planes_own_accounts() {
    assert!(is_control_plane_user("system:node:ip-10-0-0-1"));
    assert!(is_control_plane_user("system:kube-scheduler"));
    assert!(is_control_plane_user("system:apiserver"));
    assert!(is_control_plane_user(
        "system:serviceaccount:kube-system:job-controller"
    ));
    assert!(!is_control_plane_user(
        "system:serviceaccount:argocd:argocd"
    ));
    assert!(!is_control_plane_user("alice@example.com"));
}

#[test]
fn a_privileged_pod_request() {
    for (name, record, privileged) in [
        (
            "privileged",
            json!({ "requestObject": { "spec": { "containers": [{ "securityContext": { "privileged": true } }] } } }),
            true,
        ),
        (
            "privileged init container",
            json!({ "requestObject": { "spec": { "initContainers": [{ "securityContext": { "privileged": "true" } }] } } }),
            true,
        ),
        (
            "host PID",
            json!({ "requestObject": { "spec": { "hostPID": true, "containers": [] } } }),
            true,
        ),
        (
            "host network",
            json!({ "requestObject": { "spec": { "hostNetwork": true } } }),
            true,
        ),
        (
            "host IPC",
            json!({ "requestObject": { "spec": { "hostIPC": true } } }),
            true,
        ),
        (
            "ordinary",
            json!({ "requestObject": { "spec": { "containers": [{ "securityContext": { "privileged": false } }] } } }),
            false,
        ),
        ("no request object", json!({}), false),
    ] {
        assert_eq!(
            is_privileged_pod_request(&object(&record)),
            privileged,
            "{name}"
        );
    }
}

#[test]
fn lines_that_are_not_an_audit_record_are_no_event() {
    for body in [
        String::new(),
        "not json audit.k8s.io/v1".to_owned(),
        json!({ "apiVersion": "audit.k8s.io/v1", "kind": "Policy" }).to_string(),
        json!({ "apiVersion": "v1", "kind": "Event", "verb": "create" }).to_string(),
        r#"{"apiVersion":"audit.k8s.io/v1","kind":"Event""#.to_owned(),
    ] {
        assert!(parse(&log_line(&body)).is_empty(), "{body}");
    }
}

#[test]
fn a_record_bigger_than_a_json_line_may_be_is_skipped_not_parsed() {
    let huge = audit_event(json!({
        "verb": "create",
        "objectRef": { "resource": "pods", "subresource": "exec" },
        "requestObject": { "blob": "x".repeat(300 * 1024) },
    }));

    assert!(parse(&log_line(&huge.to_string())).is_empty());
}

#[test]
fn a_request_objects_many_fields_are_kept_to_a_bounded_number() {
    let mut fields = serde_json::Map::new();
    fields.insert("longest".to_owned(), json!("z".repeat(5000)));

    for index in 0..600 {
        fields.insert(format!("field{index}"), json!("y".repeat(300)));
    }

    let record = audit_event(json!({
        "verb": "create",
        "objectRef": { "resource": "pods", "subresource": "exec" },
        "requestObject": fields,
    }));
    let events = parse_record(&record, json!({}));

    // 400 from the record, plus the three every log event carries and how its address was known.
    assert!(events[0].attributes.len() <= 404);

    for value in events[0].attributes.values() {
        assert!(value.as_str().map_or(0, |text| text.chars().count()) <= 1000);
    }
}

// ---------------------------------------------------------------------------
// KubernetesAuditClientAddress.test.ts
// ---------------------------------------------------------------------------

const CLIENT: &str = "203.0.113.7";
const CLAIM: &str = "198.51.100.9";
const LOAD_BALANCER: &str = "10.0.0.5";

/// `tokenOf(address)`: a Hash rule's token for an address (16 lowercase hex characters).
fn token_of(address: &str) -> String {
    let digest = Sha256::digest(address.as_bytes());

    format!("[HASHED:{}]", &hex::encode(digest)[..16])
}

fn refused(source_ips: Value) -> Value {
    audit_event(json!({
        "sourceIPs": source_ips,
        "verb": "get",
        "objectRef": { "resource": "secrets", "namespace": "default", "name": "db-password", "apiVersion": "v1" },
        "responseStatus": { "metadata": {}, "code": 403 },
    }))
}

fn parse_ips(source_ips: Value, trusted_proxies: Option<TrustedProxies>) -> NormalizedEvent {
    let mut events = parse(&SecurityLogLine {
        trusted_proxies,
        ..log_line(&refused(source_ips).to_string())
    });

    assert_eq!(events.len(), 1);

    events.remove(0)
}

fn claimed(event: &NormalizedEvent) -> Option<(String, String, bool)> {
    read_claimed_client_address(&event.principal_ip, &event.attributes)
        .map(|claim| (claim.address, claim.from, claim.is_only_address))
}

fn hidden(event: &NormalizedEvent) -> Option<(ScrubbedAddressKind, String)> {
    read_hidden_address(
        &event.principal_ip,
        &event.attributes,
        ScrubbedAddressRole::Principal,
    )
    .map(|hidden| (hidden.kind, hidden.value))
}

#[test]
fn is_the_connections_when_the_request_forwarded_nothing() {
    let event = parse_ips(json!([CLIENT]), None);

    assert_eq!(event.principal_ip, CLIENT);
    assert!(event.observables.iter().any(|o| o == CLIENT));
    assert_eq!(text(&event, CLIENT_ADDRESS_TRUST_ATTRIBUTE), Some("peer"));
    assert_eq!(claimed(&event), None);
}

#[test]
fn is_never_the_x_forwarded_for_its_client_wrote_that_is_only_a_claim() {
    let event = parse_ips(json!([CLAIM, CLIENT]), None);

    assert_eq!(event.principal_ip, CLIENT);
    assert!(!event.observables.iter().any(|o| o == CLAIM));
    assert_eq!(
        claimed(&event),
        Some((CLAIM.to_owned(), "x-forwarded-for".to_owned(), false))
    );
}

#[test]
fn behind_a_private_load_balancer_is_the_address_the_balancer_forwarded() {
    let event = parse_ips(json!([CLIENT, LOAD_BALANCER]), None);

    assert_eq!(event.principal_ip, CLIENT);
    assert_eq!(
        text(&event, CLIENT_ADDRESS_TRUST_ATTRIBUTE),
        Some("trusted-proxy")
    );
}

#[test]
fn behind_it_a_claim_the_client_wrote_ahead_of_the_balancers_hop_stays_a_claim() {
    let event = parse_ips(json!([CLAIM, CLIENT, LOAD_BALANCER]), None);

    assert_eq!(event.principal_ip, CLIENT);
    assert_eq!(claimed(&event).map(|c| c.0), Some(CLAIM.to_owned()));
}

#[test]
fn walks_past_the_proxies_the_project_trusts_public_ones_listed_too() {
    let edge = "172.70.38.12";
    let event = parse_ips(
        json!([CLAIM, CLIENT, edge]),
        Some(to_trusted_proxies("172.64.0.0/13")),
    );

    assert_eq!(event.principal_ip, CLIENT);

    // Untrusted, the edge is the client: whoever connected.
    assert_eq!(
        parse_ips(json!([CLAIM, CLIENT, edge]), None).principal_ip,
        edge
    );
}

#[test]
fn an_audit_record_with_no_source_ips_names_no_address_and_says_nothing_of_one() {
    let mut record = refused(json!([]));

    if let Value::Object(map) = &mut record {
        map.remove("sourceIPs");
    }

    let events = parse(&log_line(&record.to_string()));

    assert_eq!(events[0].principal_ip, "");
    assert_eq!(hidden(&events[0]), None);
    assert_eq!(
        read_kubernetes_client_address(&object(&record), None).trust,
        None
    );
}

#[test]
fn the_connections_address_hashed_the_event_says_so_for_the_vault_to_name() {
    let event = parse_ips(json!([token_of(CLIENT)]), None);

    assert_eq!(event.principal_ip, "");
    assert_eq!(
        hidden(&event),
        Some((ScrubbedAddressKind::Hashed, token_of(CLIENT)))
    );
    // The vault may name the address behind it: the client could not have written it.
    assert!(can_name_resolved_client_address(
        &event.attributes,
        CLIENT,
        None
    ));
}

#[test]
fn a_hashed_claim_is_never_the_token_the_vault_is_asked_about() {
    let event = parse_ips(json!([token_of(CLAIM), CLIENT]), None);

    assert_eq!(event.principal_ip, CLIENT);
    assert_eq!(hidden(&event), None);
    assert_eq!(
        text(&event, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE),
        Some(token_of(CLAIM).as_str())
    );
}

#[test]
fn behind_a_private_load_balancer_the_hashed_client_it_forwarded_is_the_one_hidden() {
    let event = parse_ips(
        json!([token_of(CLAIM), token_of(CLIENT), LOAD_BALANCER]),
        None,
    );

    assert_eq!(event.principal_ip, "");
    assert_eq!(hidden(&event).map(|h| h.1), Some(token_of(CLIENT)));
    assert_eq!(
        text(&event, CLIENT_ADDRESS_TRUST_ATTRIBUTE),
        Some("trusted-proxy")
    );
}

#[test]
fn the_records_source_ips_keep_what_the_rule_left_as_stored() {
    let event = parse_ips(json!([token_of(CLAIM), token_of(CLIENT)]), None);

    assert!(Value::Object(event.attributes.clone())
        .to_string()
        .contains(&token_of(CLAIM)));
    assert!(!event.observables.contains(&token_of(CLAIM)));
    assert!(!event.observables.contains(&token_of(CLIENT)));
}
