//! AWS Security Hub's findings.

use crate::support::{attribute, iso, read, with, without};
use ou_security::connector_normalizers::aws_security_hub::{self, is_recognized};
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde_json::{json, Value};

const GUARDDUTY_ID: &str = "arn:aws:guardduty:us-east-1:193043430472:detector/d4b040365221be2b54a6264dc9a4bc64/finding/46ba0ac2845071e23ccdeb2ae03bfdea";
const INSTANCE: &str = "arn:aws:ec2:us-east-1:193043430472:instance/i-0c10c2c7863d1a356";

/// GuardDuty's reference finding, as Security Hub holds it.
fn guardduty() -> Value {
    let title =
        "199.241.229.197 is performing SSH brute force attacks against i-0c10c2c7863d1a356.";
    json!({
        "SchemaVersion": "2018-10-08",
        "Id": GUARDDUTY_ID,
        "ProductArn": "arn:aws:securityhub:us-east-1:product/aws/guardduty",
        "GeneratorId": "arn:aws:guardduty:us-east-1:193043430472:detector/d4b040365221be2b54a6264dc9a4bc64",
        "AwsAccountId": "193043430472",
        "Types": ["TTPs/Initial Access/UnauthorizedAccess:EC2-SSHBruteForce"],
        "FirstObservedAt": "2020-08-22T09:15:57Z",
        "LastObservedAt": "2020-09-30T11:56:49Z",
        "CreatedAt": "2020-08-22T09:34:34.146Z",
        "UpdatedAt": "2020-09-30T12:14:00.206Z",
        "Severity": { "Product": 2, "Label": "MEDIUM", "Normalized": 40 },
        "Title": title,
        "Description": format!("{title} Brute force attacks are used to gain unauthorized access."),
        "ProductFields": { "aws/guardduty/service/action/actionType": "NETWORK_CONNECTION" },
        "Resources": [{
            "Type": "AwsEc2Instance", "Id": INSTANCE, "Tags": { "Name": "kubectl" },
            "Details": { "AwsEc2Instance": { "IpV4Addresses": ["18.234.130.16", "172.31.43.6"] } }
        }],
        "WorkflowState": "NEW",
        "Workflow": { "Status": "NEW" },
        "RecordState": "ACTIVE"
    })
}

/// A control's finding about the account itself.
fn control() -> Value {
    json!({
        "Id": "arn:aws:securityhub:eu-central-1:123456789012:security-control/iam.9/finding/ab6d6a26-a156-48f0-9403-115983e5a956",
        "ProductArn": "arn:aws:securityhub:eu-central-1::product/aws/securityhub",
        "GeneratorId": "security-control/IAM.9",
        "AwsAccountId": "123456789012",
        "Types": ["Software and Configuration Checks/Industry and Regulatory Standards"],
        "CreatedAt": "2026-09-10T02:11:09.501Z",
        "Severity": { "Label": "CRITICAL", "Normalized": 90 },
        "Title": "IAM.9 MFA should be enabled for the root user",
        "Resources": [{ "Type": "AwsAccount", "Id": "AWS::::Account:123456789012" }],
        "Compliance": { "Status": "FAILED", "SecurityControlId": "IAM.9" },
        "Workflow": { "Status": "NOTIFIED" }
    })
}

