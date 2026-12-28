//! Microsoft Defender XDR's alerts, Sentinel's incidents, and Entra ID's and Microsoft 365's own
//! records.

use crate::support::{attribute, iso, read, with};
use ou_security::connector_normalizers::microsoft_365_audit::{
    read_client_ip, read_creation_time, read_record,
};
use ou_security::connector_normalizers::microsoft_entra_id::{self as entra, EntraLog};
use ou_security::connector_normalizers::{microsoft_defender_xdr, microsoft_sentinel};
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use ou_security::record_reading::SecurityRecordReading;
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

fn sign_in(changes: Value) -> Value {
    with(
        json!({
            "id": "66ea54eb", "createdDateTime": "2026-10-30T09:57:40Z",
            "userDisplayName": "Alice Example", "userPrincipalName": "alice@contoso.example",
            "appDisplayName": "Azure Portal", "ipAddress": "203.0.113.7",
            "riskLevelAggregated": "none", "riskLevelDuringSignIn": "none",
            "status": { "errorCode": 0, "failureReason": "", "additionalDetails": null },
            "deviceDetail": { "displayName": "LAPTOP-1" },
            "location": { "city": "Seattle", "countryOrRegion": "US" }
        }),
        changes,
    )
}

fn event_of(reading: SecurityRecordReading) -> NormalizedEvent {
    reading.into_event(entra::VENDOR_NAME, entra::PRODUCT_NAME, &read(&json!({})))
}

#[test]
fn an_entra_sign_in_says_how_it_ended_and_at_what_risk() {
    let event = event_of(entra::read_sign_in(
        &read(&sign_in(json!({}))),
        EntraLog::SignInLogs,
    ));
    assert_eq!(
        (event.class_uid, event.activity_name.as_str()),
        (3002, "Logon")
    );
    assert_eq!(event.event_uid, "entra:signin:66ea54eb");
    assert_eq!(
        event.message,
        "alice@contoso.example signed in to Azure Portal from 203.0.113.7 in Seattle, US"
    );
    assert_eq!(
        (event.principal_host.as_str(), event.principal_ip.as_str()),
        ("LAPTOP-1", "203.0.113.7")
    );
    assert_eq!(
        event.observables,
        ["alice@contoso.example", "LAPTOP-1", "203.0.113.7"]
    );
    assert_eq!(attribute(&event, "entra.log"), Some("SignInLogs"));
    assert_eq!(attribute(&event, "location.city"), Some("Seattle"));

    let place = "to Azure Portal from 203.0.113.7 in Seattle, US";
    let wrong = json!({ "errorCode": 50126, "failureReason": "Invalid username or password." });
    for (changes, outcome, severity, message) in [
        (
            json!({ "status": wrong }),
            "Failure",
            "Low",
            format!("Failed sign-in for alice@contoso.example {place}: Invalid username or password. (50126)"),
        ),
        // A second factor asked for is a step, not a guessed password.
        (
            json!({ "status": { "errorCode": "50074" } }),
            "Interrupted",
            "Informational",
            format!("alice@contoso.example's sign-in {place} needs another step (50074)"),
        ),
        (
            json!({ "riskLevelDuringSignIn": "High" }),
            "Success",
            "High",
            format!("High-risk sign-in: alice@contoso.example signed in {place}"),
        ),
        (
            json!({ "status": wrong, "riskLevelAggregated": "medium" }),
            "Failure",
            "Medium",
            format!("Medium-risk failed sign-in for alice@contoso.example {place}: Invalid username or password. (50126)"),
        ),
    ] {
        let reading = entra::read_sign_in(&read(&sign_in(changes)), EntraLog::SignInLogs);
        assert_eq!((reading.status_name.as_str(), reading.severity.as_str()), (outcome, severity));
        assert_eq!(reading.message, message);
    }

    // Apps sign in for people all day: only what failed of it is kept.
    let background = EntraLog::NonInteractiveUserSignInLogs;
    assert_eq!(
        entra::read_background_sign_in(&read(&sign_in(json!({}))), background),
        None
    );
    let failed = sign_in(json!({ "status": wrong, "servicePrincipalName": "backup-job" }));
    let kept = entra::read_background_sign_in(&read(&failed), EntraLog::ServicePrincipalSignInLogs);
    assert_eq!(
        kept.map(|kept| kept.principal_user).as_deref(),
        Some("backup-job")
    );
}

