//! Google Workspace's audit activities.

use crate::support::{attribute, iso, read};
use ou_security::connector_normalizers::google_workspace::{
    is_activity, read_activity, PRODUCT_NAME, VENDOR_NAME,
};
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::record_reading::SecurityRecordReading;
use serde_json::{json, Value};

/// What `application`'s log holds of Alice's `event`.
fn activity(application: &str, event: &str, parameters: Value) -> Value {
    json!({
        "kind": "admin#reports#activity",
        "id": {
            "time": "2026-10-30T09:45:12.345Z", "uniqueQualifier": "-7461213048771283016",
            "applicationName": application, "customerId": "C03az79cb"
        },
        "actor": { "callerType": "USER", "email": "alice@example.com" },
        "ipAddress": "203.0.113.7",
        "events": [{ "type": "login", "name": event, "parameters": parameters }]
    })
}

/// The one thing an activity says.
fn reading(application: &str, event: &str, parameters: Value) -> SecurityRecordReading {
    let mut readings = read_activity(&read(&activity(application, event, parameters)));
    assert_eq!(readings.len(), 1, "{application} {event}");
    readings.remove(0)
}

#[test]
fn a_sign_in_says_who_from_where_and_how_it_ended() {
    let signed_in = reading(
        "login",
        "login_success",
        json!([
            { "name": "login_type", "value": "google_password" },
            { "name": "is_suspicious", "boolValue": false }
        ]),
    );
    assert_eq!(
        (
            signed_in.class_uid,
            signed_in.activity_name.as_str(),
            signed_in.status_name.as_str()
        ),
        (3002, "Logon", "Success")
    );
    assert_eq!(signed_in.severity, OcsfSeverity::Informational);
    assert_eq!(
        signed_in.message,
        "alice@example.com signed in to Google from 203.0.113.7"
    );
    assert_eq!(
        (
            signed_in.principal_user.as_str(),
            signed_in.principal_ip.as_str()
        ),
        ("alice@example.com", "203.0.113.7")
    );
    assert_eq!(
        signed_in.event_uid,
        "google-workspace:login:-7461213048771283016:2026-10-30T09:45:12.345Z:0"
    );
    assert_eq!(
        signed_in.time.map(iso).as_deref(),
        Some("2026-10-30T09:45:12.345Z")
    );
    for (key, value) in [
        ("event.name", "login_success"),
        ("event.type", "login"),
        ("parameters.login_type", "google_password"),
        ("id.applicationName", "login"),
    ] {
        assert_eq!(
            signed_in.attributes.get(key).and_then(Value::as_str),
            Some(value),
            "{key}"
        );
    }

    let failed = reading(
        "login",
        "login_failure",
        json!([{ "name": "login_failure_type", "value": "login_failure_invalid_password" }]),
    );
    assert_eq!(
        (failed.status_name.as_str(), failed.severity),
        ("Failure", OcsfSeverity::Low)
    );
    assert_eq!(
        failed.message,
        "Failed Google sign-in for alice@example.com from 203.0.113.7: invalid password"
    );
    let suspicious = reading(
        "login",
        "login_failure",
        json!([{ "name": "is_suspicious", "boolValue": true }]),
    );
    assert_eq!(suspicious.severity, OcsfSeverity::Medium);
    let challenged = reading(
        "login",
        "login_challenge",
        json!([{ "name": "login_challenge_status", "value": "Challenge Passed" }]),
    );
    assert_eq!(challenged.status_name, "Challenge");
    assert_eq!(
        challenged.message,
        "Google asked alice@example.com to verify a sign-in from 203.0.113.7: Challenge Passed"
    );
}

