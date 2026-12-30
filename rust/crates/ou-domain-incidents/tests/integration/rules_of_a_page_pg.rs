//! Which of a person's On-Call Rules a page goes by: those of its severity that name a method of
//! their own. Without one it goes to every address and phone they verified. A push is as loud as
//! the phone and the rule both allow.

use crate::on_call_world::{
    policies_json, run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, BOB, PROJECT,
};
use axum::{Json, Router};
use ou_notifications::messaging_push::ExpoPushClient;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const CRITICAL: Option<Severity> = Some(Severity::Critical);

/// Verifies `name@oncall.example.com` for `person`.
async fn address(w: &OnCallWorld, person: Uuid, name: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES (1, $1, $2, $3 || '@oncall.example.com', '123456', true) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(person)
    .bind(name)
    .fetch_one(&w.pool)
    .await?)
}

/// Gives Ada a rule for pages about records of `kind` and `severity`, or of no severity. It names
/// `address`, or says that she is not to be paged.
async fn rule(
    w: &OnCallWorld,
    kind: Kind,
    severity: Option<Severity>,
    address: Option<Uuid>,
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
               "{}", "userEmailId", "notifyAfterMinutes", "isOptOut")
           VALUES (1, $1, $2, $3, $4, $5, 0, $5::uuid IS NULL)"#,
        kind.severity_column()
    )))
    .bind(PROJECT)
    .bind(ADA)
    .bind(kind.rule_type())
    .bind(severity.map(|severity| kind.severity(severity)))
    .bind(address)
    .execute(&w.pool)
    .await?;
    Ok(())
}

async fn forget_her_rules(w: &OnCallWorld) -> TestResult {
    let sql = format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{ADA}'"#);
    run_sql(&w.pool, sql).await
}

/// The addresses the page about the record went to, by the part before the "@".
async fn paged_at(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    w.levels_paged().await?;
    w.settle().await;
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT split_part(address."email", '@', 1)
           FROM "UserOnCallLogTimeline" sent
           JOIN "OnCallDutyPolicyExecutionLog" run
             ON run."_id" = sent."onCallDutyPolicyExecutionLogId"
           JOIN "UserEmail" address ON address."_id" = sent."userEmailId"
           WHERE run."{}" = $1 AND sent."status" = 'Sent'
           ORDER BY 1"#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// A rule that names a method that is gone, or somebody else's, counts for nothing, and neither
/// does turning off pages of no severity: the page goes on to what is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_goes_by_the_rules_that_name_a_method_of_the_person() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let work = address(&w, ADA, "work").await?;
    let gone = address(&w, ADA, "gone").await?;
    run_sql(
        &w.pool,
        format!(r#"UPDATE "UserEmail" SET "deletedAt" = NOW() WHERE "_id" = '{gone}'"#),
    )
    .await?;
    let bobs = address(&w, BOB, "bobs").await?;

    let (by_rule, by_fallback) = (vec!["work"], vec!["ada", "work"]);
    for (rules, expected) in [
        (vec![(CRITICAL, Some(work))], by_rule.clone()),
        (
            vec![(CRITICAL, Some(gone)), (CRITICAL, Some(work))],
            by_rule.clone(),
        ),
        (vec![(CRITICAL, Some(gone))], by_fallback.clone()),
        (vec![(CRITICAL, Some(bobs))], by_fallback.clone()),
        // Twice the same says nothing new.
        (
            vec![(CRITICAL, Some(work)), (CRITICAL, Some(work))],
            by_rule,
        ),
        (vec![(CRITICAL, None)], vec![]),
        (vec![(None, None)], by_fallback),
    ] {
        forget_her_rules(&w).await?;
        for (severity, address) in &rules {
            rule(&w, Kind::Incident, *severity, *address).await?;
        }
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        assert_eq!(
            paged_at(&w, Kind::Incident, incident).await?,
            expected,
            "{rules:?}"
        );
    }
    Ok(())
}

/// An episode may have no severity. A page about it goes by the rules of all of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_without_a_severity_goes_by_the_rules_of_every_severity() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let kind = Kind::IncidentEpisode;
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    forget_her_rules(&w).await?;
    for (severity, name) in [
        (CRITICAL, "critical"),
        (Some(Severity::Low), "low"),
        (None, "none"),
    ] {
        let address = address(&w, ADA, name).await?;
        rule(&w, kind, severity, Some(address)).await?;
    }

    let episode = w.open(kind, Severity::Low, &[policy]).await?;
    assert_eq!(paged_at(&w, kind, episode).await?, ["low"]);

    let without_severity = json!({
        "projectId": PROJECT,
        "title": "Checkout down",
        "onCallDutyPolicies": policies_json(&[policy]),
    });
    let episode = w.create_row(kind.table(), without_severity).await?;
    assert_eq!(
        paged_at(&w, kind, episode).await?,
        ["critical", "low", "none"]
    );
    Ok(())
}

