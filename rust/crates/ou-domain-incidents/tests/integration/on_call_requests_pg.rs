//! What an on-call request that lacks something, or says it in a way that cannot be read, is
//! answered (#17293): who asks comes first, then a sentence that names what is missing. Nobody
//! is paged by such a request, and nothing of it is saved.

use crate::on_call_world::{run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, PROJECT};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_base_api::HEADER_PROJECT_ID;
use ou_domain_incidents::on_their_way;
use serde_json::{json, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

const PREVIEW: &str = "/on-call-test-page/preview";
const PAGE_PERSON: &str = "/on-call-test-page/page-person";
const PAGE_POLICY: &str = "/on-call-test-page/page-policy";
const LADDER: &str = "/paging-ladder/apply";
const DEFAULT_LADDER: &str = "/paging-ladder/apply-default";
const TIME_BY_PERSON: &str = "/on-call-duty-policy-time-log/minutes-by-user";
const REMINDER: &str = "/on-call-readiness/send-setup-reminder";

const NO_KIND: &str =
    "Say which kind of page to test, as recordKind: Incident, IncidentEpisode, Alert, AlertEpisode.";
const NO_INCIDENT_SEVERITY: &str = "Pick one of this project's incident severities.";
const NO_ALERT_SEVERITY: &str = "Pick one of this project's alert severities.";
const NO_STEP: &str = "A ladder needs at least one step. Add a way to reach you, then save.";
const NO_MEMBER: &str =
    "Choose at least one member to apply the default ladder to, then try again.";
const NO_RANGE: &str = "The request must say when the range starts and when it ends, as dates.";
const NO_LIST: &str = "userIds is required and must be an array of user ids.";

/// Asks `path` as Ada, who owns the project, and expects to be told `says`.
async fn refused(w: &OnCallWorld, path: &str, body: Option<&Value>, says: &str) -> TestResult {
    let (status, answer) = w.send(ADA, Method::POST, path, body).await?;
    assert_eq!(
        (status, answer["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some(says)),
        "{path} {body:?}: {answer}"
    );
    Ok(())
}

/// A test of a critical incident, of the person or the policy that `whom` names.
fn test_of(whom: (&str, Uuid)) -> Value {
    let mut test = json!({
        "recordKind": "Incident",
        "severityId": Kind::Incident.severity(Severity::Critical),
    });
    test[whom.0] = json!(whom.1);
    test
}

/// Whoever is not signed in hears that, and not what their request lacks. Whoever is hears what
/// a request that holds nothing needs first, also where it has no body at all.
#[tokio::test]
async fn who_asks_comes_before_what_a_request_lacks() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (path, needs) in [
        (PREVIEW, NO_KIND),
        (PAGE_PERSON, NO_KIND),
        (PAGE_POLICY, "policyId is required."),
        (LADDER, NO_STEP),
        (DEFAULT_LADDER, NO_MEMBER),
        (TIME_BY_PERSON, NO_RANGE),
        (REMINDER, NO_LIST),
    ] {
        let request = Request::post(path)
            .header(HEADER_PROJECT_ID, PROJECT.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        let answer = ou_domain_incidents::build_router(w.state())
            .oneshot(request)
            .await?;
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED, "{path}");

        refused(&w, path, Some(&json!({})), needs).await?;
        refused(&w, path, None, needs).await?;
    }
    Ok(())
}

/// No test goes out that does not say which kind of page and which severity it stands in for, or
/// names a person or a policy that cannot be read: each is named.
#[tokio::test]
async fn a_test_page_that_lacks_something_pages_nobody() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;
    let of_alerts = Kind::Alert.severity(Severity::Critical);
    let (no_severity, no_person, no_policy) = (
        "severityId is required.",
        "userId is required.",
        "policyId is required.",
    );
    for (path, whom, says) in [
        (PREVIEW, ("userId", BOB), no_person),
        (PREVIEW, ("policyId", policy), no_policy),
        (PAGE_PERSON, ("userId", BOB), no_person),
        (PAGE_POLICY, ("policyId", policy), no_policy),
    ] {
        for (field, sent, says) in [
            ("recordKind", Value::Null, NO_KIND),
            ("recordKind", json!("Monitor"), NO_KIND),
            ("recordKind", json!(5), NO_KIND),
            ("recordKind", json!("Alert"), NO_ALERT_SEVERITY),
            ("severityId", Value::Null, no_severity),
            ("severityId", json!("critical"), no_severity),
            ("severityId", json!(of_alerts), NO_INCIDENT_SEVERITY),
            ("severityId", json!(Uuid::new_v4()), NO_INCIDENT_SEVERITY),
            (whom.0, json!("somebody"), says),
            (whom.0, json!(5), says),
        ] {
            let mut test = test_of(whom);
            test[field] = sent;
            refused(&w, path, Some(&test), says).await?;
        }
    }
    on_their_way::finish().await;
    assert!(w.mail.people().is_empty(), "{:?}", w.mail.people());
    let runs: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "OnCallDutyPolicyExecutionLog""#)
        .fetch_one(&w.pool)
        .await?;
    assert_eq!(runs, 0);

    // With all of it, it goes out.
    for (path, whom) in [
        (PREVIEW, ("policyId", policy)),
        (PAGE_PERSON, ("userId", BOB)),
    ] {
        let (status, answer) = w
            .send(ADA, Method::POST, path, Some(&test_of(whom)))
            .await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }
    on_their_way::finish().await;
    assert_eq!(w.mail.people(), ["bob"]);
    Ok(())
}

/// A run that does not say which severity it tests pages nobody, however it came into the
/// database: whose rules it would try is not known. The log says so.
#[tokio::test]
async fn a_run_that_does_not_say_what_it_tests_sends_nothing() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let test = test_of(("userId", BOB));
    let (status, sent) = w.send(ADA, Method::POST, PAGE_PERSON, Some(&test)).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    on_their_way::finish().await;
    assert_eq!(w.mail.people(), ["bob"]);

    let says = "This test page does not say which kind of page and severity it tests, so nothing was sent.";
    let critical = format!("'{}'", Kind::Incident.severity(Severity::Critical));
    let critical = critical.as_str();
    for (kind, severity) in [
        ("'Incident'", "NULL"),
        ("NULL", critical),
        ("'Monitor'", critical),
    ] {
        // As after a server that stopped as it started the page: the job of every minute starts
        // it again.
        let cut_off = r#""status" = 'Executing', "statusMessage" = 'cut off'"#;
        let run = format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "testPageRecordKind" = {kind}, "testPageSeverityId" = {severity};
               UPDATE "UserOnCallLog" SET {cut_off}, "executedNotificationRules" = NULL;
               UPDATE "OnCallDutyPolicyExecutionLogTimeline" SET {cut_off};"#
        );
        run_sql(&w.pool, run).await?;
        w.person_page_job(1).await?;
        assert_eq!(w.mail.people(), ["bob"], "{kind} {severity}");
        for table in ["UserOnCallLog", "OnCallDutyPolicyExecutionLogTimeline"] {
            let stands: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "status", "statusMessage" FROM "{table}""#
            )))
            .fetch_all(&w.pool)
            .await?;
            let ended = ("Error".to_string(), says.to_string());
            assert_eq!(stands, [ended], "{table} {kind} {severity}");
        }
    }
    Ok(())
}

