//! Okta's System Log events.

use crate::support::{attribute, iso, read, with};
use chrono::Utc;
use ou_security::connector_normalizers::okta;
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde_json::{json, Value};

fn okta_event(changes: Value) -> NormalizedEvent {
    let record = json!({
        "uuid": "7f4a3c1e-2b9d-4e1f-8a6c-0d5e9f2b1c3a",
        "published": "2026-09-12T10:15:00.123Z",
        "eventType": "user.session.start",
        "severity": "INFO",
        "displayMessage": "User login to Okta",
        "actor": {
            "id": "00u1abcd2EFGHijkl3m4", "type": "User",
            "alternateId": "alice@example.com", "displayName": "Alice Example",
            "detailEntry": null
        },
        "client": {
            "userAgent": { "browser": "CHROME" },
            "ipAddress": "203.0.113.42",
            "geographicalContext": { "geolocation": { "lat": 47.6062, "lon": -122.3321 } }
        },
        "device": null,
        "outcome": { "result": "SUCCESS", "reason": null },
        "target": null,
        "securityContext": { "asNumber": 64496, "isProxy": false },
        "request": { "ipChain": [{ "ip": "203.0.113.42", "version": "V4", "source": null }] }
    });
    okta::normalize(&read(&with(record, changes)))
}

fn okta_target(kind: &str, alternate_id: &str, display_name: &str) -> Value {
    json!({ "id": "t", "type": kind, "alternateId": alternate_id, "displayName": display_name })
}

#[test]
fn an_okta_sign_in_is_an_authentication_with_every_column() {
    let event = okta_event(json!({}));

    assert_eq!(
        (event.class_uid, event.class_name.as_str()),
        (3002, "Authentication")
    );
    assert_eq!(
        (event.category_uid, event.category_name.as_str()),
        (3, "Identity & Access Management")
    );
    assert_eq!(event.activity_name, "Logon");
    assert_eq!(iso(event.time), "2026-09-12T10:15:00.123Z");
    assert_eq!(event.stored_time_range, StoredTimeRange::Undefined);
    assert_eq!(event.event_uid, "7f4a3c1e-2b9d-4e1f-8a6c-0d5e9f2b1c3a");
    assert_eq!(
        (event.vendor_name.as_str(), event.product_name.as_str()),
        ("Okta", "Okta System Log")
    );
    assert_eq!(
        (event.severity_name.as_str(), event.severity_id),
        ("Informational", 1)
    );
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.message, "User login to Okta");
    assert_eq!(event.principal_user, "alice@example.com");
    assert_eq!(event.principal_ip, "203.0.113.42");
    assert_eq!(
        (event.target_user.as_str(), event.target_resource.as_str()),
        ("", "")
    );
    assert_eq!(event.observables, ["alice@example.com", "203.0.113.42"]);
    // The whole record is kept, flat, its nulls left out.
    for (key, value) in [
        ("client.userAgent.browser", Some("CHROME")),
        (
            "client.geographicalContext.geolocation.lat",
            Some("47.6062"),
        ),
        ("securityContext.asNumber", Some("64496")),
        ("securityContext.isProxy", Some("false")),
        ("request.ipChain.0.ip", Some("203.0.113.42")),
        ("device", None),
        ("target", None),
        ("outcome.reason", None),
    ] {
        assert_eq!(attribute(&event, key), value, "{key}");
    }
}

