//! NeuVector's events (`NeuVectorNormalizer.test.ts`, #11811): payloads recorded from NeuVector
//! v5.7.0's controller structs (`controller/api/log_apis.go`, `controller/common/output.go`,
//! `controller/cache/exposure.go`), read into OCSF findings and events, its runtime detections
//! told apart from what never opens a case.

use crate::support::{attribute, read};
use ou_security::connector_normalizers::neuvector::{
    format_neuvector_workload_entity, is_detection, is_neuvector_event, normalize,
    threat_patterns_compile, NeuVectorEventKind, COMPLIANCE_FINDING_CLASS_UID,
    DETECTION_FINDING_CLASS_UID, NETWORK_ACTIVITY_CLASS_UID, NEUVECTOR_EVENT_KIND_ATTRIBUTE,
    NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE, PRODUCT_NAME, VENDOR_NAME,
    VULNERABILITY_FINDING_CLASS_UID,
};
use ou_security::event_normalizer::{normalize_security_event, SecurityEventFormat};
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn process_incident_webhook() -> Value {
    json!({
        "cluster": "production-eks",
        "cluster_name": "production-eks",
        "name": "Process.Profile.Violation",
        "level": "Warning",
        "reported_timestamp": 1737126591,
        "reported_at": "2025-01-17T15:09:51Z",
        "response_rule_id": 1,
        "id": "c844d75d-012c-49fe-af5d-e0703ffb0592",
        "host_id": "ip-10-0-1-100:2bdb0d42-a231-5bdc-6d96-b8a310564fd3",
        "host_name": "ip-10-0-1-100",
        "enforcer_id": "b2ab72ca2c105093a929f7f286f18f5a5f4a337665ee6ba691ec956d1e095a02",
        "enforcer_name": "neuvector-enforcer-pod-n64l5",
        "workload_id": "0dc2075cc67c345cf621f9962d0e9296f99c4df542236a15d00de2906c703876",
        "workload_name": "alertmanager-0",
        "workload_domain": "cattle-monitoring-system",
        "workload_image": "docker.io/rancher/mirrored-prometheus-alertmanager:v0.27.0",
        "workload_service": "alertmanager.cattle-monitoring-system",
        "proc_name": "ping",
        "proc_path": "/bin/ping",
        "proc_cmd": "ping 8.8.8.8",
        "proc_effective_uid": 1000,
        "proc_effective_user": "nobody",
        "proc_parent_name": "sh",
        "proc_parent_path": "/bin/sh",
        "action": "violate",
        "group": "nv.alertmanager-0.cattle-monitoring-system",
        "rule_id": "00000000-0000-0000-0000-000000000006",
        "count": 1,
        "message": "Process profile violation, not from its root process",
    })
}

fn threat_webhook() -> Value {
    json!({
        "cluster": "production-eks",
        "cluster_name": "production-eks",
        "name": "Apache.Struts.Remote.Code.Execution",
        "level": "Critical",
        "reported_timestamp": 1737126700,
        "reported_at": "2025-01-17T15:11:40Z",
        "host_name": "ip-10-0-1-101",
        "enforcer_name": "neuvector-enforcer-pod-x91ab",
        "id": "a1111111-2222-3333-4444-555555555555",
        "threat_id": 100042,
        "client_workload_id": "external",
        "client_workload_name": "external",
        "server_workload_id": "1111111111111111111111111111111111111111111111111111111111111111",
        "server_workload_name": "payments-api-7f9b8c-xk2lm",
        "server_workload_domain": "payments",
        "server_workload_image": "registry.example.com/payments-api:1.4.2",
        "severity": "Critical",
        "action": "deny",
        "count": 3,
        "client_ip": "198.51.100.42",
        "server_ip": "10.244.1.19",
        "client_port": 54321,
        "server_port": 8080,
        "application": "HTTP",
        "sensor": "waf.default",
        "target": "server",
        "message": "Detected Apache Struts RCE attempt",
    })
}

