//! Microsoft Defender XDR's alerts and Microsoft Sentinel's incidents.

use crate::support::{attribute, iso, read, with};
use ou_security::connector_normalizers::{microsoft_defender_xdr, microsoft_sentinel};
use ou_security::normalized_event::StoredTimeRange;
use serde_json::{json, Value};

fn evidence(kind: &str, roles: Value, item: Value) -> Value {
    let kind = format!("#microsoft.graph.security.{kind}Evidence");
    with(json!({ "@odata.type": kind, "roles": roles }), item)
}

/// Microsoft's own example alert, with what its reference gives each kind of evidence.
fn defender_alert(changes: Value) -> Value {
    let image = |name: &str, folder: &str, hash: Value| json!({ "sha1": null, "sha256": hash, "fileName": name, "filePath": folder });
    with(
        json!({
            "@odata.type": "#microsoft.graph.security.alert",
            "id": "da637551227677560813_-961444813",
            "status": "new",
            "severity": "low",
            "detectorId": "e0da400f-affd-43ef-b1d5-afc2eb6f2756",
            "title": "Suspicious execution of hidden file",
            "description": "A hidden file has been launched.",
            "category": "DefenseEvasion",
            "mitreTechniques": ["T1564.001"],
            "createdDateTime": "2021-04-27T12:19:27.7211305Z",
            "firstActivityDateTime": "2021-04-26T07:45:50.116Z",
            "evidence": [
                evidence("device", json!(["compromised"]), json!({
                    "deviceDnsName": "yonif-lap3.middleeast.corp.microsoft.com",
                    "hostName": "yonif-lap3", "ipInterfaces": ["1.1.1.1"], "loggedOnUsers": []
                })),
                evidence("process", json!([]), json!({
                    "processCommandLine": "\"MsSense.exe\"",
                    "imageFile": image("MsSense.exe", "C:\\Program Files\\temp", json!("8963a19f")),
                    "parentProcessImageFile": image("services.exe", "C:\\Windows\\System32", json!(null)),
                    "userAccount": { "accountName": "SYSTEM", "domainName": "NT AUTHORITY", "userPrincipalName": null }
                })),
                evidence("registryKey", json!([]), json!({ "registryKey": "SYSTEM\\CONTROLSET001" }))
            ]
        }),
        changes,
    )
}

#[test]
fn a_defender_alert_names_the_host_the_user_and_the_process_of_its_evidence() {
    let event = microsoft_defender_xdr::normalize(&read(&defender_alert(json!({}))));

    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2004, "Detection Finding")
    );
    assert_eq!(event.event_uid, "da637551227677560813_-961444813");
    assert_eq!(iso(event.time), "2021-04-26T07:45:50.116Z");
    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("Low", "New")
    );
    assert_eq!(event.message, "Suspicious execution of hidden file");
    assert_eq!(event.rule_id, "e0da400f-affd-43ef-b1d5-afc2eb6f2756");
    assert_eq!(event.rule_name, event.message);
    assert_eq!(
        (event.mitre_tactics, event.mitre_techniques),
        (vec!["TA0005".into()], vec!["T1564.001".into()])
    );
    assert_eq!(
        event.principal_host,
        "yonif-lap3.middleeast.corp.microsoft.com"
    );
    assert_eq!(event.principal_user, "NT AUTHORITY\\SYSTEM");
    assert_eq!(event.principal_process, "\"MsSense.exe\"");
    assert_eq!(event.process_path, "C:\\Program Files\\temp\\MsSense.exe");
    assert_eq!(event.parent_process_name, "services.exe");
    assert_eq!(
        event.parent_process_path,
        "C:\\Windows\\System32\\services.exe"
    );
    assert_eq!(
        event.observables,
        [
            "yonif-lap3.middleeast.corp.microsoft.com",
            "yonif-lap3",
            "1.1.1.1",
            "MsSense.exe",
            "8963a19f",
            "services.exe",
            "NT AUTHORITY\\SYSTEM"
        ]
    );
    assert_eq!(
        event.attributes.get("evidence.0.hostName"),
        Some(&json!("yonif-lap3"))
    );
}

#[test]
fn a_defender_alert_tells_who_acted_from_what_was_acted_on_by_their_roles() {
    let ip = |address: &str, roles: Value| evidence("ip", roles, json!({ "ipAddress": address }));
    let user =
        |account: Value, roles: Value| evidence("user", roles, json!({ "userAccount": account }));
    let event = microsoft_defender_xdr::normalize(&read(&defender_alert(json!({
        "severity": "high",
        "status": "inProgress",
        "category": "SuspiciousActivity",
        "categories": ["InitialAccess", "CredentialAccess", "SuspiciousActivity"],
        "mitreTechniques": ["t1110", " T1110 ", "T1078.004"],
        "evidence": [
            // Not first, and still who acted: its role says so.
            ip("10.0.0.5", json!(["destination"])),
            ip("203.0.113.7", json!(["Attacker", "source"])),
            user(json!({ "accountName": "bob", "domainName": "CONTOSO", "displayName": "Bob" }), json!(["added"])),
            user(json!({ "accountName": "alice", "domainName": "CONTOSO", "userPrincipalName": "alice@contoso.com" }), json!(["compromised"])),
            evidence("url", json!(["contextual"]), json!({ "url": "https://phish.example.net/login" })),
            evidence("mailbox", json!(["compromised"]), json!({ "primaryAddress": "alice.mailbox@contoso.com", "upn": "alice@contoso.com", "userAccount": null })),
        ]
    }))));

    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("High", "In Progress")
    );
    assert_eq!(
        (event.principal_ip.as_str(), event.target_ip.as_str()),
        ("203.0.113.7", "10.0.0.5")
    );
    assert_eq!(
        (event.principal_user.as_str(), event.target_user.as_str()),
        ("alice@contoso.com", "CONTOSO\\bob")
    );
    assert_eq!(event.target_resource, "https://phish.example.net/login");
    // A category that is no tactic is none.
    assert_eq!(event.mitre_tactics, ["TA0001", "TA0006"]);
    assert_eq!(event.mitre_techniques, ["T1110", "T1078.004"]);
}