#[test]
fn an_entra_directory_change_names_who_gave_which_role_to_whom() {
    let audit = |changes: Value| {
        let record = with(
            json!({
                "id": "Directory_1", "category": "RoleManagement", "result": "success",
                "activityDisplayName": "Add member to role", "activityDateTime": "2026-10-30T09:55:00Z",
                "initiatedBy": { "user": { "userPrincipalName": "alice@contoso.example", "ipAddress": "203.0.113.7" }, "app": null },
                "targetResources": [{
                    "type": "User", "userPrincipalName": "mallory@contoso.example",
                    "modifiedProperties": [{ "displayName": "Role.DisplayName", "newValue": "\"Global Administrator\"" }]
                }]
            }),
            changes,
        );
        event_of(entra::read_directory_audit(&read(&record)))
    };
    let event = audit(json!({}));
    assert_eq!(
        (event.class_uid, event.severity_name.as_str()),
        (3005, "Medium")
    );
    assert_eq!(event.event_uid, "entra:audit:Directory_1");
    assert_eq!(event.message, "alice@contoso.example: Add member to role (Global Administrator → mallory@contoso.example)");
    assert_eq!(
        (event.target_user.as_str(), event.target_resource.as_str()),
        ("mallory@contoso.example", "Global Administrator")
    );

    let consent = audit(json!({
        "category": "ApplicationManagement", "activityDisplayName": "Consent to application",
        "result": "failure", "resultReason": "Denied by policy",
        "initiatedBy": { "app": { "displayName": "Sync" } },
        "targetResources": [{ "displayName": "Mail Exporter Pro", "type": "ServicePrincipal" }]
    }));
    assert_eq!(
        (
            consent.class_uid,
            consent.status_name.as_str(),
            consent.severity_name.as_str()
        ),
        (3004, "Failure", "Low")
    );
    assert_eq!(
        consent.message,
        "Sync: Consent to application (Mail Exporter Pro) - Denied by policy"
    );
}

#[test]
fn an_entra_risk_is_one_until_it_is_dismissed_and_each_change_of_a_user_s_is_its_own() {
    let risk = |log, changes: Value| {
        let record = with(
            json!({
                "id": "6a1b", "riskEventType": "anonymizedIPAddress", "riskState": "atRisk", "riskLevel": "high",
                "ipAddress": "203.0.113.99", "detectedDateTime": "2026-10-30T09:51:00Z",
                "userPrincipalName": "alice@contoso.example"
            }),
            changes,
        );
        entra::read_risk(&read(&record), log)
    };
    let found = risk(EntraLog::UserRiskEvents, json!({})).unwrap_or_default();
    assert_eq!((found.class_uid, found.severity.as_str()), (2004, "High"));
    assert_eq!(
        found.message,
        "Microsoft Entra ID Protection: Anonymous IP address for alice@contoso.example (high risk)"
    );
    assert_eq!(
        (found.event_uid.as_str(), found.rule_id.as_str()),
        ("entra:risk:6a1b", "anonymizedIPAddress")
    );
    for state in ["dismissed", "remediated", "confirmedSafe"] {
        assert_eq!(
            risk(EntraLog::UserRiskEvents, json!({ "riskState": state })),
            None
        );
    }

    let changed = json!({
        "detectedDateTime": null, "riskLastUpdatedDateTime": "2026-10-30T10:00:00Z",
        "riskState": "confirmedCompromised"
    });
    let user = risk(EntraLog::RiskyUsers, changed).unwrap_or_default();
    assert_eq!(
        (user.rule_name.as_str(), user.severity.as_str()),
        ("User confirmed compromised", "Critical")
    );
    assert_eq!(user.event_uid, "entra:risk:6a1b:2026-10-30T10:00:00.000Z");
    // A copy stored when the id did not say when is still found.
    assert_eq!(user.event_uid_aliases, ["entra:risk:6a1b"]);
}

