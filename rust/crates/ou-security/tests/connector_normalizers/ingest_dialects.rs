//! Which dialect the security event ingest reads a payload in, and which normalizer then reads it
//! (`SecurityEventNormalizer.test.ts`): a UDM event and a Google SecOps detection are read as the
//! Google SecOps connection reads them.

use ou_security::event_normalizer::{
    detect_format, normalize_connection_event, normalize_security_event, SecurityEventFormat,
};
use serde_json::{json, Value};

fn ingested(
    event: &Value,
    format: Option<SecurityEventFormat>,
) -> ou_security::event_normalizer::NormalizedSecurityEvent {
    normalize_security_event("project", "service", event, format, 30, Some(0))
}

#[test]
fn a_dialect_is_found_in_nodes_order() {
    let ocsf_and_udm = json!({ "class_uid": 3002, "metadata": { "event_type": "USER_LOGIN" } });
    assert_eq!(
        detect_format(&ocsf_and_udm, None),
        SecurityEventFormat::Ocsf
    );
    let udm_and_secops =
        json!({ "metadata": { "event_type": "USER_LOGIN" }, "collectionElements": [{}] });
    assert_eq!(
        detect_format(&udm_and_secops, None),
        SecurityEventFormat::Udm
    );
    let camel = json!({ "metadata": { "eventType": "USER_LOGIN" } });
    assert_eq!(detect_format(&camel, None), SecurityEventFormat::Udm);
    let detection = json!({ "detection": [{ "ruleName": "Brute Force" }] });
    assert_eq!(
        detect_format(&detection, None),
        SecurityEventFormat::GoogleSecOpsAlert
    );
    for generic in [
        json!({ "message": "hello" }),
        json!({ "security_result": {} }),
    ] {
        assert_eq!(
            detect_format(&generic, None),
            SecurityEventFormat::Generic,
            "{generic}"
        );
    }
    assert_eq!(
        detect_format(&detection, Some(SecurityEventFormat::Generic)),
        SecurityEventFormat::Generic
    );
}

#[test]
fn a_named_dialect_is_read_by_its_aliases() {
    for (name, format) in [
        ("ocsf", SecurityEventFormat::Ocsf),
        ("udm", SecurityEventFormat::Udm),
        ("chronicle", SecurityEventFormat::Udm),
        ("google-secops", SecurityEventFormat::Udm),
        (
            "google-secops-alert",
            SecurityEventFormat::GoogleSecOpsAlert,
        ),
        ("secops-alert", SecurityEventFormat::GoogleSecOpsAlert),
        ("detection", SecurityEventFormat::GoogleSecOpsAlert),
        ("generic", SecurityEventFormat::Generic),
        ("  OCSF  ", SecurityEventFormat::Ocsf),
        ("Chronicle", SecurityEventFormat::Udm),
        ("Detection", SecurityEventFormat::GoogleSecOpsAlert),
    ] {
        assert_eq!(SecurityEventFormat::parse(name), Some(format), "{name}");
    }
    for unknown in ["unknown", "syslog", "", "   "] {
        assert_eq!(SecurityEventFormat::parse(unknown), None, "{unknown}");
    }
}

#[test]
fn each_dialect_is_read_by_its_own_normalizer() {
    // A sniffed UDM event is read as a UDM event: its OCSF class, in either spelling.
    let login = json!({ "metadata": { "event_type": "USER_LOGIN" } });
    let row = ingested(&login, None);
    assert_eq!(
        (row.class_uid, row.class_name.as_str()),
        (3002, "Authentication")
    );
    let camel = json!({ "metadata": { "eventType": "USER_LOGIN", "vendorName": "Okta" } });
    let row = ingested(&camel, None);
    assert_eq!((row.class_uid, row.vendor_name.as_str()), (3002, "Okta"));
    // Named generic, it is not.
    assert_eq!(
        ingested(&login, Some(SecurityEventFormat::Generic)).class_uid,
        0
    );

    // The worst of its results is its severity, and its process is read.
    let worst = json!({
        "metadata": { "event_type": "PROCESS_LAUNCH" },
        "principal": { "hostname": "ws-1", "process": { "file": { "full_path": "/bin/bash" } } },
        "target": { "process": { "file": { "full_path": "/usr/bin/curl" }, "command_line": "curl http://x" } },
        "security_result": [{ "severity": "LOW" }, { "severity": "CRITICAL" }, { "severity": "MEDIUM" }],
    });
    let row = ingested(&worst, None);
    assert_eq!(row.severity_name, "Critical");
    assert_eq!(row.process_path, "/usr/bin/curl");
    assert_eq!(row.process_command_line, "curl http://x");
    assert_eq!(row.principal_host, "ws-1");

    // A detection named as one is a detection finding of its rule.
    let detection = json!({ "detection": [{ "ruleName": "R1" }] });
    let row = ingested(&detection, Some(SecurityEventFormat::GoogleSecOpsAlert));
    assert_eq!(
        (row.class_uid, row.class_name.as_str()),
        (2004, "Detection Finding")
    );
    assert_eq!(row.rule_name, "R1");

    // A connection that pushes them keeps them as the ingest reads them.
    let pushed = normalize_connection_event(&worst, None);
    assert_eq!(
        pushed.map(|event| event.severity_name),
        Some("Critical".to_string())
    );
    let pushed =
        normalize_connection_event(&detection, Some(SecurityEventFormat::GoogleSecOpsAlert));
    assert_eq!(pushed.map(|event| event.rule_name), Some("R1".to_string()));
    // A UDM payload that is no object is read as nothing of its own.
    let text = Value::String("not an event".to_string());
    assert_eq!(ingested(&text, Some(SecurityEventFormat::Udm)).class_uid, 0);
}
