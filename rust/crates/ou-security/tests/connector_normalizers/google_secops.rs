//! Google SecOps' detections and alerts (`GoogleSecOpsAlertNormalizer.test.ts`,
//! `GoogleSecOpsAlertNormalizerSeverity.test.ts`): what makes a finding joinable to the hosts and
//! users it fired on is the matched UDM events read into it, and where its severity is depends
//! on who wrote the rule.

use crate::support::{attribute, iso, read};
use ou_security::connector_normalizers::google_secops::{
    is_recognized, normalize, PRODUCT_NAME, VENDOR_NAME,
};
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

fn normalized(record: &Value) -> NormalizedEvent {
    normalize(&read(record))
}

fn recognized(record: &Value) -> bool {
    is_recognized(&read(record))
}

fn severity_of(record: &Value) -> String {
    normalized(record).severity_name
}

fn detection_payload() -> Value {
    json!({
        "id": "de_12345",
        "type": "RULE_DETECTION",
        "detectionTime": "2024-05-01T12:00:00Z",
        "detection": [{
            "ruleName": "Brute Force Login",
            "ruleId": "ru_abc123",
            "ruleVersionId": "ru_abc123@v1",
            "severity": "HIGH",
            "description": "Multiple failed logins followed by a success",
            "alertState": "ALERTING"
        }],
        "collectionElements": [{
            "label": "e",
            "references": [
                { "event": {
                    "metadata": { "event_type": "USER_LOGIN" },
                    "principal": { "user": { "userid": "alice" }, "hostname": "workstation-1", "ip": ["10.0.0.1"] },
                    "target": { "hostname": "server-1" }
                } },
                { "event": {
                    "metadata": { "event_type": "USER_LOGIN" },
                    "principal": { "user": { "userid": "bob" }, "ip": ["10.0.0.2"] }
                } }
            ]
        }]
    })
}

#[test]
fn each_mark_of_a_rule_detection_is_recognized() {
    for record in [
        detection_payload(),
        json!({ "detection": [{ "ruleName": "r" }] }),
        json!({ "type": "RULE_DETECTION" }),
        json!({ "collectionElements": [{}] }),
        json!({ "collection_elements": [{}] }),
    ] {
        assert!(recognized(&record), "{record}");
    }
    for record in [json!({}), json!({ "message": "hello", "type": "audit" })] {
        assert!(!recognized(&record), "{record}");
    }
    // What JavaScript takes for false is no mark.
    for empty in [json!(""), json!(0), json!(false), json!(null)] {
        assert!(
            !recognized(&json!({ "collectionElements": empty })),
            "{empty}"
        );
    }
}

#[test]
fn every_other_kind_of_collection_needs_a_text_id() {
    for kind in [
        "GCTI_FINDING",
        "TELEMETRY_ALERT",
        "UPPERCASE_ALERT",
        "MACHINE_INTELLIGENCE_ALERT",
        "SOAR_ALERT",
    ] {
        let record = json!({ "id": "col_1", "type": kind, "createdTime": "2026-09-14T11:00:00Z" });
        assert!(recognized(&record), "{kind}");
    }
    assert!(!recognized(&json!({ "type": "TELEMETRY_ALERT" })));
    assert!(!recognized(&json!({ "id": 42, "type": "SOAR_ALERT" })));
    assert!(!recognized(&json!({ "id": " ", "type": "SOAR_ALERT" })));
    assert!(!recognized(&json!({ "id": "x", "type": "SOMETHING_ELSE" })));
}

