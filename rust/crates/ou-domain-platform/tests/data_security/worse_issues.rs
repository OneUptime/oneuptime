//! What an issue starts that becomes worse while it is open: what one as severe starts when it
//! opens, and a case, an alert and an incident once while it is open (#20437).

use crate::given_names::{connect, Account};
use crate::opened_issues::{harness, job_of, owners};
use crate::support::{at, Harness, TestResult};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::data_security::cloud::runner::read_connection;
use ou_domain_platform::data_security::content_scan::runner::ScanOutcome;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::jobs::{
    AI_EVALUATE_ISSUE_JOB, ASSESS_EXPOSURE_JOB, EMAIL_OWNERS_JOB,
};
use ou_domain_platform::data_security::opened_issues::ISSUES_OPENED_JOB;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
use serde_json::{json, Value};
use uuid::Uuid;

/// The orders in a bucket, each paid by card.
const ORDERS: &str = "order,card_number
A-1,4539 1488 0343 6467
A-2,4556 7375 8689 9855
A-3,4716 4615 8332 2103
A-4,4485 2757 4230 8327
A-5,4532 0151 1283 0366
A-6,4539 5787 6362 1486
A-7,5425 2334 3010 9903
A-8,4916 3385 0608 2832
";

/// The kinds of line in the timeline of an issue that opened Low and became Critical.
const BECAME_CRITICAL: [&str; 5] = [
    "IssueOpened",
    "SeverityChanged",
    "AlertRaised",
    "IncidentDeclared",
    "SecurityCaseOpened",
];

/// The issue of the public store: how severe it is; how many detections, alerts and incidents
/// there are about it, those that somebody deleted too; and what it adds to its store's risk.
async fn public(h: &Harness) -> TestResult<Value> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_array(issue."severity",
                  (SELECT COUNT(*) FROM "SecurityDetection" WHERE "fingerprint" = about."key"),
                  (SELECT COUNT(*) FROM "Alert" WHERE "seriesFingerprint" = about."key"),
                  (SELECT COUNT(*) FROM "Incident" WHERE "seriesFingerprint" = about."key"),
                  (SELECT MAX((source->>'points')::int)
                   FROM "SecurityEntityRisk" risk, jsonb_array_elements(risk."contributions") source
                   WHERE source->>'sourceKey' = 'data-security:public-read'))
           FROM "DataSecurityIssue" issue
           CROSS JOIN LATERAL (SELECT 'data-security-issue:' || issue."_id" AS "key") about
           WHERE issue."checkId" = 'public-read'"#,
    )
    .fetch_one(&h.pool)
    .await?)
}

async fn id_of_public(h: &Harness) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecurityIssue" WHERE "checkId" = 'public-read'"#,
    )
    .fetch_one(&h.pool)
    .await?)
}

/// The kinds of line in its timeline, the first first.
async fn timeline(h: &Harness) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT feed."dataSecurityIssueFeedEventType" FROM "DataSecurityIssueFeed" feed
           JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
           WHERE issue."checkId" = 'public-read' ORDER BY feed."createdAt""#,
    )
    .fetch_all(&h.pool)
    .await?)
}