fn violation_webhook() -> Value {
    json!({
        "cluster": "production-eks",
        "cluster_name": "production-eks",
        "level": "Warning",
        "reported_timestamp": 1737126800,
        "reported_at": "2025-01-17T15:13:20Z",
        "host_name": "ip-10-0-1-102",
        "enforcer_name": "neuvector-enforcer-pod-v1",
        "id": "b2222222-3333-4444-5555-666666666666",
        "client_id": "2222222222222222222222222222222222222222222222222222222222222222",
        "client_name": "checkout-55d8f-99abc",
        "client_domain": "payments",
        "server_id": "external",
        "server_name": "external",
        "server_port": 443,
        "ip_proto": 6,
        "applications": ["SSL"],
        "sessions": 2,
        "policy_action": "deny",
        "policy_id": 1004,
        "client_ip": "10.244.2.15",
        "server_ip": "203.0.113.88",
        "fqdn": "c2.evil.example",
    })
}

fn cve_scan_report_webhook() -> Value {
    json!({
        "cluster": "production-eks",
        "cluster_name": "production-eks",
        "name": "Container.Scan.Report",
        "level": "Info",
        "reported_timestamp": 1737127000,
        "reported_at": "2025-01-17T15:16:40Z",
        "host_name": "ip-10-0-1-100",
        "workload_id": "0dc2075cc67c345cf621f9962d0e9296f99c4df542236a15d00de2906c703876",
        "workload_name": "payments-api-7f9b8c-xk2lm",
        "workload_domain": "payments",
        "workload_image": "registry.example.com/payments-api:1.4.2",
        "base_os": "alpine:3.19",
        "cvedb_version": "3.920",
        "critical_vul_cnt": 2,
        "high_vul_cnt": 3,
        "medium_vul_cnt": 5,
        "critical_vuls": ["CVE-2024-1111", "CVE-2024-2222"],
        "high_vuls": ["CVE-2024-3333", "CVE-2024-4444", "CVE-2024-5555"],
        "medium_vuls": ["CVE-2024-6666"],
    })
}

fn with(mut payload: Value, changes: Value) -> Value {
    if let (Some(payload), Some(changes)) = (payload.as_object_mut(), changes.as_object()) {
        for (key, value) in changes {
            payload.insert(key.clone(), value.clone());
        }
    }
    payload
}

fn normalized(payload: &Value) -> Result<NormalizedEvent, Box<dyn std::error::Error>> {
    normalize(&read(payload)).ok_or_else(|| "not a NeuVector event".into())
}

fn has(event: &NormalizedEvent, value: &str) -> bool {
    event.observables.iter().any(|kept| kept == value)
}

#[test]
fn formats_container_entities_cleanly_and_ignores_synthetic_neuvector_endpoints() {
    assert_eq!(
        format_neuvector_workload_entity("payments", "checkout-1", "abc123"),
        "payments/checkout-1"
    );
    assert_eq!(
        format_neuvector_workload_entity("", "redis-standalone", "abc123"),
        "redis-standalone"
    );
    assert_eq!(
        format_neuvector_workload_entity("payments", "payments/checkout-1", ""),
        "payments/checkout-1"
    );
    assert_eq!(
        format_neuvector_workload_entity("", "external", "external"),
        ""
    );
    assert_eq!(format_neuvector_workload_entity("", "nodes", "nodes"), "");
}

#[test]
fn normalizes_a_runtime_process_profile_violation_incident_into_an_ocsf_detection_finding(
) -> TestResult {
    let payload = process_incident_webhook();
    assert!(is_neuvector_event(&read(&payload)));
    // Sniffed as NeuVector's by the ingest, with nothing named.
    let row = normalize_security_event("project", "service", &payload, None, 30, Some(0));
    assert_eq!(
        (row.vendor_name.as_str(), row.event_uid.as_str()),
        (
            VENDOR_NAME,
            "neuvector:incident:c844d75d-012c-49fe-af5d-e0703ffb0592"
        )
    );

    let event = normalized(&payload)?;
    assert_eq!(event.vendor_name, VENDOR_NAME);
    assert_eq!(event.product_name, PRODUCT_NAME);
    assert_eq!(event.class_uid, DETECTION_FINDING_CLASS_UID);
    assert_eq!(event.severity_name, OcsfSeverity::Medium.as_str());
    assert_eq!(event.status_name, "Alerted");
    assert_eq!(
        event.event_uid,
        "neuvector:incident:c844d75d-012c-49fe-af5d-e0703ffb0592"
    );
    assert_eq!(event.principal_host, "ip-10-0-1-100");
    assert_eq!(event.principal_user, "nobody");
    assert_eq!(event.process_name, "ping");
    assert_eq!(event.process_path, "/bin/ping");
    assert_eq!(event.process_command_line, "ping 8.8.8.8");
    assert_eq!(event.parent_process_name, "sh");
    assert_eq!(event.parent_process_path, "/bin/sh");
    assert_eq!(event.mitre_tactics, ["TA0002"]);
    assert_eq!(event.mitre_techniques, ["T1059"]);
    assert_eq!(
        attribute(&event, NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE),
        Some("cattle-monitoring-system/alertmanager-0")
    );
    assert_eq!(
        attribute(&event, "k8s.cluster.name"),
        Some("production-eks")
    );
    assert_eq!(attribute(&event, "k8s.node.name"), Some("ip-10-0-1-100"));
    for value in [
        "ip-10-0-1-100",
        "production-eks",
        "cattle-monitoring-system/alertmanager-0",
    ] {
        assert!(has(&event, value), "{value}");
    }
    assert!(is_detection(&event));
    Ok(())
}