#[test]
fn a_soar_alert_is_named_by_its_source_rule_or_the_system_it_came_from() {
    let alert = normalized(&json!({
        "id": "soar_1", "type": "SOAR_ALERT",
        "createdTime": "2026-09-14T11:02:00Z", "detectionTime": "2026-09-14T11:00:00Z",
        "severity": "CRITICAL",
        "soarAlertMetadata": { "alertId": "ext-9", "sourceRule": "Impossible travel", "vendor": "Acme", "product": "EDR" }
    }));
    assert_eq!(alert.event_uid, "soar_1");
    assert_eq!(alert.message, "Impossible travel");
    assert_eq!((alert.rule_name.as_str(), alert.rule_id.as_str()), ("", ""));
    assert_eq!(alert.severity_name, OcsfSeverity::Critical.as_str());
    assert_eq!(iso(alert.time), "2026-09-14T11:00:00.000Z");
    assert_eq!(alert.class_uid, 2004);
    assert_eq!(
        (alert.vendor_name.as_str(), alert.product_name.as_str()),
        (VENDOR_NAME, PRODUCT_NAME)
    );
    assert_eq!((VENDOR_NAME, PRODUCT_NAME), ("Google", "Google SecOps"));

    let bare = normalized(&json!({
        "id": "soar_2", "type": "SOAR_ALERT",
        "soarAlertMetadata": { "vendor": "Acme", "product": "EDR" }
    }));
    assert_eq!(bare.message, "Acme EDR alert");
    let snake = normalized(&json!({
        "id": "soar_3", "type": "SOAR_ALERT",
        "soar_alert_metadata": { "source_rule": "Snake rule" }
    }));
    assert_eq!(snake.message, "Snake rule");
}

#[test]
fn a_telemetry_alert_is_named_by_its_tags_then_by_its_kind() {
    let tagged = normalized(&json!({
        "id": "tel_1", "type": "TELEMETRY_ALERT",
        "createdTime": "2026-09-14T11:02:00Z", "tags": ["malware", " ", 7, "endpoint"]
    }));
    assert_eq!(tagged.message, "malware, endpoint");
    assert_eq!(iso(tagged.time), "2026-09-14T11:02:00.000Z");

    let bare = normalized(&json!({ "id": "mi_1", "type": "MACHINE_INTELLIGENCE_ALERT" }));
    assert_eq!(bare.message, "Google SecOps machine intelligence alert");
    assert_eq!(bare.event_uid, "mi_1");
    assert_eq!(bare.severity_name, OcsfSeverity::Unknown.as_str());
}

#[test]
fn a_gcti_finding_with_matched_events_is_still_about_their_hosts() {
    let finding = normalized(&json!({
        "id": "gcti_1", "type": "GCTI_FINDING",
        "collectionElements": [{ "references": [{ "event": {
            "metadata": { "event_type": "NETWORK_CONNECTION" },
            "principal": { "hostname": "finding-host" }
        } }] }]
    }));
    assert_eq!(finding.message, "Google SecOps gcti finding");
    assert_eq!(finding.observables, vec!["finding-host"]);
    assert_eq!(finding.principal_host, "finding-host");
}

#[test]
fn a_rule_detection_is_a_detection_finding_of_its_rule_about_its_first_matched_event() {
    let event = normalized(&detection_payload());
    assert_eq!(
        (
            event.class_uid,
            event.class_name.as_str(),
            event.category_uid,
            event.category_name.as_str(),
            event.activity_name.as_str()
        ),
        (2004, "Detection Finding", 2, "Findings", "Create")
    );
    assert_eq!(
        (event.rule_id.as_str(), event.rule_name.as_str()),
        ("ru_abc123", "Brute Force Login")
    );
    assert_eq!(
        (event.severity_name.as_str(), event.severity_id),
        ("High", 4)
    );
    assert_eq!(event.time.timestamp_millis(), 1_714_564_800_000);
    assert_eq!(event.event_uid, "de_12345");
    // The first detection's alert state, read through the list as Node reads a path.
    assert_eq!(event.status_name, "ALERTING");
    assert_eq!(event.message, "Brute Force Login");
    assert_eq!(
        event.observables,
        vec![
            "alice",
            "workstation-1",
            "server-1",
            "10.0.0.1",
            "bob",
            "10.0.0.2"
        ]
    );
    assert_eq!(
        (
            event.principal_user.as_str(),
            event.principal_host.as_str(),
            event.principal_ip.as_str(),
            event.target_host.as_str()
        ),
        ("alice", "workstation-1", "10.0.0.1", "server-1")
    );
}