/// Expo's push service, which takes every push and keeps it in `pushes`.
async fn expo(pushes: &Arc<Mutex<Vec<Value>>>) -> TestResult<ExpoPushClient> {
    let taken = Arc::clone(pushes);
    let app = Router::new().fallback(move |Json(sent): Json<Value>| async move {
        taken
            .lock()
            .extend(sent.as_array().cloned().unwrap_or_default());
        Json(json!({ "data": [{ "status": "ok", "id": "ticket" }] }))
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let receipts = format!("{base}/receipts");
    Ok(ExpoPushClient::new(format!("{base}/send"), receipts, None))
}

/// Has Ada carry one phone, which takes critical alerts or not.
async fn phone(w: &OnCallWorld, takes_critical_alerts: bool) -> TestResult<Uuid> {
    let sql = format!(r#"DELETE FROM "UserPush" WHERE "userId" = '{ADA}'"#);
    run_sql(&w.pool, sql).await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType",
               "deviceName", "isVerified", "isCriticalAlertEnabled")
           VALUES (1, $1, $2, 'ExponentPushToken[ada]', 'iOS', 'Phone', true, $3)
           RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(ADA)
    .bind(takes_critical_alerts)
    .fetch_one(&w.pool)
    .await?)
}

/// A phone that takes critical alerts gets one, unless the rule asks for an ordinary
/// notification. No rule turns them on for a phone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_only_lowers_how_loud_a_push_is() -> TestResult {
    let pushes: Arc<Mutex<Vec<Value>>> = Arc::default();
    let w = ou_testkit::or_skip!(OnCallWorld::with_phones(expo(&pushes).await?).await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    // Whether the page of a new critical incident came as a critical alert.
    let is_loud = async || -> TestResult<Vec<bool>> {
        w.open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        w.levels_paged().await?;
        w.settle().await;
        let sent = std::mem::take(&mut *pushes.lock());
        Ok(sent
            .iter()
            .map(|push| push["interruptionLevel"] == "critical")
            .collect())
    };

    for (takes_critical_alerts, level, expected) in [
        (true, Some("Critical"), true),
        (true, None, true),
        (true, Some("Standard"), false),
        (false, Some("Critical"), false),
        (false, None, false),
    ] {
        forget_her_rules(&w).await?;
        let user_push_id = phone(&w, takes_critical_alerts).await?;
        if let Some(level) = level {
            sqlx::query(
                r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                       "incidentSeverityId", "userPushId", "pushNotificationLevel",
                       "notifyAfterMinutes", "isOptOut")
                   VALUES (1, $1, $2, $3, $4, $5, $6, 0, false)"#,
            )
            .bind(PROJECT)
            .bind(ADA)
            .bind(Kind::Incident.rule_type())
            .bind(Kind::Incident.severity(Severity::Critical))
            .bind(user_push_id)
            .bind(level)
            .execute(&w.pool)
            .await?;
        } else {
            sqlx::query(
                r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                       "incidentSeverityId", "userPushId",
                       "notifyAfterMinutes", "isOptOut")
                   VALUES (1, $1, $2, $3, $4, $5, 0, false)"#,
            )
            .bind(PROJECT)
            .bind(ADA)
            .bind(Kind::Incident.rule_type())
            .bind(Kind::Incident.severity(Severity::Critical))
            .bind(user_push_id)
            .execute(&w.pool)
            .await?;
        }
        assert_eq!(
            is_loud().await?,
            [expected],
            "{takes_critical_alerts}, {level:?}"
        );
    }

    // Without a rule for the page as well.
    for takes_critical_alerts in [true, false] {
        forget_her_rules(&w).await?;
        phone(&w, takes_critical_alerts).await?;
        assert_eq!(is_loud().await?, [takes_critical_alerts]);
    }
    Ok(())
}