/// A partner's finding that says who talked to whom, with what.
fn partner() -> Value {
    json!({
        "Id": "us-west-2/111111111111/98aebb2207407c87f51e89943f12b1ef",
        "GeneratorId": "acme-vpn-anomaly-rule-7",
        "AwsAccountId": "111111111111",
        "Types": [
            "TTPs/Command and Control/Beaconing", "TTPs/Exfiltration",
            "Unusual Behaviors/Network Flow", "TTPs/Command and Control/Beaconing"
        ],
        "CreatedAt": "2026-09-12T13:22:13.933Z",
        "Severity": { "Label": "HIGH", "Normalized": 70 },
        "Title": "Outbound beaconing to a known C2 host",
        "Resources": [
            { "Type": "AwsEc2Instance", "Id": "arn:aws:ec2:us-west-2:111111111111:instance/i-0abcdef1234567890" },
            {
                "Type": "AwsIamAccessKey", "Id": "AKIAI44QH8DHBEXAMPLE",
                "Details": { "AwsIamAccessKey": { "PrincipalName": "svc-deploy", "UserName": "svc-deploy" } }
            }
        ],
        "Network": {
            "SourceIpV4": "172.31.43.6", "SourceDomain": "ip-172-31-43-6.internal",
            "DestinationIpV4": "203.0.113.5", "DestinationPort": 443, "DestinationDomain": "beacon.example.net"
        },
        "Process": { "Name": "curl", "Path": "/usr/bin/curl", "Pid": 4242 },
        "Malware": [{ "Name": "Stringler", "Path": "/usr/sbin/stringler" }, { "Path": "/tmp/dropper" }],
        "ThreatIntelIndicators": [
            { "Category": "BACKDOOR", "Type": "IPV4_ADDRESS", "Value": "203.0.113.5" },
            { "Type": "DOMAIN", "Value": "beacon.example.net" }
        ],
        "UserDefinedFields": { "reviewedByCio": "true" },
        "Workflow": { "Status": "NEW" }
    })
}

fn event(finding: &Value) -> NormalizedEvent {
    aws_security_hub::normalize(&read(finding))
}

#[test]
fn a_products_finding_is_a_detection_about_its_resource() {
    let event = event(&guardduty());
    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2004, "Detection Finding")
    );
    assert_eq!(
        (event.category_uid, event.category_name.as_str()),
        (2, "Findings")
    );
    assert_eq!(event.activity_name, "Create");
    assert_eq!(iso(event.time), "2020-08-22T09:34:34.146Z");
    assert_eq!(event.stored_time_range, StoredTimeRange::Undefined);
    assert_eq!(event.event_uid, GUARDDUTY_ID);
    assert_eq!(
        (event.severity_id, event.severity_name.as_str()),
        (3, "Medium")
    );
    assert_eq!(event.status_name, "NEW");
    assert_eq!(
        event.message,
        "199.241.229.197 is performing SSH brute force attacks against i-0c10c2c7863d1a356."
    );
    assert_eq!(event.rule_name, event.message);
    assert_eq!(
        event.rule_id,
        "arn:aws:guardduty:us-east-1:193043430472:detector/d4b040365221be2b54a6264dc9a4bc64"
    );
    assert_eq!(event.mitre_tactics, ["TA0001"]);
    assert_eq!(
        event.mitre_techniques,
        ["UnauthorizedAccess:EC2-SSHBruteForce"]
    );
    assert_eq!(
        (event.target_resource.as_str(), event.target_host.as_str()),
        (INSTANCE, "i-0c10c2c7863d1a356")
    );
    assert_eq!(
        (
            event.principal_user.as_str(),
            event.principal_ip.as_str(),
            event.target_ip.as_str(),
            event.target_port
        ),
        ("", "", "", 0)
    );
    assert_eq!(
        event.observables,
        ["i-0c10c2c7863d1a356", INSTANCE, "193043430472"]
    );
    for (key, value) in [
        ("Severity.Normalized", "40"),
        (
            "Types",
            "TTPs/Initial Access/UnauthorizedAccess:EC2-SSHBruteForce",
        ),
        ("Resources.0.Tags.Name", "kubectl"),
        (
            "Resources.0.Details.AwsEc2Instance.IpV4Addresses",
            "18.234.130.16,172.31.43.6",
        ),
        (
            "ProductFields.aws/guardduty/service/action/actionType",
            "NETWORK_CONNECTION",
        ),
        ("FirstObservedAt", "2020-08-22T09:15:57Z"),
        ("RecordState", "ACTIVE"),
    ] {
        assert_eq!(attribute(&event, key), Some(value), "{key}");
    }
}