/// A record of the Microsoft 365 audit log, read as of `Audit.Exchange`.
fn audit_record(record: Value) -> Option<SecurityRecordReading> {
    let common = json!({
        "Id": "r-1", "CreationTime": "2026-10-30T10:00:00", "UserId": "alice@contoso.example",
        "ClientIP": "203.0.113.7:51234"
    });
    read_record(&read(&with(common, record)), "Audit.Exchange")
}

#[test]
fn a_rule_or_a_mailbox_that_sends_mail_on_is_told_however_it_was_set() {
    let named = |values: &[(&str, &str)]| -> Value {
        values
            .iter()
            .map(|(name, value)| json!({ "Name": name, "Value": value }))
            .collect()
    };
    let rule = audit_record(json!({
        "RecordType": 1, "Operation": "New-InboxRule", "ObjectId": "alice\\fwd",
        "Parameters": named(&[("Name", "fwd"), ("ForwardTo", "thief@evil.example")])
    }))
    .unwrap_or_default();
    assert_eq!((rule.class_uid, rule.severity.as_str()), (6003, "Medium"));
    assert_eq!(rule.message, "alice@contoso.example ran New-InboxRule on alice\\fwd in Exchange, sending mail on to thief@evil.example");
    assert_eq!(
        rule.attributes.get("microsoft365.forwardsMail"),
        Some(&json!("true"))
    );
    assert_eq!(
        rule.attributes.get("Parameters.ForwardTo"),
        Some(&json!("thief@evil.example"))
    );
    assert_eq!(
        (rule.event_uid.as_str(), rule.principal_ip.as_str()),
        ("m365:r-1", "203.0.113.7")
    );
    assert_eq!(
        rule.time.map(iso).as_deref(),
        Some("2026-10-30T10:00:00.000Z")
    );

    let forwards = |record: Value| {
        audit_record(record)
            .map(|reading| reading.attributes.contains_key("microsoft365.forwardsMail"))
    };
    // Outlook writes its rule's actions, in a list of its own.
    let outlook = json!({
        "RecordType": 2, "Operation": "UpdateInboxRules",
        "OperationProperties": named(&[("RuleActions", "[{\"ActionType\":\"RedirectToRecipientsAction\"}]")])
    });
    assert_eq!(forwards(outlook), Some(true));
    // Clearing the address sends it empty.
    let cleared = json!({
        "RecordType": 1, "Operation": "Set-Mailbox", "Parameters": named(&[("ForwardingSmtpAddress", "$null")])
    });
    assert_eq!(forwards(cleared), Some(false));
    // Exchange's own housekeeping is left out, unless it forwards mail.
    let own = json!({ "RecordType": 1, "Operation": "Set-Mailbox", "UserType": 4 });
    assert_eq!(forwards(own), None);

    let grant = audit_record(json!({
        "RecordType": 1, "Operation": "Add-MailboxPermission", "ObjectId": "ceo", "ResultStatus": "False",
        "Parameters": named(&[("User", "mallory")])
    }))
    .unwrap_or_default();
    assert_eq!(
        (
            grant.class_uid,
            grant.activity_name.as_str(),
            grant.status_name.as_str()
        ),
        (3005, "Assign Privileges", "Failure")
    );
    assert_eq!(
        grant.message,
        "alice@contoso.example ran Add-MailboxPermission on ceo in Exchange, for mallory (failed)"
    );
}