#[test]
fn what_google_found_is_a_finding_about_the_account_it_is_about() {
    let about_bob = json!([{ "name": "affected_email_address", "value": "bob@example.com" }]);
    for (name, severity) in [
        ("suspicious_login", OcsfSeverity::Medium),
        ("gov_attack_warning", OcsfSeverity::High),
        ("account_disabled_hijacked", OcsfSeverity::High),
    ] {
        let found = reading("login", name, about_bob.clone());
        assert_eq!(
            (found.class_uid, found.severity),
            (2004, severity),
            "{name}"
        );
        assert_eq!(found.principal_user, "bob@example.com");
        assert!(!found.rule_name.is_empty());
    }
    assert_eq!(
        reading("login", "gov_attack_warning", json!([])).message,
        "Google: Government-backed attack warning for alice@example.com from 203.0.113.7"
    );
    // A word of no finding's is an account's change, named as it came.
    let odd = reading("login", "constructor", about_bob);
    assert_eq!(
        (
            odd.class_uid,
            odd.activity_name.as_str(),
            odd.target_user.as_str()
        ),
        (3001, "Constructor", "bob@example.com")
    );
}

#[test]
fn an_administrators_change_is_of_an_account_a_group_a_role_or_a_setting() {
    let bob = json!([{ "name": "ROLE_NAME", "value": "_SEED_ADMIN_ROLE" }, { "name": "USER_EMAIL", "value": "bob@example.com" }]);
    use OcsfSeverity::{Informational, Low, Medium};
    for (name, class, activity, severity) in [
        ("ASSIGN_ROLE", 3005, "Assign Privileges", Medium),
        ("GRANT_ADMIN_PRIVILEGE", 3005, "Assign Privileges", Medium),
        ("CREATE_USER", 3001, "Create", Informational),
        ("DELETE_USER", 3001, "Delete", Low),
        ("SUSPEND_USER", 3001, "Disable", Informational),
        (
            "TURN_OFF_2_STEP_VERIFICATION",
            3001,
            "MFA Factor Disable",
            Low,
        ),
        ("ADD_GROUP_MEMBER", 3006, "Add User", Informational),
        ("DELETE_GROUP", 3006, "Delete", Informational),
        (
            "CHANGE_APPLICATION_SETTING",
            3004,
            "Change application setting",
            Informational,
        ),
        ("constructor", 3004, "Constructor", Informational),
    ] {
        let changed = reading("admin", name, bob.clone());
        assert_eq!(
            (
                changed.class_uid,
                changed.activity_name.as_str(),
                changed.severity
            ),
            (class, activity, severity),
            "{name}"
        );
        assert_eq!(changed.target_user, "bob@example.com", "{name}");
    }
    assert_eq!(
        reading("admin", "ASSIGN_ROLE", bob).message,
        "alice@example.com: Assign role (_SEED_ADMIN_ROLE → bob@example.com)"
    );
    assert_eq!(
        reading("admin", "REVOKE_ADMIN_PRIVILEGE", json!([])).severity,
        Informational
    );
}

#[test]
fn an_app_a_single_sign_on_and_an_accounts_own_change_are_read() {
    let given = reading(
        "token",
        "authorize",
        json!([
            { "name": "app_name", "value": "Files Exporter" },
            { "name": "scope", "multiValue": ["https://www.googleapis.com/auth/drive", "https://mail.google.com/", "openid"] }
        ]),
    );
    assert_eq!(
        (given.class_uid, given.target_resource.as_str()),
        (3003, "Files Exporter")
    );
    assert_eq!(
        given.message,
        "alice@example.com gave an app access: Files Exporter (3 scopes)"
    );

    let failed = reading(
        "saml",
        "login_failure",
        json!([{ "name": "application_name", "value": "Slack" }]),
    );
    assert_eq!(
        (failed.status_name.as_str(), failed.severity),
        ("Failure", OcsfSeverity::Low)
    );
    assert_eq!(
        failed.message,
        "Failed single sign-on for alice@example.com to Slack from 203.0.113.7"
    );

    assert_eq!(
        reading("user_accounts", "2sv_disable", json!([])).severity,
        OcsfSeverity::Low
    );
    assert_eq!(
        reading("user_accounts", "password_change", json!([])).severity,
        OcsfSeverity::Informational
    );
}