#[test]
fn a_webhook_body_spelled_in_snake_case_reads_the_same() {
    let event = normalized(&json!({
        "detection": { "rule_name": "Lateral Movement", "rule_id": "ru_snake" },
        "detection_time": 1_714_564_800,
        "collection_elements": [{ "references": [{ "event": {
            "metadata": { "event_type": "NETWORK_CONNECTION" },
            "principal": { "hostname": "snake-host" }
        } }] }]
    }));
    assert_eq!(event.rule_name, "Lateral Movement");
    assert_eq!(event.rule_id, "ru_snake");
    assert_eq!(event.time.timestamp_millis(), 1_714_564_800_000);
    assert_eq!(event.observables, vec!["snake-host"]);
}

#[test]
fn what_a_detection_lacks_falls_back_in_node_s_order() {
    let versioned = normalized(&json!({
        "id": "de_2", "severity": "MEDIUM", "detection": [{ "ruleVersionId": "ru_v2@v1" }]
    }));
    assert_eq!(versioned.severity_name, "Medium");
    assert_eq!(versioned.rule_id, "ru_v2@v1");

    let described =
        normalized(&json!({ "detection": [{ "description": "Something suspicious" }] }));
    assert_eq!(described.message, "Something suspicious");

    let bare = normalized(&json!({ "type": "RULE_DETECTION" }));
    assert_eq!(bare.message, "Google SecOps detection");
    assert_eq!(bare.severity_name, "Unknown");
    assert!(bare.event_uid.starts_with("sha256:") && bare.event_uid.len() == 71);
    // No time of its own: when it was read, and a copy stored before can have any.
    assert!((chrono::Utc::now() - bare.time).num_seconds() < 5);
}

