//! What a request to the security event ingest holds, which dialect each of its events is read in,
//! and which normalizer then reads it (`SecurityEventNormalizer.test.ts`): a UDM event and a
//! Google SecOps detection are read as the Google SecOps connection reads them.

use crate::support::{attribute, ingested, read};
use ou_security::event_normalizer::{detect_format, normalize, SecurityEventFormat, SentEvents};
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Value};
use std::convert::Infallible;

fn read_all(body: &str) -> Option<SentEvents> {
    let read: Result<_, Infallible> = SentEvents::read(body, |_| Ok(()));
    read.unwrap_or_default()
}

fn sent(body: &str) -> Vec<JsObject> {
    read_all(body).unwrap_or_default().events
}

#[test]
fn a_body_is_one_event_a_list_of_them_or_a_list_under_its_name() {
    let (one, two) = (json!({ "message": "one" }), json!({ "message": "two" }));
    let both = [read(&one), read(&two)];
    assert_eq!(sent(&one.to_string()), both[..1]);
    assert_eq!(sent(&json!([one, two]).to_string()), both);
    for name in ["events", "entries", "logs"] {
        assert_eq!(
            sent(&json!({ name: [one, two], "note": 1 }).to_string()),
            both,
            "{name}"
        );
    }
    // The first list of the three, in that order; what is no object in it is no event.
    let mixed = json!({ "logs": [two], "events": [one, 42, null, "text", [two]] });
    assert_eq!(sent(&mixed.to_string()), both[..1]);
    assert_eq!(sent(&json!({ "events": "none" }).to_string()).len(), 1);
    for nothing in [
        "{}",
        "[]",
        "[1]",
        r#"{"events":[]}"#,
        "123",
        "null",
        r#""text""#,
    ] {
        assert_eq!(
            read_all(nothing).map(|sent| sent.events.len()),
            Some(0),
            "{nothing}"
        );
    }
    for no_json in ["", "   \n  ", "hello", "{\"message\":", "message=one"] {
        assert_eq!(read_all(no_json), None, "{no_json}");
    }
}

#[test]
fn a_body_names_its_format_at_its_top() {
    let named = |body: Value| read_all(&body.to_string()).map(|sent| sent.format);
    assert_eq!(
        named(json!({ "format": "udm", "events": [{ "a": 1 }] })),
        Some("udm".to_string())
    );
    assert_eq!(
        named(json!({ "events": [{ "format": "udm" }] })),
        Some(String::new())
    );
    assert_eq!(named(json!([{ "format": "udm" }])), Some(String::new()));
}

#[test]
fn a_dialect_is_found_in_nodes_order() {
    for (event, format) in [
        (
            json!({ "class_uid": 3002, "metadata": { "event_type": "USER_LOGIN" } }),
            SecurityEventFormat::Ocsf,
        ),
        (
            json!({ "metadata": { "event_type": "USER_LOGIN" }, "collectionElements": [{}] }),
            SecurityEventFormat::Udm,
        ),
        (
            json!({ "metadata": { "eventType": "USER_LOGIN" } }),
            SecurityEventFormat::Udm,
        ),
        (
            json!({ "detection": [{ "ruleName": "Brute Force" }] }),
            SecurityEventFormat::GoogleSecOpsAlert,
        ),
        (json!({ "message": "hello" }), SecurityEventFormat::Generic),
        (
            json!({ "security_result": {} }),
            SecurityEventFormat::Generic,
        ),
    ] {
        assert_eq!(detect_format(&read(&event)), format, "{event}");
    }
    // A format the sender names wins.
    let detection = json!({ "detection": [{ "ruleName": "Brute Force" }] });
    assert_eq!(
        ingested(&detection, Some(SecurityEventFormat::Generic)).class_uid,
        0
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
    let event = ingested(&login, None);
    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (3002, "Authentication")
    );
    let camel = json!({ "metadata": { "eventType": "USER_LOGIN", "vendorName": "Okta" } });
    let event = ingested(&camel, None);
    assert_eq!(
        (event.class_uid, event.vendor_name.as_str()),
        (3002, "Okta")
    );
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
    let event = ingested(&worst, None);
    assert_eq!(event.severity_name, "Critical");
    assert_eq!(event.process_path, "/usr/bin/curl");
    assert_eq!(event.process_command_line, "curl http://x");
    assert_eq!(event.principal_host, "ws-1");

    // A detection named as one is a detection finding of its rule.
    let detection = json!({ "detection": [{ "ruleName": "R1" }] });
    let event = ingested(&detection, Some(SecurityEventFormat::GoogleSecOpsAlert));
    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2004, "Detection Finding")
    );
    assert_eq!(event.rule_name, "R1");
    // An object that says nothing is no event, whatever it is named.
    assert_eq!(normalize(&JsObject::new(), None), None);
    assert_eq!(
        normalize(&JsObject::new(), Some(SecurityEventFormat::Ocsf)),
        None
    );
}

