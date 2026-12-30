//! What the result of a test page says, asked over HTTP on PostgreSQL: of each message where it
//! went, what became of it and where to put right what kept it from going out; why a line paged
//! nobody, or not by a rule; and of a monitor's last fire drill what it rehearsed.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT};
use crate::who_is_told_pg::{add_monitor, monitor_steps};
use crate::who_is_told_readers_pg::opens;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A phone that Bob never verified.
const PHONE: (&str, &str) = ("UserSMS", "userSmsId");
/// What fails of the monitor that [`watched_by`] makes, as a fire drill names it.
pub(crate) const FAILURE: &str = "offline:Alert:slow:0";
/// Where he gets push notifications.
const DEVICE: (&str, &str) = ("UserPush", "userPushId");

fn phone() -> Value {
    json!({ "phone": "+15550100100", "verificationCode": "123456" })
}

/// A rule of Bob's that pages him about critical incidents, after `minutes`, by `method`, which
/// is not verified.
async fn unverified_rule(
    w: &OnCallWorld,
    (table, column): (&str, &str),
    mut method: Value,
    minutes: i32,
) -> TestResult {
    for (key, value) in [
        ("projectId", json!(PROJECT)),
        ("userId", json!(BOB)),
        ("isVerified", json!(false)),
    ] {
        method[key] = value;
    }
    let mut rule = json!({
        "projectId": PROJECT, "userId": BOB, "notifyAfterMinutes": minutes, "isOptOut": false,
        "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
        "ruleType": "When incident on-call policy is executed",
    });
    rule[column] = json!(written(&w.pool, table, method).await?);
    written(&w.pool, "UserNotificationRule", rule).await?;
    Ok(())
}

/// Has Ada start a test, and answers the path of its result.
async fn started(w: &OnCallWorld, whom: &str, test: Value) -> TestResult<String> {
    let mut test = test;
    test["recordKind"] = json!("Incident");
    test["severityId"] = json!(Kind::Incident.severity(Severity::Critical));
    let path = format!("/on-call-test-page/{whom}");
    let (status, sent) = w.send(ADA, Method::POST, &path, Some(&test)).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    w.settle().await;
    let run: Uuid = serde_json::from_value(sent["executionLogId"].clone())?;
    Ok(format!("/on-call-test-page/result/{run}"))
}

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

/// The messages of the result's first line, by their channel.
fn messages(result: &Value) -> Vec<Value> {
    let mut messages: Vec<Value> = list(&result["steps"][0], "deliveries").cloned().collect();
    messages.sort_by_key(|message| message["channel"].to_string());
    for message in messages.iter_mut().filter_map(Value::as_object_mut) {
        for changing in ["id", "sentAt"] {
            assert!(message.remove(changing).is_some(), "{changing}");
        }
    }
    messages
}

#[tokio::test]
async fn a_message_says_where_it_went_and_one_that_did_not_go_out_where_to_fix_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    unverified_rule(&w, PHONE, phone(), 0).await?;
    // What it names for later goes out at once in a test.
    let device =
        json!({ "deviceToken": "made-up", "deviceType": "android", "deviceName": "Bob's Pixel" });
    unverified_rule(&w, DEVICE, device, 30).await?;
    let path = started(&w, "page-person", json!({ "userId": BOB })).await?;

    let own = w.request(BOB, Method::GET, &path).await?;
    let gone = "Push notification not sent: this device no longer receives push notifications. Open the mobile app on it to register it again.";
    let sent = messages(&own);
    assert_eq!(sent.len(), 3, "{own}");
    assert_eq!(sent[0]["channel"], "Email");
    assert_eq!(sent[0]["address"], "bob@oncall.example.com");
    assert_eq!(sent[0]["status"], "Sent");
    assert_eq!(
        sent[0]["logStatus"],
        json!({ "kind": "Email", "status": "Success" })
    );
    assert_eq!(sent[0]["canAcknowledge"], true);
    assert_eq!(sent[0].get("fix"), None);
    assert_eq!(
        sent[1..],
        [
            json!({
                "channel": "Push", "address": "Bob's Pixel", "status": "Failed", "statusMessage": gone,
                "statusMessageCode": { "code": "PushDeviceNoLongerReceives", "isMobileApp": true },
                "fix": "NotificationMethods", "canAcknowledge": true,
            }),
            json!({
                "channel": "SMS", "address": "+15550100100", "status": "Failed",
                "statusMessage": "SMS not sent because phone +15550100100 is not verified.",
                "statusMessageCode": { "code": "MethodNotVerified", "channel": "SMS" },
                "fix": "NotificationMethods", "canAcknowledge": true,
            }),
        ]
    );
    assert_eq!(own["kind"], "Member");

    // Whoever sent it sees Bob's addresses as On-Call Readiness shows them.
    let masked = messages(&w.request(ADA, Method::GET, &path).await?);
    let shown: Vec<&Value> = masked.iter().map(|message| &message["address"]).collect();
    assert_eq!(
        shown,
        ["b•••@oncall.example.com", "Bo•••", "+1 ••• ••• 0100"]
    );
    assert_eq!(
        masked[2]["statusMessage"],
        "SMS not sent because phone +1 ••• ••• 0100 is not verified."
    );
    Ok(())
}