#[test]
fn normalizes_privilege_escalation_incidents_as_high_or_critical_with_container_escape_mitre(
) -> TestResult {
    let event = normalized(&with(
        process_incident_webhook(),
        json!({
            "id": "priv-1", "name": "Container.Privilege.Escalation",
            "level": "Critical", "action": "Denied",
        }),
    ))?;
    assert_eq!(event.severity_name, OcsfSeverity::Critical.as_str());
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.mitre_tactics, ["TA0004"]);
    assert_eq!(event.mitre_techniques, ["T1611", "T1068"]);
    assert!(is_detection(&event));
    Ok(())
}

#[test]
fn marks_container_quarantined_and_unquarantined_as_informational_non_detections_to_avoid_loops(
) -> TestResult {
    for name in ["Container.Quarantined", "Container.Unquarantined"] {
        let event = normalized(&with(
            process_incident_webhook(),
            json!({ "id": format!("quar-{name}"), "name": name, "level": "Warning" }),
        ))?;
        assert_eq!(event.severity_name, OcsfSeverity::Informational.as_str());
        assert_eq!(
            attribute(&event, NEUVECTOR_EVENT_KIND_ATTRIBUTE),
            Some(NeuVectorEventKind::Containment.as_str())
        );
        assert!(!is_detection(&event));
    }
    Ok(())
}

#[test]
fn normalizes_a_threat_payload_with_attacker_target_orientation_and_mitre_inference() -> TestResult
{
    assert!(threat_patterns_compile());
    let event = normalized(&threat_webhook())?;
    assert_eq!(event.class_uid, DETECTION_FINDING_CLASS_UID);
    assert_eq!(event.severity_name, OcsfSeverity::Critical.as_str());
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.principal_ip, "198.51.100.42");
    assert_eq!(event.target_ip, "10.244.1.19");
    assert_eq!(event.target_port, 8080);
    assert_eq!(event.principal_host, "ip-10-0-1-101");
    assert_eq!(
        attribute(&event, NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE),
        Some("payments/payments-api-7f9b8c-xk2lm")
    );
    assert_eq!(event.mitre_tactics, ["TA0001"]);
    assert_eq!(event.mitre_techniques, ["T1190"]);
    assert!(is_detection(&event));
    Ok(())
}

#[test]
fn normalizes_a_zero_trust_network_policy_violation_with_external_fqdn_and_ignores_the_synthetic_external_workload(
) -> TestResult {
    let event = normalized(&violation_webhook())?;
    assert_eq!(event.class_uid, DETECTION_FINDING_CLASS_UID);
    assert_eq!(event.rule_name, "Network Policy Violation (Denied)");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.principal_ip, "10.244.2.15");
    assert_eq!(event.target_ip, "203.0.113.88");
    assert_eq!(event.target_port, 443);
    assert_eq!(
        attribute(&event, NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE),
        Some("payments/checkout-55d8f-99abc")
    );
    assert!(has(&event, "c2.evil.example"));
    assert!(!has(&event, "external"));
    assert!(is_detection(&event));
    Ok(())
}