/// A person says how sensitive what the store holds is, or that they do not know.
async fn classify(h: &Harness, sensitivity: Option<&str>) -> TestResult {
    sqlx::query(r#"UPDATE "DataStore" SET "sensitivityOverride" = $1"#)
        .bind(sensitivity)
        .execute(&h.pool)
        .await?;
    Ok(())
}

/// The project with its public store, whose issue is Low: nobody knows what the store holds.
async fn with_a_low_issue(now: DateTime<Utc>) -> TestResult<Option<Harness>> {
    let Some(h) = harness().await? else {
        return Ok(None);
    };
    classify(&h, None).await?;
    h.evaluate(now).await?;
    assert_eq!(public(&h).await?, json!(["Low", 0, 0, 0, 10]));
    Ok(Some(h))
}

/// A person changes the issue of the public store.
async fn change(h: &Harness, person: Uuid, data: Value) -> TestResult {
    let issues = find_table("DataSecurityIssue").ok_or("no such table")?;
    let data = data.as_object().cloned().ok_or("not an object")?;
    let person = InteractionProps::master_admin(Some(person.to_string()));
    let issue = id_of_public(h).await?;
    h.deps
        .service
        .update_one_by_id(issues, issue, data, None, &person)
        .await?;
    Ok(())
}

/// The risk accepted, for most of a year.
fn accepted() -> Value {
    let until = Utc::now() + Duration::days(300);
    json!({
        "status": "Accepted",
        "acceptedReason": "Prices only",
        "acceptedUntil": until.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

#[tokio::test]
async fn a_public_bucket_in_which_a_scan_finds_card_numbers_gets_its_case_and_its_alert(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.run(&[r#"DELETE FROM "DataStore""#]).await?;
    let account = Account::start(Some(ORDERS)).await?;
    let connection = connect(&h).await?;
    read_connection(
        &h.deps,
        &account.clouds,
        h.project,
        connection,
        None,
        Utc::now(),
    )
    .await?;
    h.evaluate(Utc::now()).await?;
    assert_eq!(public(&h).await?, json!(["Low", 0, 0, 0, 10]));

    let store = sqlx::query_scalar(r#"SELECT "_id" FROM "DataStore""#)
        .fetch_one(&h.pool)
        .await?;
    let scanned = account.scan(&h, store).await?;
    assert!(
        matches!(scanned, ScanOutcome::Read { findings: 1, .. }),
        "{scanned:?}"
    );
    h.evaluate(Utc::now()).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 1, 1, 1, 75]));
    assert_eq!(timeline(&h).await?, BECAME_CRITICAL);
    let cases = h.read(r#"SELECT "_id" FROM "SecurityCase""#).await?;
    assert_eq!(cases.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_issue_that_becomes_critical_more_than_once_while_it_is_open_pages_once() -> TestResult {
    let Some(h) = with_a_low_issue(at("2026-12-17T08:00:00Z")).await? else {
        return Ok(());
    };
    h.take_jobs().await?;
    for (day, sensitivity, issue, assessments) in [
        (18, "Internal", json!(["High", 0, 0, 0, 50]), 0),
        (19, "Restricted", json!(["Critical", 1, 1, 1, 75]), 1),
        (20, "Internal", json!(["High", 1, 1, 1, 75]), 0),
        (21, "Restricted", json!(["Critical", 1, 1, 1, 75]), 0),
    ] {
        classify(&h, Some(sensitivity)).await?;
        h.evaluate(at(&format!("2026-12-{day}T08:00:00Z"))).await?;
        assert_eq!(public(&h).await?, issue, "day {day}");
        let jobs = h.take_jobs().await?;
        let assessed = jobs.iter().filter(|(name, _)| name == ASSESS_EXPOSURE_JOB);
        assert_eq!(assessed.count(), assessments, "day {day}: {jobs:?}");
        // Somebody is through with what it started.
        h.run(&[
            r#"UPDATE "Alert" SET "currentAlertStateId" =
                 (SELECT "_id" FROM "AlertState" WHERE "isResolvedState")"#,
            r#"UPDATE "Incident" SET "deletedAt" = now()"#,
            r#"UPDATE "SecurityDetection" SET "deletedAt" = now()"#,
            r#"UPDATE "SecurityCase" SET "deletedAt" = now()"#,
        ])
        .await?;
    }
    let lines = [
        "IssueOpened",
        "SeverityChanged",
        "SeverityChanged",
        "AlertRaised",
        "IncidentDeclared",
        "SecurityCaseOpened",
        "SeverityChanged",
        "SeverityChanged",
    ];
    assert_eq!(timeline(&h).await?, lines);
    Ok(())
}

#[tokio::test]
async fn an_alert_that_never_went_out_goes_out_when_the_issue_becomes_critical_again() -> TestResult
{
    let Some(h) = with_a_low_issue(at("2026-12-17T08:00:00Z")).await? else {
        return Ok(());
    };
    classify(&h, Some("Restricted")).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-18T08:00:00Z")).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 0, 0, 0, 10]));

    // It is tried again, and the timeline says so when it was tried for the last time.
    let issue = id_of_public(&h).await?.to_string();
    refuse_inserts(&h.pool, "Alert", &issue, 2, PASSES).await?;
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;
    for attempt in [1, 2] {
        let tried = h.job_on_try(ISSUES_OPENED_JOB, job.clone(), (attempt, 2));
        assert!(tried.await.is_err(), "try {attempt}");
        assert_eq!(public(&h).await?, json!(["Critical", 1, 0, 1, 75]));
    }
    h.take_jobs().await?;
    let told: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "DataSecurityIssueFeed"
           WHERE "dataSecurityIssueFeedEventType" = 'AlertRaised'
             AND "dataSecurityIssueId" = $1::uuid"#,
    )
    .bind(&issue)
    .fetch_all(&h.pool)
    .await?;
    assert!(
        matches!(told.as_slice(), [line] if line.starts_with("OneUptime could not raise an alert")),
        "{told:?}"
    );

    for (day, sensitivity, issue) in [
        (19, "Internal", json!(["High", 1, 0, 1, 75])),
        (20, "Restricted", json!(["Critical", 1, 1, 1, 75])),
    ] {
        classify(&h, Some(sensitivity)).await?;
        h.evaluate(at(&format!("2026-12-{day}T08:00:00Z"))).await?;
        assert_eq!(public(&h).await?, issue, "day {day}");
    }
    Ok(())
}

#[tokio::test]
async fn an_issue_becomes_worse_with_the_job_of_what_it_starts_or_not_at_all() -> TestResult {
    let Some(h) = with_a_low_issue(at("2026-12-17T08:00:00Z")).await? else {
        return Ok(());
    };
    classify(&h, Some("Restricted")).await?;
    let issue = id_of_public(&h).await?.to_string();
    refuse_inserts(&h.pool, "ou_jobs", &issue, 1, PASSES).await?;
    h.evaluate(at("2026-12-18T08:00:00Z")).await?;
    assert_eq!(public(&h).await?, json!(["Low", 0, 0, 0, 10]));
    assert_eq!(timeline(&h).await?, ["IssueOpened"]);

    // The next evaluation has both.
    h.evaluate(at("2026-12-18T08:15:00Z")).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 1, 1, 1, 75]));
    assert_eq!(timeline(&h).await?, BECAME_CRITICAL);
    Ok(())
}

#[tokio::test]
async fn an_issue_a_person_decided_about_starts_nothing_until_they_open_it_again() -> TestResult {
    for decision in [
        accepted(),
        json!({ "status": "Not an issue", "notAnIssueReason": "Prices only" }),
    ] {
        let Some(h) = with_a_low_issue(Utc::now()).await? else {
            return Ok(());
        };
        let ada = h.member("ada@example.com").await?;
        change(&h, ada, decision.clone()).await?;
        classify(&h, Some("Restricted")).await?;
        h.evaluate(Utc::now()).await?;
        assert_eq!(public(&h).await?, json!(["Low", 0, 0, 0, 10]), "{decision}");

        change(&h, ada, json!({ "status": "Open" })).await?;
        h.evaluate(Utc::now()).await?;
        assert_eq!(
            public(&h).await?,
            json!(["Critical", 1, 1, 1, 75]),
            "{decision}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn what_an_issue_started_before_a_person_opened_it_again_does_not_keep_it_quiet() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.evaluate(Utc::now()).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 1, 1, 1, 75]));

    // The accepted risk ends its alert. Opened again by a person, it starts nothing by itself.
    let ada = h.member("ada@example.com").await?;
    change(&h, ada, accepted()).await?;
    h.evaluate(Utc::now()).await?;
    change(&h, ada, json!({ "status": "Open" })).await?;
    h.evaluate(Utc::now()).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 1, 1, 1, 75]));

    // The case and the incident are open still.
    for (sensitivity, issue) in [
        ("Internal", json!(["High", 1, 1, 1, 75])),
        ("Restricted", json!(["Critical", 1, 2, 1, 75])),
    ] {
        classify(&h, Some(sensitivity)).await?;
        h.evaluate(Utc::now()).await?;
        assert_eq!(public(&h).await?, issue, "{sensitivity}");
    }
    Ok(())
}

#[tokio::test]
async fn a_severity_set_for_the_check_counts_for_the_issues_that_are_open() -> TestResult {
    let Some(h) = with_a_low_issue(at("2026-12-17T08:00:00Z")).await? else {
        return Ok(());
    };
    h.run(&[
        r#"INSERT INTO "DataSecurityCheckSetting" ("version", "projectId", "checkId", "isEnabled", "severityOverride")
           VALUES (1, '{project}', 'public-read', true, 'Critical')"#,
    ])
    .await?;
    h.evaluate(at("2026-12-17T08:15:00Z")).await?;
    assert_eq!(public(&h).await?, json!(["Critical", 1, 1, 1, 75]));
    assert_eq!(timeline(&h).await?, BECAME_CRITICAL);
    Ok(())
}

#[tokio::test]
async fn oneuptime_ai_works_on_an_issue_that_became_worse_and_its_owners_get_no_second_email(
) -> TestResult {
    let Some(h) = with_a_low_issue(at("2026-12-17T08:00:00Z")).await? else {
        return Ok(());
    };
    owners(&h, &["ada@example.com"]).await?;
    h.run(&[r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true"#])
        .await?;
    h.take_jobs().await?;
    classify(&h, Some("Restricted")).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-18T08:00:00Z")).await?;

    let issue = json!(id_of_public(&h).await?);
    let jobs = h.take_jobs().await?;
    let about_it = |job: &str| {
        let of_job = jobs.iter().filter(|(name, _)| name == job);
        let named = of_job.filter(|(_, data)| {
            data["dataSecurityIssueId"] == issue
                || (data["issueIds"].as_array()).is_some_and(|issues| issues.contains(&issue))
        });
        named.count()
    };
    assert_eq!(about_it(ISSUES_OPENED_JOB), 1, "{jobs:?}");
    assert_eq!(about_it(AI_EVALUATE_ISSUE_JOB), 1, "{jobs:?}");
    // The email is for the issues that opened with it.
    assert!(jobs.iter().any(|(name, _)| name == EMAIL_OWNERS_JOB));
    assert_eq!(about_it(EMAIL_OWNERS_JOB), 0, "{jobs:?}");
    Ok(())
}