/// The lines of a result: whom each paged, what became of that, and what became of each of its
/// messages.
fn lines(result: &Value) -> Vec<(&str, &str, Vec<&str>)> {
    list(result, "steps")
        .map(|step| {
            (
                step["userName"].as_str().unwrap_or_default(),
                step["status"].as_str().unwrap_or_default(),
                list(step, "deliveries")
                    .filter_map(|message| message["status"].as_str())
                    .collect(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_line_says_why_a_page_did_not_go_by_a_rule_and_a_run_why_it_paged_nobody() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1"#)
        .bind(CAT)
        .execute(&w.pool)
        .await?;
    let path = started(&w, "page-person", json!({ "userId": CAT })).await?;
    let result = w.request(ADA, Method::GET, &path).await?;
    let fell_back = &result["steps"][0];
    assert_eq!(
        fell_back["statusMessage"],
        "No notification rule configured for Critical; notified via fallback (Email)."
    );
    assert_eq!(
        fell_back["statusMessageCode"],
        json!({ "code": "NoRuleFallsBack" })
    );
    assert_eq!(lines(&result), [("Cat Stevens", "Paged", vec!["Sent"])]);

    // She left the project since: the result still says whom it paged.
    w.leave_project(CAT).await?;
    let result = w.request(ADA, Method::GET, &path).await?;
    assert_eq!(lines(&result), [("Cat Stevens", "Paged", vec!["Sent"])]);

    let empty = w.policy("Empty", &[]).await?;
    let path = started(&w, "page-policy", json!({ "policyId": empty })).await?;
    let result = w.request(ADA, Method::GET, &path).await?;
    let nobody = "No Escalation Rules in Policy. Please add escalation rules to this policy.";
    assert_eq!(result["status"], "Failed", "{result}");
    assert_eq!(result["statusMessage"], nobody);
    assert_eq!(
        result["statusMessageCode"],
        json!({ "code": "PolicyHasNoLevels" })
    );
    Ok(())
}

/// A monitor whose failure, [`FAILURE`], opens an alert of low severity that runs `policies`.
pub(crate) async fn watched_by(w: &OnCallWorld, policies: &[Uuid]) -> TestResult<Uuid> {
    let offline = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOfflineState")
           VALUES ($1, 1, $2, 'Offline', 'offline', '#dc2626', 3, TRUE)"#,
    )
    .bind(offline)
    .bind(PROJECT)
    .execute(&w.pool)
    .await?;
    let mut alert = opens(Kind::Alert, "slow", "Checkout is slow", policies);
    alert[Kind::Alert.severity_column()] =
        json!({ "_type": "ObjectID", "value": Kind::Alert.severity(Severity::Low) });
    let steps = monitor_steps(offline, None, Some(alert));
    let of = (PROJECT, offline);
    add_monitor(&w.pool, of, "Checkout", "Website", false, steps).await
}

#[tokio::test]
async fn the_last_drill_says_what_it_rehearsed_and_a_refused_one_which_policy_to_wait_for(
) -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;
    let monitor = watched_by(&w, &[policy]).await?;

    let drill = json!({ "monitorId": monitor, "eventKey": FAILURE });
    let start = "/on-call-test-page/fire-drill/start";
    let server = w.state();
    let rehearse = || w.send_to(Arc::clone(&server), ADA, Method::POST, start, Some(&drill));
    let (status, started) = rehearse().await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    w.settle().await;
    let run = started["runs"][0]["executionLogId"].as_str().unwrap_or("");
    let result = format!("/on-call-test-page/result/{run}");
    let result = w.request(BOB, Method::GET, &result).await?;
    let message = result["steps"][0]["deliveries"][0]["id"].as_str();
    let message = message.ok_or_else(|| format!("nothing was sent: {result}"))?;
    let acknowledge = format!("/on-call-test-page/acknowledge/{message}");
    w.request(BOB, Method::POST, &acknowledge).await?;

    let last = format!("/on-call-test-page/fire-drill/last/{monitor}");
    let last = w.request(ADA, Method::GET, &last).await?;
    let last = &last["fireDrill"];
    assert_eq!(
        last["failure"],
        json!({ "criteriaName": "Offline", "recordKind": "Alert", "severityName": "Low" })
    );
    assert_eq!(last["startedByName"], "Ada Lovelace");
    assert_eq!(last["runs"][0]["policyName"], "Primary");
    assert_eq!(last["runs"][0]["acknowledgedByName"], "Bob Kahn");
    assert_eq!(last["runs"][0]["acknowledgedChannel"], "Email");

    let (status, refused) = rehearse().await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert_eq!(
        refused["message"],
        "On-call policy Primary was tested a moment ago, so the fire drill was not started. Wait 5 minutes, then run it again."
    );
    Ok(())
}