#[test]
fn normalizes_cve_scan_reports_into_vulnerability_findings_with_cve_observables_and_no_case_per_scan(
) -> TestResult {
    let event = normalized(&cve_scan_report_webhook())?;
    assert_eq!(event.class_uid, VULNERABILITY_FINDING_CLASS_UID);
    assert_eq!(event.class_name, "Vulnerability Finding");
    assert_eq!(event.severity_name, OcsfSeverity::Critical.as_str());
    assert_eq!(event.principal_host, "ip-10-0-1-100");
    assert_eq!(attribute(&event, "neuvector.cve.critical_count"), Some("2"));
    assert_eq!(attribute(&event, "neuvector.cve.high_count"), Some("3"));
    assert_eq!(
        attribute(&event, "neuvector.cve.critical"),
        Some("CVE-2024-1111,CVE-2024-2222")
    );
    for value in [
        "ip-10-0-1-100",
        "production-eks",
        "payments/payments-api-7f9b8c-xk2lm",
        "CVE-2024-1111",
        "CVE-2024-3333",
    ] {
        assert!(has(&event, value), "{value}");
    }
    // Feeds Entity Risk without opening a case per scan.
    assert!(!is_detection(&event));

    // A clean scan is Informational.
    let clean = normalized(&with(
        cve_scan_report_webhook(),
        json!({
            "critical_vul_cnt": 0, "high_vul_cnt": 0, "medium_vul_cnt": 0,
            "critical_vuls": [], "high_vuls": [], "medium_vuls": [],
        }),
    ))?;
    assert_eq!(clean.severity_name, OcsfSeverity::Informational.as_str());
    assert_eq!(clean.status_name, "Clean");
    Ok(())
}

#[test]
fn normalizes_compliance_violations_into_compliance_findings() -> TestResult {
    let event = normalized(&json!({
        "notification": "audit",
        "name": "Compliance.Host.Violation",
        "level": "Warning",
        "reported_timestamp": 1737127100,
        "reported_at": "2025-01-17T15:18:20Z",
        "cluster_name": "production-eks",
        "host_name": "ip-10-0-1-100",
        "items": ["K.4.1.1", "K.4.2.1"],
    }))?;
    assert_eq!(event.class_uid, COMPLIANCE_FINDING_CLASS_UID);
    assert_eq!(event.severity_name, OcsfSeverity::Medium.as_str());
    assert!(!is_detection(&event));
    Ok(())
}

#[test]
fn normalizes_admission_control_denied_as_a_detection_and_allowed_as_informational() -> TestResult {
    let denied = normalized(&json!({
        "cluster_name": "production-eks",
        "name": "Admission.Control.Denied",
        "level": "Warning",
        "reported_at": "2025-01-17T15:19:00Z",
        "user": "alice@example.com",
        "image": "untrusted/app:latest",
        "message": "High CVEs exceed threshold",
    }))?;
    assert_eq!(denied.class_uid, DETECTION_FINDING_CLASS_UID);
    assert_eq!(denied.status_name, "Blocked");
    assert!(is_detection(&denied));

    let allowed = normalized(&json!({
        "cluster_name": "production-eks",
        "name": "Admission.Control.Allowed",
        "level": "Info",
        "reported_at": "2025-01-17T15:19:10Z",
        "user": "alice@example.com",
        "image": "trusted/app:1.0",
    }))?;
    assert_eq!(allowed.class_uid, COMPLIANCE_FINDING_CLASS_UID);
    assert_eq!(allowed.severity_name, OcsfSeverity::Informational.as_str());
    assert!(!is_detection(&allowed));
    Ok(())
}

#[test]
fn normalizes_syslog_json_exposure_reports_as_informational_network_activity_with_bounded_summaries(
) -> TestResult {
    let event = normalized(&json!({
        "notification": "exposure",
        "name": "Exposure.Report",
        "level": "Info",
        "reported_timestamp": 1737127200,
        "reported_at": "2025-01-17T15:20:00Z",
        "cluster_name": "production-eks",
        "entries": [
            { "direction": "ingress", "service": "gateway.prod", "pod": "gateway-1", "external_ip": "198.51.100.9", "port": 443 },
            { "direction": "egress", "service": "payments.prod", "pod": "payments-1", "external_ip": "203.0.113.5", "external_host": "api.stripe.com", "port": 443 },
        ],
    }))?;
    assert_eq!(event.class_uid, NETWORK_ACTIVITY_CLASS_UID);
    assert_eq!(event.severity_name, OcsfSeverity::Informational.as_str());
    assert_eq!(
        attribute(&event, "neuvector.exposure.ingress_count"),
        Some("1")
    );
    assert_eq!(
        attribute(&event, "neuvector.exposure.egress_count"),
        Some("1")
    );
    assert_eq!(
        attribute(&event, "neuvector.exposure.services"),
        Some("gateway.prod,payments.prod")
    );
    for value in ["production-eks", "198.51.100.9", "api.stripe.com"] {
        assert!(has(&event, value), "{value}");
    }
    assert!(!is_detection(&event));
    Ok(())
}

