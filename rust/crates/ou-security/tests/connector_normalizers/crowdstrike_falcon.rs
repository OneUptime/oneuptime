//! CrowdStrike Falcon's alerts.

use crate::support::{attribute, iso, read, text_of, with, without};
use ou_security::connector_normalizers::crowdstrike_falcon;
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde_json::{json, Value};

const COMPOSITE_ID: &str = "92012896127c4a8236ba7601b886b0:ind:2ce412d17b334ad4adc8c1c54dbfec4b:399748687993-5761-42627600";

fn falcon_alert() -> Value {
    json!({
        "composite_id": COMPOSITE_ID,
        "id": "ind:2ce412d17b334ad4adc8c1c54dbfec4b:399748687993-5761-42627600",
        "pattern_id": "5761",
        "name": "PrewittPupAdwareSensorDetect-Lowest",
        "display_name": "PrewittPupAdwareSensorDetect-Lowest",
        "description": "This file meets the Adware/PUP Anti-malware ML algorithm's lowest-confidence threshold.",
        "severity": 21,
        "severity_name": "low",
        "status": "new",
        "show_in_ui": true,
        "tactic": "MachineLearning",
        "tactic_id": "CSTA0004",
        "technique": "Adware/PUP",
        "technique_id": "CST0000",
        "created_timestamp": "2023-11-03T18:01:23.995Z",
        "timestamp": "2023-11-03T18:00:22.328Z",
        "updated_timestamp": "2023-11-03T19:00:23.985Z",
        "device": {
            "hostname": "ABC709-1175", "local_ip": "10.20.30.40",
            "external_ip": "81.2.69.142", "platform_name": "Windows"
        },
        "user_name": "mohit.jha",
        "filename": "openvpn-install.exe",
        "filepath": "\\Device\\HarddiskVolume3\\Users\\mohit.jha\\Downloads\\openvpn-install.exe",
        "cmdline": "\"C:\\Users\\mohit.jha\\Downloads\\openvpn-install.exe\" ",
        "parent_details": {
            "filepath": "\\Device\\HarddiskVolume3\\Windows\\explorer.exe",
            "cmdline": "C:\\Windows\\Explorer.EXE"
        },
        "sha256": "b26a6791b72753d2317efd5e1363d93fdd33e611c8b9e08a3b24ea4d755b81fd",
        "tags": []
    })
}

fn falcon(record: &Value) -> NormalizedEvent {
    crowdstrike_falcon::normalize(&read(record))
}

#[test]
fn a_falcon_alert_is_a_detection_finding_with_its_process_and_mitre_references() {
    let record = falcon_alert();
    let event = falcon(&record);

    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2004, "Detection Finding")
    );
    assert_eq!(
        (event.category_uid, event.category_name.as_str()),
        (2, "Findings")
    );
    assert_eq!(event.activity_name, "Create");
    assert_eq!(event.event_uid, COMPOSITE_ID);
    // When Falcon made the alert, not the hour-old activity it is about.
    assert_eq!(iso(event.time), "2023-11-03T18:01:23.995Z");
    assert_eq!(event.stored_time_range, StoredTimeRange::Undefined);
    assert_eq!(
        (event.severity_name.as_str(), event.severity_id),
        ("Low", 2)
    );
    assert_eq!(event.status_name, "new");
    assert_eq!(
        (event.vendor_name.as_str(), event.product_name.as_str()),
        ("CrowdStrike", "Falcon")
    );
    assert_eq!(event.rule_id, "5761");
    assert_eq!(event.rule_name, "PrewittPupAdwareSensorDetect-Lowest");
    assert_eq!(event.message, text_of(&record, "description"));
    assert_eq!(event.mitre_tactics, ["CSTA0004"]);
    assert_eq!(event.mitre_techniques, ["CST0000"]);
    assert_eq!(event.principal_host, "ABC709-1175");
    assert_eq!(event.principal_ip, "10.20.30.40");
    assert_eq!(event.principal_user, "mohit.jha");
    assert_eq!(event.principal_process, "openvpn-install.exe");
    assert_eq!(event.process_name, "openvpn-install.exe");
    assert_eq!(event.process_path, text_of(&record, "filepath"));
    assert_eq!(
        event.process_command_line,
        text_of(&record, "cmdline").trim()
    );
    assert_eq!(event.parent_process_name, "explorer.exe");
    assert_eq!(
        event.parent_process_command_line,
        "C:\\Windows\\Explorer.EXE"
    );
    assert_eq!(
        event.observables,
        [
            "ABC709-1175",
            "10.20.30.40",
            "81.2.69.142",
            "mohit.jha",
            text_of(&record, "sha256")
        ]
    );
    assert_eq!(attribute(&event, "device.platform_name"), Some("Windows"));
    assert_eq!(attribute(&event, "severity"), Some("21"));
    assert_eq!(attribute(&event, "show_in_ui"), Some("true"));
    assert_eq!(
        attribute(&event, "timestamp"),
        Some("2023-11-03T18:00:22.328Z")
    );
    assert_eq!(attribute(&event, "tags"), None);
}

#[test]
fn a_falcon_alerts_severity_is_its_name_else_the_band_its_number_is_in() {
    for (name, severity) in [
        ("informational", "Informational"),
        ("medium", "Medium"),
        ("High", "High"),
        ("critical", "Critical"),
    ] {
        let event = falcon(&with(
            falcon_alert(),
            json!({ "severity_name": name, "severity": 5 }),
        ));
        assert_eq!(event.severity_name, severity, "{name}");
    }

    let unnamed = without(falcon_alert(), &["severity_name"]);
    for (number, severity) in [
        (0, "Informational"),
        (19, "Informational"),
        (20, "Low"),
        (39, "Low"),
        (40, "Medium"),
        (60, "High"),
        (79, "High"),
        (80, "Critical"),
        (100, "Critical"),
    ] {
        let event = falcon(&with(unnamed.clone(), json!({ "severity": number })));
        assert_eq!(event.severity_name, severity, "{number}");
    }

    let event = falcon(&without(unnamed, &["severity"]));
    assert_eq!(
        (event.severity_name.as_str(), event.severity_id),
        ("Unknown", 0)
    );
}

#[test]
fn a_falcon_alert_without_a_creation_time_takes_the_next_best() {
    let no_created = without(falcon_alert(), &["created_timestamp"]);
    let event = falcon(&no_created);
    assert_eq!(iso(event.time), "2023-11-03T18:00:22.328Z");
    assert_eq!(event.stored_time_range, StoredTimeRange::Undefined);

    // It moves each time the alert changes: a copy stored before can have any time.
    let moving = falcon(&without(no_created, &["timestamp"]));
    assert_eq!(iso(moving.time), "2023-11-03T19:00:23.985Z");
    assert_eq!(moving.stored_time_range, StoredTimeRange::Anywhere);
}

#[test]
fn what_is_no_falcon_alert_is_told_from_one() {
    for (record, is_alert) in [
        (json!({ "composite_id": COMPOSITE_ID }), true),
        (json!({ "id": "ldt:abc:123", "tactic": "Execution" }), true),
        (json!({ "id": "x" }), false),
        (
            json!({ "severity_name": "high", "name": "no id at all" }),
            false,
        ),
        (json!({}), false),
    ] {
        assert_eq!(
            crowdstrike_falcon::is_recognized(&read(&record)),
            is_alert,
            "{record}"
        );
    }
}