/// The waits of Ada's rules, and by how many of her addresses each of them pages.
async fn waits(w: &OnCallWorld) -> Result<Vec<(i32, i64)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "notifyAfterMinutes", count(DISTINCT "userEmailId") FROM "UserNotificationRule"
           WHERE "userId" = $1 AND "deletedAt" IS NULL GROUP BY 1 ORDER BY 1"#,
    )
    .bind(ADA)
    .fetch_all(&w.pool)
    .await
}

/// What cannot be read in a ladder is said as its editor shows it, and nothing of the ladder is
/// saved: it would be written over all the rules that somebody has.
#[tokio::test]
async fn a_ladder_that_cannot_be_read_is_not_saved() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let email: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "userId" = $1"#)
        .bind(ADA)
        .fetch_one(&w.pool)
        .await?;
    let whole = json!({
        "methodColumn": "userEmailId", "methodId": email, "notifyAfterMinutes": 5,
    });

    let not_usable = "A step names a notification method that is not verified, or is not theirs in this project. Verify it in Notification Methods, or choose another method, then save.";
    let no_wait = "A step's wait must be a whole number of minutes from 0 to 1440 (a day). Choose another wait, then save.";
    for (field, sent, says) in [
        ("methodColumn", Value::Null, "A step names a kind of notification method OneUptime does not know. Choose one of your notification methods, then save."),
        ("methodColumn", json!("userPagerId"), "A step names a kind of notification method OneUptime does not know. Choose one of your notification methods, then save."),
        ("methodId", json!(5), "A step has no notification method. Choose one of your notification methods, then save."),
        ("methodId", json!("my-email"), not_usable),
        ("methodId", json!(Uuid::new_v4()), not_usable),
        ("notifyAfterMinutes", json!("5"), no_wait),
        ("notifyAfterMinutes", json!(-1), no_wait),
        ("notifyAfterMinutes", json!(1.5), no_wait),
        ("notifyAfterMinutes", json!(1441), no_wait),
        ("pushNotificationLevel", json!("Loud"), "A push step must sound as a Critical alert or a Standard notification. Choose one, then save."),
        ("repeatEveryMinutes", json!(7), "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save."),
        ("repeatEveryMinutes", json!(5), "Only a push step can repeat until acknowledged. Turn repeating off for the other steps, then save."),
    ] {
        let mut step = whole.clone();
        step[field] = sent;
        refused(&w, LADDER, Some(&json!({ "steps": [step] })), says).await?;
    }

    let rule_type = "When incident on-call policy is executed";
    let severity = Kind::Incident.severity(Severity::Critical);
    let not_kept = "The severities that keep their own rules were not sent in a way OneUptime can read. Reload the page, then save again.";
    for (field, sent, says) in [
        ("steps", json!("all"), NO_STEP),
        ("steps", json!([]), NO_STEP),
        ("steps", json!(["first"]), "Each step of a ladder needs a notification method and a wait. Choose both, then save."),
        ("userId", json!("somebody"), "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again."),
        ("keepCards", json!("all"), not_kept),
        ("keepCards", json!([{ "ruleType": rule_type }]), not_kept),
        ("keepCards", json!([{ "ruleType": rule_type, "severityId": "critical" }]), not_kept),
        ("keepCards", json!([{ "ruleType": "When it rains", "severityId": severity }]), not_kept),
    ] {
        let mut ladder = json!({ "steps": [whole] });
        ladder[field] = sent;
        refused(&w, LADDER, Some(&ladder), says).await?;
    }

    // Her rules are as they were until the ladder can be read.
    assert_eq!(waits(&w).await?, [(0, 1)]);
    let ladder = json!({ "steps": [whole] });
    let (status, answer) = w.send(ADA, Method::POST, LADDER, Some(&ladder)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(waits(&w).await?, [(5, 1)]);
    Ok(())
}