#[test]
fn each_kind_of_okta_event_is_of_its_ocsf_class() {
    // event type, outcome, then: class, its name, activity, rule, severity, status
    for (event_type, outcome, class_uid, class_name, activity, rule, severity, status) in [
        (
            "user.session.end",
            "SUCCESS",
            3002,
            "Authentication",
            "Logoff",
            "",
            "Informational",
            "Success",
        ),
        // A refused sign-in is Low: what a password spray's detection counts.
        (
            "user.session.start",
            "FAILURE",
            3002,
            "Authentication",
            "Logon",
            "",
            "Low",
            "Failure",
        ),
        (
            "user.mfa.okta_verify.deny_push",
            "DENY",
            3002,
            "Authentication",
            "Authentication Ticket",
            "",
            "Low",
            "Denied",
        ),
        (
            "user.authentication.auth_via_mfa",
            "SUCCESS",
            3002,
            "Authentication",
            "Logon",
            "",
            "Informational",
            "Success",
        ),
        (
            "user.session.access_admin_app",
            "SUCCESS",
            3002,
            "Authentication",
            "Other",
            "",
            "Informational",
            "Success",
        ),
        (
            "user.account.update_password",
            "SUCCESS",
            3001,
            "Account Change",
            "Update Password",
            "",
            "Informational",
            "Success",
        ),
        (
            "user.lifecycle.deactivate",
            "FAILURE",
            3001,
            "Account Change",
            "Deactivate",
            "",
            "Informational",
            "Failure",
        ),
        (
            "group.user_membership.add",
            "SUCCESS",
            3006,
            "Group Management",
            "Add",
            "",
            "Informational",
            "Success",
        ),
        (
            "security.threat.detected",
            "DENY",
            2004,
            "Detection Finding",
            "Create",
            "security.threat.detected",
            "Informational",
            "Denied",
        ),
        (
            "policy.evaluate_sign_on",
            "DENY",
            2004,
            "Detection Finding",
            "Create",
            "policy.evaluate_sign_on",
            "Informational",
            "Denied",
        ),
        (
            "policy.evaluate_sign_on",
            "ALLOW",
            0,
            "Policy Evaluate Sign On",
            "Evaluate Sign On",
            "",
            "Informational",
            "Allowed",
        ),
        (
            "system.api_token.create",
            "RATE_LIMIT",
            0,
            "System Api Token Create",
            "Create",
            "",
            "Informational",
            "Rate Limited",
        ),
        // An outcome Okta adds later reads as its own words.
        (
            "system.api_token.create",
            "SOFT_LOCKED",
            0,
            "System Api Token Create",
            "Create",
            "",
            "Informational",
            "Soft Locked",
        ),
        (
            " USER.Session.START ",
            "SUCCESS",
            3002,
            "Authentication",
            "Logon",
            "",
            "Informational",
            "Success",
        ),
    ] {
        let event = okta_event(json!({
            "eventType": event_type, "outcome": { "result": outcome }
        }));

        assert_eq!(
            (
                event.class_uid,
                event.class_name.as_str(),
                event.activity_name.as_str(),
                event.rule_name.as_str(),
                event.severity_name.as_str(),
                event.status_name.as_str()
            ),
            (class_uid, class_name, activity, rule, severity, status),
            "{event_type} {outcome}"
        );
    }

    for (severity, graded) in [
        ("DEBUG", "Informational"),
        ("WARN", "Medium"),
        ("ERROR", "High"),
        ("critical", "Critical"),
        ("toString", "Unknown"),
        ("", "Unknown"),
    ] {
        let event =
            okta_event(json!({ "eventType": "user.lifecycle.create", "severity": severity }));
        assert_eq!(event.severity_name, graded, "{severity}");
    }
}

#[test]
fn an_okta_events_targets_are_who_and_what_it_was_done_to() {
    let event = okta_event(json!({
        "eventType": "group.user_membership.add",
        "target": [
            "not a target",
            okta_target("User", "bob@example.com", "Bob Example"),
            okta_target("UserGroup", "unknown", "Engineering"),
            okta_target("AppInstance", "Salesforce.com", "Salesforce"),
        ]
    }));

    assert_eq!(event.target_user, "bob@example.com");
    assert_eq!(event.target_resource, "Salesforce.com");
    // "unknown" is what Okta writes for a target with no identifier: nothing to look up.
    assert_eq!(
        event.observables,
        [
            "alice@example.com",
            "bob@example.com",
            "Salesforce.com",
            "203.0.113.42"
        ]
    );

    let unnamed = okta_event(json!({
        "target": [okta_target("User", "Unknown", "Carol Example")],
        "actor": { "displayName": "Okta System" },
        "client": null
    }));
    assert_eq!(unnamed.target_user, "Carol Example");
    assert_eq!(unnamed.principal_user, "Okta System");
    assert_eq!(unnamed.observables, Vec::<String>::new());
}

#[test]
fn an_okta_event_says_what_it_can_when_fields_are_missing() {
    let reason = okta_event(json!({
        "displayMessage": null,
        "outcome": { "result": "FAILURE", "reason": "INVALID_CREDENTIALS" }
    }));
    assert_eq!(reason.message, "user.session.start: INVALID_CREDENTIALS");
    assert_eq!(
        okta_event(json!({ "displayMessage": "" })).message,
        "user.session.start"
    );

    // No time, or one that is none: when it was read, which a copy stored before need not share.
    for published in [Value::Null, json!("yesterday-ish")] {
        let event = okta_event(json!({ "published": published }));
        assert!((Utc::now() - event.time).num_seconds().abs() < 60);
        assert_eq!(event.stored_time_range, StoredTimeRange::Anywhere);
    }
    assert_eq!(
        iso(okta_event(json!({ "published": "2026-09-12T12:15:00.500+02:00" })).time),
        "2026-09-12T10:15:00.500Z"
    );

    // No id: the same one each time the same record is read.
    let first = okta_event(json!({ "uuid": null }));
    assert!(first.event_uid.starts_with("sha256:"));
    assert_eq!(
        first.event_uid,
        okta_event(json!({ "uuid": null })).event_uid
    );
    assert_ne!(
        first.event_uid,
        okta_event(json!({ "uuid": null, "published": "2026-09-12T10:16:00.123Z" })).event_uid
    );
}

#[test]
fn what_is_no_okta_event_is_told_from_one() {
    for (record, is_event) in [
        (
            json!({ "eventType": "user.session.start", "uuid": "abc" }),
            true,
        ),
        (
            json!({ "eventType": "user.session.start", "published": "2026-09-12T10:15:00.123Z" }),
            true,
        ),
        (
            json!({ "errorCode": "E0000011", "errorSummary": "Invalid token provided" }),
            false,
        ),
        (json!({ "eventType": "user.session.start" }), false),
        (
            json!({ "uuid": "abc", "published": "2026-09-12T10:15:00.123Z" }),
            false,
        ),
        (json!({}), false),
    ] {
        assert_eq!(okta::is_recognized(&read(&record)), is_event, "{record}");
    }
}