#[test]
fn only_the_first_25_matched_events_are_read() {
    let references: Vec<Value> = (1..=30)
        .map(|i| json!({ "event": { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": format!("host-{i}") } } }))
        .collect();
    let event = normalized(&json!({
        "id": "de_capped",
        "detection": [{ "ruleName": "Noisy Rule", "severity": "LOW" }],
        "collectionElements": [{ "label": "e", "references": references }]
    }));
    assert_eq!(event.observables.len(), 25);
    assert!(event.observables.contains(&"host-1".to_owned()));
    assert!(event.observables.contains(&"host-25".to_owned()));
    assert!(!event.observables.contains(&"host-26".to_owned()));
    assert_eq!(event.principal_host, "host-1");
}

#[test]
fn the_process_is_the_first_matched_event_s_and_its_parent() {
    let event = normalized(&json!({
        "type": "RULE_DETECTION",
        "detection": [{ "ruleName": "encoded_powershell", "ruleId": "ru_1" }],
        "collectionElements": [{ "references": [{ "event": {
            "metadata": { "eventType": "PROCESS_LAUNCH" },
            "principal": { "hostname": "wkstn-042", "process": {
                "file": { "fullPath": "C:\\Windows\\explorer.exe" }, "commandLine": "C:\\Windows\\Explorer.EXE"
            } },
            "target": { "process": {
                "file": { "fullPath": "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" },
                "commandLine": "powershell.exe -nop -enc JABzAD0A"
            } }
        } }] }]
    }));
    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.process_name, "powershell.exe");
    assert_eq!(
        event.process_command_line,
        "powershell.exe -nop -enc JABzAD0A"
    );
    assert_eq!(event.parent_process_path, "C:\\Windows\\explorer.exe");
    assert_eq!(
        event.parent_process_command_line,
        "C:\\Windows\\Explorer.EXE"
    );

    let none = normalized(&json!({ "type": "RULE_DETECTION", "detection": [{ "ruleName": "r" }] }));
    assert_eq!(
        (
            none.process_name.as_str(),
            none.parent_process_command_line.as_str()
        ),
        ("", "")
    );
}

/// Through the ingest (`GoogleSecOpsAlertNormalizerSeverity.test.ts`, "through the ingest entry
/// point"): a webhook body sniffed as a SecOps alert, or sent with the detection format named, is
/// read as the connection reads it - graded by its rule's label.
#[test]
fn a_detection_sent_to_the_ingest_is_read_as_the_connection_reads_it() {
    use ou_security::event_normalizer::{
        detect_format, normalize_connection_event, normalize_security_event, SecurityEventFormat,
    };
    let high = custom_rule_detection(
        json!({ "ruleLabels": [{ "key": "severity", "value": "High" }] }),
        json!({}),
    );
    assert_eq!(
        detect_format(&high, None),
        SecurityEventFormat::GoogleSecOpsAlert
    );
    let row = normalize_security_event("project", "service", &high, None, 30, Some(0));
    assert_eq!((row.severity_name.as_str(), row.severity_id), ("High", 4));
    assert_eq!(row.rule_name, "rq_003096_Suspicious_LLMNR_Traffic_Observed");
    assert_eq!(
        (row.class_uid, row.class_name.as_str()),
        (2004, "Detection Finding")
    );
    // Who and what it is about is of the first event it matched.
    assert_eq!(row.principal_host, "ws-042");
    assert_eq!(row.principal_ip, "10.20.0.42");

    let named = Some(SecurityEventFormat::GoogleSecOpsAlert);
    let medium = custom_rule_detection(json!({}), json!({}));
    let row = normalize_security_event("project", "service", &medium, named, 30, Some(0));
    assert_eq!(row.severity_name, "Medium");
    // Through a connection that pushes its alerts, the same.
    let pushed = normalize_connection_event(&medium, None).map(|event| event.severity_name);
    assert_eq!(pushed.as_deref(), Some("Medium"));
    assert_eq!(normalized(&medium).severity_name, "Medium");
}

/// A custom YARA-L rule's detection: its severity only in the rule's meta labels.
fn custom_rule_detection(detection_changes: Value, collection_changes: Value) -> Value {
    let mut detection = json!({
        "ruleName": "rq_003096_Suspicious_LLMNR_Traffic_Observed",
        "description": "LLMNR traffic from a host that should not broadcast it",
        "ruleId": "ru_7b0c1e5a-3f7e-4a0d-8c1e-5d2b9f6a4c10",
        "alertState": "ALERTING",
        "ruleType": "SINGLE_EVENT",
        "ruleLabels": [
            { "key": "author", "value": "Detection Engineering" },
            { "key": "description", "value": "Suspicious LLMNR traffic" },
            { "key": "severity", "value": "Medium" }
        ],
        // Google's own for an alerting rule that sets no $risk_score.
        "riskScore": 40
    });
    merge(&mut detection, detection_changes);
    let mut collection = json!({
        "type": "RULE_DETECTION",
        "id": "de_2f9c4a6e-0b1d-4c55-9e3a-7d1f0c2b8a41",
        "createdTime": "2026-09-17T11:40:12.512Z",
        "detectionTime": "2026-09-17T11:39:00Z",
        "detection": [detection],
        "collectionElements": [{ "label": "e", "references": [{ "event": {
            "metadata": { "eventType": "NETWORK_CONNECTION" },
            "principal": { "hostname": "ws-042", "ip": ["10.20.0.42"] }
        } }] }]
    });
    merge(&mut collection, collection_changes);
    collection
}

/// A curated (Google-authored) rule's detection: Google grades it itself.
fn curated_rule_detection(detection_changes: Value) -> Value {
    let mut detection = json!({
        "ruleName": "ATI Medium Priority Rule Match for Ip Address IoCs (principal.ip)",
        "severity": "MEDIUM",
        "ruleId": "ur_ati_ip_medium",
        "alertState": "ALERTING",
        "ruleLabels": [{ "key": "rule_name", "value": "ATI Medium Priority Rule Match" }],
        "outcomes": [{ "key": "risk_score", "value": "60" }, { "key": "ip", "value": "203.0.113.7" }],
        "riskScore": 60
    });
    merge(&mut detection, detection_changes);
    json!({
        "type": "RULE_DETECTION",
        "id": "de_8d0e3b7c-5a91-4f2e-b6c4-1e9a7d3f5b20",
        "detectionTime": "2026-09-17T03:14:00Z",
        "detection": [detection]
    })
}

fn merge(into: &mut Value, changes: Value) {
    if let (Some(into), Value::Object(changes)) = (into.as_object_mut(), changes) {
        into.extend(changes);
    }
}

/// A custom rule's detection with only the signals given.
fn rule_with(signals: Value) -> Value {
    let mut entry = json!({ "ruleName": "custom", "alertState": "ALERTING" });
    merge(&mut entry, signals);
    json!({ "id": "de_signals", "type": "RULE_DETECTION", "detection": [entry] })
}

#[test]
fn a_custom_rule_is_graded_by_its_meta_label_and_a_curated_one_as_google_graded_it() {
    let custom = normalized(&custom_rule_detection(json!({}), json!({})));
    assert_eq!(
        (custom.severity_name.as_str(), custom.severity_id),
        ("Medium", 3)
    );
    assert_eq!(
        custom.message,
        "rq_003096_Suspicious_LLMNR_Traffic_Observed"
    );
    assert_eq!(custom.status_name, "ALERTING");
    assert_eq!(custom.principal_host, "ws-042");
    // The labels stay in the attributes the detail view shows.
    assert_eq!(
        attribute(&custom, "detection.0.ruleLabels.2.key"),
        Some("severity")
    );
    assert_eq!(
        attribute(&custom, "detection.0.ruleLabels.2.value"),
        Some("Medium")
    );

    let curated = normalized(&curated_rule_detection(json!({})));
    assert_eq!(
        (curated.severity_name.as_str(), curated.severity_id),
        ("Medium", 3)
    );

    let unlabeled = custom_rule_detection(
        json!({ "ruleLabels": [{ "key": "author", "value": "Detection Engineering" }] }),
        json!({}),
    );
    assert_eq!(severity_of(&unlabeled), "Unknown");
}

#[test]
fn the_meta_severity_label_grades_whatever_its_case() {
    for (value, expected) in [
        ("Info", "Informational"),
        ("Informational", "Informational"),
        ("INFORMATIONAL", "Informational"),
        ("Low", "Low"),
        ("low", "Low"),
        ("Medium", "Medium"),
        ("MEDIUM", "Medium"),
        ("High", "High"),
        (" high ", "High"),
        ("Critical", "Critical"),
        ("CRITICAL", "Critical"),
    ] {
        let labeled = rule_with(json!({ "ruleLabels": [{ "key": "severity", "value": value }] }));
        assert_eq!(severity_of(&labeled), expected, "{value}");
    }
    for key in ["Severity", "SEVERITY", " severity "] {
        let labeled = rule_with(json!({ "ruleLabels": [{ "key": key, "value": "High" }] }));
        assert_eq!(severity_of(&labeled), "High", "{key}");
    }
    let unrelated = rule_with(json!({ "ruleLabels": [
        { "key": "priority", "value": "High" },
        { "key": "severity_notes", "value": "Critical" },
        { "key": "description", "value": "Low" }
    ] }));
    assert_eq!(severity_of(&unrelated), "Unknown");
    for value in [json!("P1"), json!(""), json!(3)] {
        let labeled = rule_with(json!({ "ruleLabels": [{ "key": "severity", "value": value }] }));
        assert_eq!(severity_of(&labeled), "Unknown", "{value}");
    }
    let first = rule_with(json!({ "ruleLabels": [
        { "key": "severity", "value": "tbd" },
        { "key": "severity", "value": "High" },
        { "key": "severity", "value": "Low" }
    ] }));
    assert_eq!(severity_of(&first), "High");
    let unknown_then_score = rule_with(json!({
        "ruleLabels": [{ "key": "severity", "value": "Unknown" }],
        "outcomes": [{ "key": "risk_score", "value": "85" }]
    }));
    assert_eq!(severity_of(&unknown_then_score), "High");
    let webhook = json!({ "detection": {
        "rule_name": "Webhook rule", "rule_labels": [{ "key": "severity", "value": "Critical" }]
    } });
    assert_eq!(severity_of(&webhook), "Critical");
    let map = rule_with(json!({ "ruleLabels": { "author": "me", "Severity": "Low" } }));
    assert_eq!(severity_of(&map), "Low");
    // Only the first detection, whose rule names the row, is graded.
    let two = json!({ "id": "de_two_entries", "detection": [
        { "ruleName": "first", "ruleLabels": [{ "key": "author", "value": "a" }] },
        { "ruleName": "second", "ruleLabels": [{ "key": "severity", "value": "Critical" }] }
    ] });
    assert_eq!(severity_of(&two), "Unknown");
}

#[test]
fn the_risk_score_outcome_is_graded_by_google_s_bands() {
    for (value, expected) in [
        (json!(100), "Critical"),
        (json!(90), "Critical"),
        (json!(89.99), "High"),
        (json!(80), "High"),
        (json!(79), "Medium"),
        (json!(50), "Medium"),
        (json!(49.5), "Low"),
        (json!(20), "Low"),
        (json!(19), "Informational"),
        (json!(1), "Informational"),
        (json!(0.5), "Informational"),
        (json!(250), "Critical"),
        (json!("35"), "Low"),
        (json!(" 85 "), "High"),
        (json!("9.5e1"), "Critical"),
    ] {
        let scored = rule_with(json!({ "outcomes": [{ "key": "risk_score", "value": value }] }));
        assert_eq!(severity_of(&scored), expected, "{value}");
    }
    for value in [
        json!(0),
        json!(-10),
        json!(""),
        json!("  "),
        json!("high-ish"),
        json!("Infinity"),
        json!(null),
        json!({}),
    ] {
        let scored = rule_with(json!({ "outcomes": [{ "key": "risk_score", "value": value }] }));
        assert_eq!(severity_of(&scored), "Unknown", "{value}");
    }
    // The bare riskScore is Google's default for a rule that set none.
    for score in [40, 15, 95] {
        assert_eq!(
            severity_of(&rule_with(json!({ "riskScore": score }))),
            "Unknown"
        );
    }
    let shouted = rule_with(json!({ "outcomes": [{ "key": "RISK_SCORE", "value": "92" }] }));
    assert_eq!(severity_of(&shouted), "Critical");
    let others = rule_with(json!({ "outcomes": [
        { "key": "risk_score_reason", "value": "95" },
        { "key": "failed_login_count", "value": "99" }
    ] }));
    assert_eq!(severity_of(&others), "Unknown");
    let first = rule_with(json!({ "outcomes": [
        { "key": "risk_score", "value": "n/a" },
        { "key": "risk_score", "value": "55" },
        { "key": "risk_score", "value": "95" }
    ] }));
    assert_eq!(severity_of(&first), "Medium");
}

#[test]
fn the_sources_of_a_severity_are_read_in_node_s_order() {
    let google_first = curated_rule_detection(json!({
        "severity": "LOW",
        "ruleLabels": [{ "key": "severity", "value": "Critical" }],
        "outcomes": [{ "key": "risk_score", "value": "95" }]
    }));
    assert_eq!(severity_of(&google_first), "Low");
    let collection = custom_rule_detection(json!({}), json!({ "severity": "HIGH" }));
    assert_eq!(severity_of(&collection), "High");
    let label_first = rule_with(json!({
        "ruleLabels": [{ "key": "severity", "value": "Low" }],
        "outcomes": [{ "key": "risk_score", "value": "95" }]
    }));
    assert_eq!(severity_of(&label_first), "Low");
    let unknown = rule_with(json!({
        "severity": "UNKNOWN_SEVERITY", "ruleLabels": [{ "key": "severity", "value": "High" }]
    }));
    assert_eq!(severity_of(&unknown), "High");
    let unspecified = rule_with(json!({
        "severity": "SEVERITY_UNSPECIFIED", "outcomes": [{ "key": "risk_score", "value": "20" }]
    }));
    assert_eq!(severity_of(&unspecified), "Low");

    // Every grade the two first sources made stands, whatever the others say.
    let contradicting = json!({
        "ruleLabels": [{ "key": "severity", "value": "Informational" }],
        "outcomes": [{ "key": "risk_score", "value": "99" }]
    });
    for (alias, expected) in [
        ("NONE", "Informational"),
        ("INFO", "Informational"),
        ("INFORMATION", "Informational"),
        ("INFORMATIONAL", "Informational"),
        ("NOTICE", "Informational"),
        ("DEBUG", "Informational"),
        ("LOW", "Low"),
        ("WARN", "Low"),
        ("WARNING", "Low"),
        ("MEDIUM", "Medium"),
        ("MODERATE", "Medium"),
        ("ERR", "Medium"),
        ("ERROR", "Medium"),
        ("HIGH", "High"),
        ("SEVERE", "High"),
        ("CRITICAL", "Critical"),
        ("CRIT", "Critical"),
        ("ALERT", "Critical"),
        ("FATAL", "Fatal"),
        ("EMERGENCY", "Fatal"),
    ] {
        let mut graded = rule_with(contradicting.clone());
        graded["detection"][0]["severity"] = json!(alias);
        assert_eq!(severity_of(&graded), expected, "detection {alias}");
        let mut collection = rule_with(contradicting.clone());
        collection["severity"] = json!(alias);
        assert_eq!(severity_of(&collection), expected, "collection {alias}");
    }
}

#[test]
fn malformed_labels_and_outcomes_grade_nothing() {
    for labels in [
        json!("severity=High"),
        json!(7),
        json!([null, null]),
        json!(["severity", "High"]),
        json!([[{ "key": "severity", "value": "High" }]]),
        json!([{ "key": 1, "value": "High" }]),
        json!([{ "value": "High" }]),
        json!([{ "key": "severity", "value": { "level": "High" } }]),
        json!([{ "key": "severity", "value": ["High"] }]),
    ] {
        assert_eq!(
            severity_of(&rule_with(json!({ "ruleLabels": labels }))),
            "Unknown",
            "{labels}"
        );
    }
    for outcomes in [
        json!("risk_score=95"),
        json!([null]),
        json!([{ "key": "risk_score" }]),
    ] {
        assert_eq!(
            severity_of(&rule_with(json!({ "outcomes": outcomes }))),
            "Unknown",
            "{outcomes}"
        );
    }
    // A collection with no detection grades by its own severity alone.
    let soar = json!({
        "id": "soar_9", "type": "SOAR_ALERT", "severity": "LOW",
        "ruleLabels": [{ "key": "severity", "value": "Critical" }]
    });
    assert_eq!(severity_of(&soar), "Low");
    let telemetry = json!({
        "id": "tel_9", "type": "TELEMETRY_ALERT", "outcomes": [{ "key": "risk_score", "value": "95" }]
    });
    assert_eq!(severity_of(&telemetry), "Unknown");
}