#[test]
fn a_controls_finding_is_one_of_compliance() {
    let event = event(&control());
    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (2003, "Compliance Finding")
    );
    assert_eq!(
        (event.severity_name.as_str(), event.status_name.as_str()),
        ("Critical", "NOTIFIED")
    );
    assert_eq!(
        (event.rule_id.as_str(), event.rule_name.as_str()),
        (
            "security-control/IAM.9",
            "IAM.9 MFA should be enabled for the root user"
        )
    );
    assert!(event.mitre_tactics.is_empty() && event.mitre_techniques.is_empty());
    assert_eq!(
        event.observables,
        ["AWS::::Account:123456789012", "123456789012"]
    );
    assert_eq!(
        attribute(&event, "Compliance.SecurityControlId"),
        Some("IAM.9")
    );
    // An empty Compliance is no control's.
    assert_eq!(
        self::event(&with(guardduty(), json!({ "Compliance": {} }))).class_uid,
        2004
    );
}

#[test]
fn a_partners_finding_says_who_what_and_where_it_went() {
    let event = event(&partner());
    assert_eq!(
        (event.principal_user.as_str(), event.principal_ip.as_str()),
        ("svc-deploy", "172.31.43.6")
    );
    assert_eq!(
        (
            event.principal_process.as_str(),
            event.process_name.as_str(),
            event.process_path.as_str()
        ),
        ("curl", "curl", "/usr/bin/curl")
    );
    assert_eq!(
        (
            event.target_host.as_str(),
            event.target_ip.as_str(),
            event.target_port
        ),
        ("i-0abcdef1234567890", "203.0.113.5", 443)
    );
    assert_eq!(event.mitre_tactics, ["TA0011", "TA0010"]);
    assert_eq!(event.mitre_techniques, ["Beaconing"]);
    assert_eq!(
        event.observables,
        [
            "svc-deploy",
            "i-0abcdef1234567890",
            "172.31.43.6",
            "203.0.113.5",
            "ip-172-31-43-6.internal",
            "beacon.example.net",
            "arn:aws:ec2:us-west-2:111111111111:instance/i-0abcdef1234567890",
            "AKIAI44QH8DHBEXAMPLE",
            "111111111111",
            "curl",
            "Stringler",
            "/tmp/dropper",
        ]
    );
    assert_eq!(
        attribute(&event, "UserDefinedFields.reviewedByCio"),
        Some("true")
    );
    let over_ipv6 = with(
        partner(),
        json!({ "Network": {
        "SourceIpV6": "2001:db8::1", "DestinationIpV6": "2001:db8::2", "DestinationPort": "8443"
    } }),
    );
    let event = self::event(&over_ipv6);
    assert_eq!(
        (
            event.principal_ip.as_str(),
            event.target_ip.as_str(),
            event.target_port
        ),
        ("2001:db8::1", "2001:db8::2", 8443)
    );
}

#[test]
fn a_tactic_is_attacks_own_by_its_id_and_any_other_word_as_it_came() {
    for (name, id) in [
        ("Initial Access", "TA0001"),
        ("Execution", "TA0002"),
        ("Persistence", "TA0003"),
        ("Privilege Escalation", "TA0004"),
        ("Defense Evasion", "TA0005"),
        ("Stealth", "TA0005"),
        ("Defense Impairment", "TA0112"),
        ("Credential Access", "TA0006"),
        ("Discovery", "TA0007"),
        ("Lateral Movement", "TA0008"),
        ("Collection", "TA0009"),
        ("Command and Control", "TA0011"),
        ("Exfiltration", "TA0010"),
        ("Impact", "TA0040"),
        ("Reconnaissance", "TA0043"),
        ("Resource Development", "TA0042"),
        ("constructor", "constructor"),
    ] {
        let named = event(&with(
            guardduty(),
            json!({ "Types": [format!("TTPs/{name}/Something")] }),
        ));
        assert_eq!(named.mitre_tactics, [id], "{name}");
    }
    let odd = event(&with(
        guardduty(),
        json!({ "Types": ["TTPs/Made Up Tactic", "TTPs", "Effects/Data Exposure"] }),
    ));
    assert_eq!(odd.mitre_tactics, ["Made Up Tactic"]);
    assert!(odd.mitre_techniques.is_empty());
}