#[test]
fn what_a_security_team_acts_on_is_read_of_microsoft_365_and_nothing_else() {
    let message = |record: Value| audit_record(record).map(|reading| reading.message);
    for (record, said) in [
        (
            json!({ "RecordType": 2, "Operation": "SendAs", "SendAsUserSmtp": "ceo@contoso.example", "Item": { "Subject": "Invoice" } }),
            "alice@contoso.example sent mail as ceo@contoso.example",
        ),
        (
            json!({ "RecordType": 14, "Operation": "AnonymousLinkCreated", "SourceFileName": "plans.docx", "Workload": "OneDrive" }),
            "alice@contoso.example made a link anyone can open to plans.docx in OneDrive",
        ),
        (
            json!({ "RecordType": 14, "Operation": "SharingSet", "SourceFileName": "plans.docx", "TargetUserOrGroupName": "eve@evil.example", "TargetUserOrGroupType": "Guest" }),
            "alice@contoso.example shared plans.docx in SharePoint with guest eve@evil.example",
        ),
        (
            json!({ "RecordType": 4, "Operation": "SiteCollectionAdminAdded", "SiteUrl": "https://contoso.sharepoint.com/hr", "TargetUserOrGroupName": "mallory" }),
            "alice@contoso.example made mallory a site collection administrator of https://contoso.sharepoint.com/hr",
        ),
        (
            json!({ "RecordType": 28, "Operation": "TIMailData", "Verdict": "Phish", "P1Sender": "x@evil.example", "Recipients": ["a@contoso.example", "b@contoso.example"] }),
            "Microsoft Defender for Office 365: phishing mail from x@evil.example to a@contoso.example and 1 more",
        ),
        (
            json!({ "RecordType": 40, "Operation": "AlertTriggered", "Name": "Elevation of Exchange admin privilege", "Severity": "Low" }),
            "Microsoft 365 alert: Elevation of Exchange admin privilege",
        ),
        (
            json!({ "RecordType": 25, "Operation": "AppInstalled", "AddOnName": "Exporter", "TeamName": "Finance" }),
            "alice@contoso.example added Exporter to the Finance team",
        ),
    ] {
        assert_eq!(message(record).as_deref(), Some(said));
    }
    for other in [
        json!({ "RecordType": 2, "Operation": "MailItemsAccessed" }),
        json!({ "RecordType": 4, "Operation": "FileAccessed" }),
        json!({ "RecordType": 28, "Operation": "TIMailData", "Verdict": "Spam" }),
        json!({ "RecordType": 40, "Operation": "AlertEntityGenerated" }),
        json!({ "RecordType": 1, "Operation": "" }),
        json!({ "Operation": "AppInstalled" }),
    ] {
        assert_eq!(message(other.clone()), None, "{other}");
    }
}

#[test]
fn microsoft_365_writes_addresses_and_times_its_own_way() {
    for (written, address) in [
        ("203.0.113.7", "203.0.113.7"),
        ("203.0.113.7:51234", "203.0.113.7"),
        ("[2001:db8::7]:443", "2001:db8::7"),
        ("2001:db8::7", "2001:db8::7"),
        ("::ffff:203.0.113.7", "203.0.113.7"),
        ("<null>", ""),
    ] {
        assert_eq!(read_client_ip(written), address, "{written}");
    }
    for (written, time) in [
        ("2026-10-30T10:00:00", "2026-10-30T10:00:00.000Z"),
        ("2026-10-30T10:00:00Z", "2026-10-30T10:00:00.000Z"),
        ("2026-10-30T10:00:00+02:00", "2026-10-30T08:00:00.000Z"),
    ] {
        assert_eq!(read_creation_time(written).map(iso).as_deref(), Some(time));
    }
}