#[test]
fn a_file_shared_outside_its_owners_domain_matters_more_than_one_shared_inside() {
    let shared = |event: &str, name: &str, value: &str| {
        reading(
            "drive",
            event,
            json!([
                { "name": "doc_title", "value": "Budget" },
                { "name": "owner", "value": "alice@example.com" },
                { "name": name, "value": value }
            ]),
        )
    };
    let open = shared(
        "change_document_visibility",
        "visibility",
        "people_with_link",
    );
    assert_eq!(
        (open.class_uid, open.activity_name.as_str(), open.severity),
        (6006, "Share", OcsfSeverity::Low)
    );
    assert_eq!(
        open.message,
        "alice@example.com changed who can open Budget in Google Drive: people with link"
    );
    let outside = shared("change_user_access", "target_user", "bob@fabrikam.example");
    assert_eq!(
        (outside.severity, outside.target_user.as_str()),
        (OcsfSeverity::Low, "bob@fabrikam.example")
    );
    assert_eq!(
        shared("change_user_access", "target_user", "carol@example.com").severity,
        OcsfSeverity::Informational
    );
    let downloaded = reading(
        "drive",
        "download",
        json!([{ "name": "doc_title", "value": "Budget" }]),
    );
    assert_eq!(
        downloaded.message,
        "alice@example.com downloaded Budget from Google Drive"
    );
}

#[test]
fn what_is_not_worth_reading_and_what_is_no_activity_are_left_out() {
    for (application, event) in [
        ("login", "logout"),
        ("saml", "some_other_event"),
        ("drive", "view"),
        ("calendar", "create_event"),
    ] {
        let read = read_activity(&read(&activity(application, event, json!([]))));
        assert!(read.is_empty(), "{application} {event}");
    }
    assert!(is_activity(&read(&activity("login", "logout", json!([])))));
    for record in [
        json!({ "id": { "applicationName": "login" } }),
        json!({ "events": [] }),
        json!({}),
    ] {
        assert!(!is_activity(&read(&record)), "{record}");
    }
}

#[test]
fn each_event_of_an_activity_is_one_of_its_own_with_its_parameters_as_text() {
    let mut several = activity(
        "admin",
        "CREATE_USER",
        json!([
            { "name": "USER_EMAIL", "value": "bob@example.com" },
            { "name": "int", "intValue": "42" },
            { "name": "bool", "boolValue": true },
            { "name": "many", "multiValue": ["a", "b"] },
            { "name": "ints", "multiIntValue": ["1", "2"] },
            { "value": "no name" },
            "text"
        ]),
    );
    if let Some(events) = several["events"].as_array_mut() {
        events.push(json!({ "type": "USER_SETTINGS", "name": "GRANT_ADMIN_PRIVILEGE", "parameters": "none" }));
        events.push(json!("text"));
    }
    let readings = read_activity(&read(&several));
    let places: Vec<&str> = readings
        .iter()
        .map(|reading| reading.event_uid.rsplit(':').next().unwrap_or_default())
        .collect();
    assert_eq!(places, ["0", "1"]);
    let kept = |key: &str| {
        readings[0]
            .attributes
            .get(&format!("parameters.{key}"))
            .and_then(Value::as_str)
    };
    assert_eq!(
        (kept("int"), kept("bool"), kept("many"), kept("ints")),
        (Some("42"), Some("true"), Some("a,b"), Some("1,2"))
    );

    let raw = read(&several);
    let created = readings[0]
        .clone()
        .into_event(VENDOR_NAME, PRODUCT_NAME, &raw);
    assert_eq!(
        (created.vendor_name.as_str(), created.product_name.as_str()),
        ("Google", "Google Workspace")
    );
    assert_eq!(created.class_name, "Account Change");
    assert_eq!(created.event_uid, readings[0].event_uid);
    assert_eq!(
        attribute(&created, "parameters.USER_EMAIL"),
        Some("bob@example.com")
    );
}
