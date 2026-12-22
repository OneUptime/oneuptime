//! Splunk's notable events and Elastic Security's alerts.

use crate::support::{attribute, iso, read, with};
use ou_security::connector_normalizers::{elastic_security, splunk};
use serde_json::{json, Value};

fn notable(changes: Value) -> Value {
    with(
        json!({
            "_time": "2026-09-12T10:15:00.000+00:00",
            "event_id": "1F2E@@notable@@a1b2",
            "rule_name": "Brute Force Access Behavior Detected",
            "rule_title": "Brute Force Access Behavior Detected Against web-01",
            "search_name": "Access - Brute Force - Rule",
            "source": "Access - Brute Force - Rule",
            "urgency": "high", "severity": "medium", "status": "1",
            "src": "203.0.113.7", "dest": "web-01", "dest_port": "22",
            "user": ["alice", "bob"], "dest_user": "root",
            "process": "\"C:\\Tools\\nc.exe\" -e cmd", "process_path": "C:\\Tools\\nc.exe",
            "parent_process_path": "C:\\Windows\\explorer.exe",
            "annotations.mitre_attack": ["T1110", "t1110.003", "TA0006"],
            "annotations.mitre_attack.mitre_tactic": "Initial Access, credential-access",
            "file_path": "C:\\Tools\\nc.exe", "host": "sh-1"
        }),
        changes,
    )
}

#[test]
fn a_splunk_notable_is_read_by_its_exact_keys() {
    let event = splunk::normalize(&read(&notable(json!({}))));
    assert_eq!(
        (event.class_uid, event.event_uid.as_str()),
        (2004, "1F2E@@notable@@a1b2")
    );
    assert_eq!(iso(event.time), "2026-09-12T10:15:00.000Z");
    // What Incident Review shows, not the search's own severity.
    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("High", "New")
    );
    assert_eq!(
        event.message,
        "Brute Force Access Behavior Detected Against web-01"
    );
    assert_eq!(
        (event.rule_id.as_str(), event.rule_name.as_str()),
        (
            "Access - Brute Force - Rule",
            "Brute Force Access Behavior Detected"
        )
    );
    // Either of `src` and `dest` can be an address or a name.
    assert_eq!(
        (event.principal_ip.as_str(), event.principal_host.as_str()),
        ("203.0.113.7", "")
    );
    assert_eq!(
        (
            event.target_ip.as_str(),
            event.target_host.as_str(),
            event.target_port
        ),
        ("", "web-01", 22)
    );
    assert_eq!(
        (event.principal_user.as_str(), event.target_user.as_str()),
        ("alice", "root")
    );
    assert_eq!(
        (
            event.process_name.as_str(),
            event.parent_process_name.as_str()
        ),
        ("nc.exe", "explorer.exe")
    );
    assert_eq!(event.mitre_techniques, ["T1110", "T1110.003"]);
    assert_eq!(event.mitre_tactics, ["TA0001", "TA0006"]);
    assert_eq!(event.target_resource, "C:\\Tools\\nc.exe");
    assert_eq!(
        attribute(&event, "annotations.mitre_attack"),
        Some("T1110,t1110.003,TA0006")
    );

    // Without its macro's id, its place in the index; without that, what it says.
    let uid = |changes: Value| splunk::normalize(&read(&notable(changes))).event_uid;
    assert_eq!(
        uid(json!({ "event_id": null, "_bkt": "notable~7~X", "_cd": "7:42" })),
        "splunk:notable~7~X:7:42"
    );
    let hashed = uid(json!({ "event_id": null }));
    assert_eq!(hashed, uid(json!({ "event_id": null })));
    assert_ne!(hashed, uid(json!({ "event_id": null, "dest_port": "23" })));

    assert!(splunk::is_recognized(&read(
        &json!({ "_time": "1789207200" })
    )));
    assert!(!splunk::is_recognized(&read(&json!({ "count": "7" }))));
}

#[test]
fn an_elastic_alert_is_read_whether_its_keys_are_dotted_or_nested() {
    let alert = json!({
        "@timestamp": "2026-09-12T11:00:00.000Z",
        "kibana.alert.original_time": "2026-09-12T10:15:00.000Z",
        "kibana.alert.rule.name": "Mimikatz",
        "kibana.alert.rule.uuid": "rule-1",
        "kibana.alert.severity": "critical",
        "kibana.alert.workflow_status": "open",
        "kibana.alert.reason": "process event with process mimikatz.exe",
        "kibana.alert.rule.parameters": { "threat": [{
            "framework": "MITRE ATT&CK",
            "tactic": { "id": "TA0006", "name": "Credential Access" },
            "technique": [{ "id": "T1003", "subtechnique": [{ "id": "T1003.001" }] }]
        }] },
        "host": { "name": "web-01", "ip": ["10.0.0.5", "fe80::1"] },
        "user.name": "alice",
        "destination": { "ip": "198.51.100.9", "domain": "evil.example", "port": 443 },
        "process": { "name": "mimikatz.exe", "executable": "C:\\t\\mimikatz.exe", "command_line": "mimikatz sekurlsa", "parent": { "name": "cmd.exe" } },
        "file": { "path": "C:\\t\\mimikatz.exe", "hash": { "sha256": "abc" } },
        "related.user": ["alice", "SYSTEM"]
    });
    let hit = json!({ "_id": "a1", "_index": ".alerts-security.alerts-default", "_source": alert });
    let event = elastic_security::normalize(&read(&hit));
    assert_eq!((event.class_uid, event.event_uid.as_str()), (2004, "a1"));
    // When what it matched happened; the poll goes by `@timestamp`.
    assert_eq!(iso(event.time), "2026-09-12T10:15:00.000Z");
    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("Critical", "open")
    );
    assert_eq!(event.message, "process event with process mimikatz.exe");
    assert_eq!(
        (event.rule_id.as_str(), event.rule_name.as_str()),
        ("rule-1", "Mimikatz")
    );
    assert_eq!(
        (event.mitre_tactics, event.mitre_techniques),
        (
            vec!["TA0006".to_owned()],
            vec!["T1003".to_owned(), "T1003.001".to_owned()]
        )
    );
    assert_eq!(
        (
            event.principal_user.as_str(),
            event.principal_host.as_str(),
            event.principal_ip.as_str()
        ),
        ("alice", "web-01", "10.0.0.5")
    );
    assert_eq!(
        (
            event.target_host.as_str(),
            event.target_ip.as_str(),
            event.target_port
        ),
        ("evil.example", "198.51.100.9", 443)
    );
    assert_eq!(
        (
            event.process_path.as_str(),
            event.parent_process_name.as_str()
        ),
        ("C:\\t\\mimikatz.exe", "cmd.exe")
    );
    assert_eq!(
        event.observables[..4],
        ["alice", "SYSTEM", "web-01", "10.0.0.5"]
    );
    assert_eq!(
        event.attributes.get("_index"),
        Some(&json!(".alerts-security.alerts-default"))
    );

    // The document alone, as a forwarder sends it, of an older rule's without a severity.
    let alone = json!({ "kibana": { "alert": { "uuid": "a2", "risk_score": 47, "rule": { "name": "Old" } } } });
    let event = elastic_security::normalize(&read(&alone));
    assert_eq!(
        (
            event.event_uid.as_str(),
            event.severity_name.as_str(),
            event.message.as_str()
        ),
        ("a2", "Medium", "Old")
    );
    assert!(elastic_security::is_recognized(&read(
        &json!({ "event": { "kind": "signal" } })
    )));
    assert!(!elastic_security::is_recognized(&read(
        &json!({ "event": { "kind": "event" }, "message": "x" })
    )));
}