#[test]
fn does_not_false_positive_on_ocsf_crowdsec_or_generic_json_payloads() {
    for payload in [
        json!({ "class_uid": 2004, "severity_id": 4, "reported_at": "2025-01-17T15:00:00Z" }),
        json!({
            "scenario": "crowdsecurity/ssh-bf",
            "source": { "scope": "Ip", "value": "198.51.100.7" },
            "reported_at": "2025-01-17T15:00:00Z",
        }),
        json!({ "message": "hello world" }),
    ] {
        assert!(!is_neuvector_event(&read(&payload)), "{payload}");
    }
    for name in ["neuvector", "neuvector-webhook"] {
        assert_eq!(
            SecurityEventFormat::parse(name),
            Some(SecurityEventFormat::NeuVector),
            "{name}"
        );
    }
}

#[test]
fn produces_distinct_deterministic_event_uids_for_distinct_events_of_the_same_kind() -> TestResult {
    let suspicious = json!({
        "cluster": "prod-1",
        "name": "Container.Suspicious.Process",
        "level": "Critical",
        "reported_at": "2026-12-01T10:00:00Z",
        "host_name": "worker-01",
        "workload_name": "checkout-1",
        "workload_domain": "payments",
        "proc_name": "nc",
    });
    let first = normalized(&suspicious)?;
    let second = normalized(&json!({
        "cluster": "prod-1",
        "name": "Container.Quarantined",
        "level": "Info",
        "reported_at": "2026-12-01T10:01:00Z",
        "host_name": "worker-01",
        "workload_name": "checkout-1",
        "workload_domain": "payments",
    }))?;
    let redelivered = normalized(&suspicious)?;
    assert_ne!(first.event_uid, second.event_uid);
    assert_eq!(first.event_uid, redelivered.event_uid);
    assert!(first.event_uid.starts_with("neuvector:incident:"));
    Ok(())
}

#[test]
fn detects_all_neuvector_event_shapes_and_normalizes_operational_events() -> TestResult {
    // Detection heuristics: threat_id + ip, policy_action + client_id, Exposure.Report, workload_id + response_rule_id, vuln counts
    assert!(is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "threat_id": 42,
        "client_ip": "198.51.100.5"
    }))));
    assert!(is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "policy_action": "deny",
        "client_id": "wl-1"
    }))));
    assert!(is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "name": "Exposure.Report",
        "entries": []
    }))));
    assert!(is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "workload_id": "wl-1",
        "response_rule_id": 7
    }))));
    assert!(is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "critical_vul_cnt": 1,
        "high_vul_cnt": 2,
        "cvedb_version": "3.1"
    }))));
    assert!(!is_neuvector_event(&read(&json!({
        "reported_at": "2026-02-01T10:00:00Z"
    }))));

    // Operational events: User.*, Container.* (with workload), and generic Event (with message & failure)
    let user_op = normalized(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "notification": "event",
        "name": "User.Login.Failed",
        "cluster_name": "prod",
        "host_name": "ctrl-1",
        "user": "admin",
        "user_addr": "198.51.100.8"
    }))?;
    assert_eq!(user_op.status_name, "Failure");
    assert_eq!(user_op.principal_user, "admin");

    let cont_op = normalized(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "notification": "event",
        "name": "Container.Start",
        "cluster_name": "prod",
        "host_name": "node-1",
        "workload_id": "wl-9",
        "workload_name": "api-pod",
        "workload_domain": "default"
    }))?;
    assert_eq!(cont_op.status_name, "Success");
    assert!(cont_op.message.contains("Container.Start"));

    let gen_op = normalized(&json!({
        "reported_at": "2026-02-01T10:00:00Z",
        "notification": "event",
        "name": "Policy.Updated",
        "cluster_name": "prod",
        "host_name": "ctrl-1",
        "message": "Policy changed by admin"
    }))?;
    assert_eq!(gen_op.message, "Policy changed by admin");
    Ok(())
}