#[test]
fn a_devices_cef_and_leef_lines_are_events_sent_bare_or_in_an_object() {
    const CEF: &str = "CEF:0|Palo Alto|PAN-OS|10.1|THREAT-1|SQL Injection|8|src=198.51.100.2 dst=10.0.0.5 dpt=443 suser=alice duser=bob shost=fw1 dhost=db1 rt=1700000000000 msg=Blocked SQLi payload=1=1 extra words";
    const LEEF: &str = "LEEF:1.0|IBM|QRadar|7.5|LOGIN_FAIL|\tusrName=mallory\tsrc=198.51.100.9\tdst=10.1.1.1\tdstPort=22\tsev=9\tmsg=SSH brute force";

    // Lines of a body, a list's text, and an event's own.
    assert_eq!(sent(&format!("{CEF}\n\n  {LEEF}\n")).len(), 2);
    let listed = json!([{ "msg": "a" }, "   ", CEF, "no event", 42]);
    assert_eq!(sent(&listed.to_string()).len(), 2);
    let bodies = [
        format!("{CEF}\n"),
        json!([CEF]).to_string(),
        json!({ "events": [CEF] }).to_string(),
        json!({ "raw": CEF }).to_string(),
        json!([{ "message": CEF }]).to_string(),
    ];
    for body in bodies {
        let events = sent(&body);
        assert_eq!(events.len(), 1, "{body}");
        let event = events
            .first()
            .and_then(|event| normalize(event, None))
            .unwrap_or_default();
        assert_eq!(event.class_name, "CEF", "{body}");
        assert_eq!(event.vendor_name, "Palo Alto");
        assert_eq!(event.product_name, "PAN-OS");
        assert_eq!(
            (event.rule_id.as_str(), event.rule_name.as_str()),
            ("THREAT-1", "SQL Injection")
        );
        assert_eq!(
            (event.severity_id, event.severity_name.as_str()),
            (4, "High")
        );
        assert_eq!(event.time.timestamp_millis(), 1_700_000_000_000);
        assert_eq!(event.principal_user, "alice");
        assert_eq!(event.target_user, "bob");
        assert_eq!(event.principal_host, "fw1");
        assert_eq!(event.target_host, "db1");
        assert_eq!(event.principal_ip, "198.51.100.2");
        assert_eq!(event.target_ip, "10.0.0.5");
        assert_eq!(event.target_port, 443);
        assert_eq!(event.message, "Blocked SQLi");
        assert_eq!(attribute(&event, "payload"), Some("1=1 extra words"));
        assert!(event.observables.contains(&"198.51.100.2".to_string()));
    }

    let leef = ingested(&json!({ "message": LEEF, "site": "berlin" }), None);
    assert_eq!(leef.vendor_name, "IBM");
    assert_eq!(leef.class_name, "LEEF");
    assert_eq!(leef.principal_user, "mallory");
    assert_eq!(leef.target_port, 22);
    assert_eq!(leef.severity_id, 5);
    assert_eq!(leef.message, "SSH brute force");
    // What was sent beside the line is kept.
    assert_eq!(attribute(&leef, "site"), Some("berlin"));

    // Named so, an event without such a line is read as any JSON is.
    let named = ingested(
        &json!({ "message": "no line", "user": "carol" }),
        Some(SecurityEventFormat::Cef),
    );
    assert_eq!(
        (named.class_name.as_str(), named.principal_user.as_str()),
        ("Base Event", "carol")
    );
}