#[test]
fn entra_id_covers_risk_titles_audit_categories_and_record_predicates() {
    // Every Identity Protection risk title + unknown fallback + RiskyUsers confirmed vs atRisk
    for kind in [
        "anonymizedIPAddress",
        "unlikelyTravel",
        "maliciousIPAddress",
        "unfamiliarFeatures",
        "malwareInfectedIPAddress",
        "suspiciousIPAddress",
        "leakedCredentials",
        "investigationsThreatIntelligence",
        "generic",
        "adminConfirmedUserCompromised",
        "passwordSpray",
        "impossibleTravel",
        "newCountry",
        "mcasSuspiciousInboxManipulationRules",
        "suspiciousInboxForwarding",
        "anomalousToken",
        "tokenIssuerAnomaly",
        "suspiciousBrowser",
        "riskyIPAddress",
        "attackerinTheMiddle",
        "suspiciousAPITraffic",
        "customUnknownRisk",
    ] {
        let risk = read(&json!({
            "id": format!("r-{kind}"),
            "riskEventType": kind,
            "riskState": "atRisk",
            "riskLevel": "low",
            "userPrincipalName": "alice@corp.example",
            "detectedDateTime": "2026-02-01T10:00:00Z"
        }));
        assert!(entra::is_risk_detection(&risk));
        let reading = entra::read_risk(&risk, EntraLog::UserRiskEvents);
        assert!(reading.is_some(), "risk {kind}");
    }
    let risky_user = read(&json!({
        "id": "u-1",
        "riskState": "atRisk",
        "riskLevel": "",
        "userDisplayName": "Alice",
        "riskLastUpdatedDateTime": "2026-02-01T10:00:00Z"
    }));
    assert!(entra::read_risk(&risky_user, EntraLog::RiskyUsers).is_some());

    // Directory audit categories (GroupManagement, RoleManagement, UserManagement, Entity) & custom status capitalization
    for (cat, status) in [
        ("UserManagement", "success"),
        ("GroupManagement", "failure"),
        ("RoleManagement", "pending"),
        ("ApplicationManagement", "timeout"),
    ] {
        let audit = read(&json!({
            "id": format!("a-{cat}"),
            "category": cat,
            "activityDisplayName": "Add member to role",
            "activityDateTime": "2026-02-01T10:00:00Z",
            "result": status,
            "resultReason": "denied",
            "targetResources": [
                { "type": "Role", "displayName": "Global Administrator" },
                { "type": "Other", "displayName": "App1" }
            ]
        }));
        assert!(entra::is_directory_audit(&audit));
        let reading = entra::read_directory_audit(&audit);
        assert!(reading.message.contains("Add member to role"));
    }

    // Sign-in predicates and read_sign_in_error_code with string code & non-finite
    let si = read(&json!({
        "createdDateTime": "2026-02-01T10:00:00Z",
        "userPrincipalName": "alice@corp.example",
        "status": { "errorCode": "50126" }
    }));
    assert!(entra::is_sign_in(&si));
    assert_eq!(entra::read_sign_in_error_code(&si), 50126);
    assert!(entra::read_background_sign_in(&si, EntraLog::NonInteractiveUserSignInLogs).is_some());
    let ok_si = read(&json!({
        "createdDateTime": "2026-02-01T10:00:00Z",
        "servicePrincipalName": "sp-1",
        "status": { "errorCode": "not-a-num" }
    }));
    assert_eq!(entra::read_sign_in_error_code(&ok_si), 0);

    // Microsoft 365 SharePoint site administration events (SiteCollectionAdminAdded/Removed, SharingPolicyChanged).
    for (op, expected_activity, expected_snippet, expected_severity) in [
        (
            "SiteCollectionAdminAdded",
            "Assign Privileges",
            "made bob@contoso.example a site collection administrator of https://contoso.sharepoint.com/sites/eng",
            "Low",
        ),
        (
            "SiteCollectionAdminRemoved",
            "Revoke Privileges",
            "removed bob@contoso.example as a site collection administrator of https://contoso.sharepoint.com/sites/eng",
            "Informational",
        ),
        (
            "SharingPolicyChanged",
            "SharingPolicyChanged",
            "changed the sharing policy of https://contoso.sharepoint.com/sites/eng",
            "Low",
        ),
    ] {
        let m365 = read(&json!({
            "Id": format!("m365-{op}"),
            "RecordType": 4,
            "CreationTime": "2026-10-30T10:00:00",
            "Operation": op,
            "UserId": "alice@contoso.example",
            "SiteUrl": "https://contoso.sharepoint.com/sites/eng",
            "TargetUserOrGroupName": "bob@contoso.example"
        }));
        let reading = read_record(&m365, "Audit.SharePoint");
        assert!(reading.is_some(), "op {op}");
        if let Some(reading) = reading {
            assert_eq!(reading.activity_name, expected_activity);
            assert_eq!(reading.severity.as_str(), expected_severity);
            assert!(
                reading.message.contains(expected_snippet),
                "{}",
                reading.message
            );
        }
    }
}