#[test]
fn a_severity_is_its_label_else_the_band_its_score_is_in() {
    for (severity, name, id) in [
        (json!({ "Label": "INFORMATIONAL" }), "Informational", 1),
        (json!({ "Label": "LOW" }), "Low", 2),
        (json!({ "Label": "HIGH" }), "High", 4),
        (json!({ "Normalized": 0 }), "Informational", 1),
        (json!({ "Normalized": 1 }), "Low", 2),
        (json!({ "Normalized": 39 }), "Low", 2),
        (json!({ "Normalized": 40 }), "Medium", 3),
        (json!({ "Normalized": 69 }), "Medium", 3),
        (json!({ "Normalized": 70 }), "High", 4),
        (json!({ "Normalized": 89 }), "High", 4),
        (json!({ "Normalized": 90 }), "Critical", 5),
        (json!({ "Label": "PURPLE" }), "Unknown", 0),
        (Value::Null, "Unknown", 0),
    ] {
        let event = event(&with(guardduty(), json!({ "Severity": severity })));
        assert_eq!(
            (event.severity_name.as_str(), event.severity_id),
            (name, id),
            "{severity}"
        );
    }
}

#[test]
fn a_finding_says_what_it_can_when_fields_are_missing() {
    let untitled = without(guardduty(), &["Title"]);
    assert!(event(&untitled)
        .message
        .ends_with("Brute force attacks are used to gain unauthorized access."));
    assert_eq!(event(&untitled).rule_name, "");
    let silent = without(untitled, &["Description"]);
    assert_eq!(event(&silent).message, "AWS Security Hub finding");
    let passed = with(silent, json!({ "Compliance": { "Status": "PASSED" } }));
    assert_eq!(event(&passed).message, "AWS Security Hub control finding");

    let old = with(
        without(guardduty(), &["Workflow"]),
        json!({ "WorkflowState": "RESOLVED" }),
    );
    assert_eq!(event(&old).status_name, "RESOLVED");
    assert_eq!(event(&without(old, &["WorkflowState"])).status_name, "");

    let nameless = without(guardduty(), &["Id"]);
    let hashed = event(&nameless).event_uid;
    assert!(hashed.starts_with("sha256:"), "{hashed}");
    assert_eq!(event(&nameless).event_uid, hashed);
    assert_ne!(
        event(&with(nameless, json!({ "Title": "something else" }))).event_uid,
        hashed
    );
}

#[test]
fn a_findings_time_is_its_creation_else_the_next_best() {
    let uncreated = without(guardduty(), &["CreatedAt"]);
    let moving = event(&uncreated);
    assert_eq!(iso(moving.time), "2020-09-30T12:14:00.206Z");
    assert_eq!(moving.stored_time_range, StoredTimeRange::Anywhere);
    let observed = event(&without(uncreated, &["UpdatedAt"]));
    assert_eq!(iso(observed.time), "2020-08-22T09:15:57.000Z");
    assert_eq!(observed.stored_time_range, StoredTimeRange::Undefined);
    let odd = with(
        guardduty(),
        json!({ "CreatedAt": "not a date", "UpdatedAt": "2024-01-04T15:25:10+17:59" }),
    );
    assert_eq!(iso(event(&odd).time), "2024-01-03T21:26:10.000Z");
}

#[test]
fn what_is_no_finding_is_told_from_one() {
    for (record, is_finding) in [
        (guardduty(), true),
        (control(), true),
        (
            json!({ "Id": "custom/1", "CreatedAt": "2026-09-12T13:22:13.933Z" }),
            true,
        ),
        (
            json!({ "Id": "custom/2", "AwsAccountId": "111111111111" }),
            true,
        ),
        (json!({ "Id": "only-an-id" }), false),
        (
            json!({ "Title": "no id", "CreatedAt": "2026-09-12T13:22:13.933Z" }),
            false,
        ),
        (
            json!({ "__type": "AccessDeniedException", "Message": "not authorized" }),
            false,
        ),
        (json!({}), false),
    ] {
        assert_eq!(is_recognized(&read(&record)), is_finding, "{record}");
    }
}