#[test]
fn only_an_alert_is_read_as_one_of_defender_s() {
    let is_recognized = |record: Value| microsoft_defender_xdr::is_recognized(&read(&record));
    assert!(is_recognized(defender_alert(json!({}))));
    let created = "2026-05-05T08:30:00Z";
    assert!(is_recognized(
        json!({ "id": "abc", "createdDateTime": created, "serviceSource": "x" })
    ));
    for other in [
        json!({}),
        json!({ "title": "no id", "createdDateTime": created }),
        json!({ "id": "abc", "name": "an incident, not an alert" }),
    ] {
        assert!(!is_recognized(other.clone()), "{other}");
    }
}

fn incident(properties: Value) -> Value {
    json!({
        "id": "/subscriptions/s/resourceGroups/g/providers/Microsoft.SecurityInsights/Incidents/73e01a99-5cd7-4139-a149-9f2736ff2ab5/",
        "name": "73e01a99-5cd7-4139-a149-9f2736ff2ab5",
        "type": "Microsoft.SecurityInsights/Incidents",
        "properties": with(json!({
            "title": "Brute force against Azure Portal",
            "severity": "High",
            "status": "New",
            "createdTimeUtc": "2026-09-12T10:00:00Z",
            "lastModifiedTimeUtc": "2026-09-13T10:00:00Z",
            "firstActivityTimeUtc": "2026-09-11T22:00:00Z",
            "incidentNumber": 3177,
            "incidentUrl": "https://portal.azure.com/#asset/incident",
            "labels": [{ "labelName": "vip" }, "ad-hoc", {}],
            "owner": { "userPrincipalName": "ana@contoso.com", "email": "ana@contoso.com", "objectId": "o-1" },
            "relatedAnalyticRuleIds": ["/subscriptions/s/providers/Microsoft.SecurityInsights/alertRules/fab3d2d4//"],
            "additionalData": { "tactics": ["InitialAccess", "PreAttack", "ImpairProcessControl", "InitialAccess"] }
        }), properties)
    })
}

#[test]
fn a_sentinel_incident_is_an_incident_finding_at_the_time_it_was_created() {
    let event = microsoft_sentinel::normalize(&read(&incident(json!({}))));

    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2005, "Incident Finding")
    );
    assert_eq!(event.event_uid, "73e01a99-5cd7-4139-a149-9f2736ff2ab5");
    assert_eq!(iso(event.time), "2026-09-12T10:00:00.000Z");
    assert_eq!(event.stored_time_range, StoredTimeRange::Undefined);
    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("High", "New")
    );
    assert_eq!(
        (event.rule_id.as_str(), event.rule_name.as_str()),
        ("fab3d2d4", "Brute force against Azure Portal")
    );
    // One the matrix does not have keeps its name.
    assert_eq!(event.mitre_tactics, ["TA0001", "PreAttack", "TA0106"]);
    assert_eq!(event.principal_user, "ana@contoso.com");
    assert_eq!(
        event.target_resource,
        "https://portal.azure.com/#asset/incident"
    );
    assert_eq!(
        event.observables,
        ["ana@contoso.com", "o-1", "vip", "ad-hoc"]
    );
    assert_eq!(attribute(&event, "properties.incidentNumber"), Some("3177"));

    // Without its title, its number; without its creation, a time that moves and says nothing of
    // when a copy was stored.
    let moved = microsoft_sentinel::normalize(&read(&incident(json!({
        "title": "", "createdTimeUtc": null
    }))));
    assert_eq!(moved.message, "Microsoft Sentinel incident 3177");
    assert_eq!(iso(moved.time), "2026-09-13T10:00:00.000Z");
    assert_eq!(moved.stored_time_range, StoredTimeRange::Anywhere);

    let is_recognized = |record: Value| microsoft_sentinel::is_recognized(&read(&record));
    assert!(is_recognized(incident(json!({}))));
    assert!(is_recognized(
        json!({ "properties": { "createdTimeUtc": "2026-09-12T10:00:00Z", "incidentNumber": 1 } })
    ));
    assert!(!is_recognized(
        json!({ "error": { "code": "AuthorizationFailed" } })
    ));
    assert!(!is_recognized(
        json!({ "properties": { "title": "no creation time" } })
    ));
}