/// A step may leave out its method, which is every one of its kind that they have, and its wait,
/// which is none. A ladder of a kind that they have no method of is not saved: it would leave them
/// without a rule.
#[tokio::test]
async fn a_step_may_leave_out_its_method_and_its_wait() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let second_address = format!(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES (gen_random_uuid(), 1, '{PROJECT}', '{ADA}', 'ada.home@example.com', true, 'x')"#
    );
    run_sql(&w.pool, second_address).await?;
    assert_eq!(waits(&w).await?, [(0, 1)]);

    for (step, saved) in [
        (
            json!({ "methodColumn": "userEmailId", "notifyAfterMinutes": 5 }),
            [(5, 2)],
        ),
        (json!({ "methodColumn": "userEmailId" }), [(0, 2)]),
        (
            json!({ "methodType": "Email", "methodId": null, "startAfterMinutes": 7 }),
            [(7, 2)],
        ),
        (
            json!({ "methodType": "Email", "methodId": "", "notifyAfterMinutes": null }),
            [(0, 2)],
        ),
    ] {
        let ladder = json!({ "steps": [step] });
        let (status, answer) = w.send(ADA, Method::POST, LADDER, Some(&ladder)).await?;
        assert_eq!(status, StatusCode::OK, "{ladder}: {answer}");
        assert_eq!(waits(&w).await?, saved, "{ladder}");
    }

    let by_text_message = json!({ "steps": [{ "methodType": "SMS" }] });
    let not_usable = "A step names a notification method that is not verified, or is not theirs in this project. Verify it in Notification Methods, or choose another method, then save.";
    refused(&w, LADDER, Some(&by_text_message), not_usable).await?;
    assert_eq!(waits(&w).await?, [(0, 2)]);
    Ok(())
}

/// The other routes that take a list or a range say of each what it has to be.
#[tokio::test]
async fn a_list_or_a_range_that_cannot_be_read_is_named() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let many: Vec<Uuid> = (0..101).map(|_| Uuid::new_v4()).collect();
    for (members, says) in [
        (json!("all"), NO_MEMBER),
        (json!([]), NO_MEMBER),
        (json!(many), "Apply the default ladder to at most 100 members at a time. Choose fewer, then try again."),
        (json!(["somebody"]), "A member to apply the default ladder to is not one OneUptime knows. Reload the page, then try again."),
        (json!(vec![ADA; 101]), "This project has no default ladder yet. Set one in Project Settings > Notifications > Notification Channels, then apply it."),
    ] {
        refused(&w, DEFAULT_LADDER, Some(&json!({ "userIds": members })), says).await?;
    }
    for (people, says) in [
        (json!("all"), NO_LIST),
        (
            json!([]),
            "Select at least one responder to send a setup reminder to.",
        ),
        (
            json!([5]),
            "Every entry in userIds must be a user id string.",
        ),
        (json!(["somebody"]), "Invalid user ID."),
    ] {
        refused(&w, REMINDER, Some(&json!({ "userIds": people })), says).await?;
    }

    let range = json!({ "startsAt": "2026-07-01T00:00:00Z", "endsAt": "2026-08-01T00:00:00Z" });
    for (field, sent, says) in [
        ("startsAt", Value::Null, NO_RANGE),
        ("startsAt", json!("last month"), NO_RANGE),
        ("endsAt", json!(5), NO_RANGE),
        ("onCallDutyPolicyId", json!(5), "Invalid policy ID."),
    ] {
        let mut asked = range.clone();
        asked[field] = sent;
        refused(&w, TIME_BY_PERSON, Some(&asked), says).await?;
    }
    let mut asked = range;
    asked["onCallDutyPolicyId"] = Value::Null;
    let (status, answer) = w
        .send(ADA, Method::POST, TIME_BY_PERSON, Some(&asked))
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "users": [] })));
    Ok(())
}
