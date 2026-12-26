//! What an issue that opens starts elsewhere: written with the issue, and tried again until each
//! part of it is there, once (#18740).

use crate::support::{at, Harness, TestResult};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::opened_issues::ISSUES_OPENED_JOB;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
use serde_json::{json, Value};

/// A project that has a case, an alert and an incident opened for its Critical issues, with one
/// public store of card numbers.
async fn harness() -> TestResult<Option<Harness>> {
    let Some(h) = Harness::start().await? else {
        return Ok(None);
    };
    h.run(&[
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "raiseAlertsForCriticalIssues",
                                              "declareIncidentsForCriticalIssues")
           VALUES (1, '{project}', true, true)"#,
        r##"INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##,
        r##"INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order",
                                         "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, '{project}', 'Identified', 'identified', '#ff0000', 1, true, false, false),
                  (1, '{project}', 'Acknowledged', 'acknowledged', '#ffff00', 2, false, true, false),
                  (1, '{project}', 'Resolved', 'resolved', '#00ff00', 3, false, false, true)"##,
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "family", "environment", "configurationReadAt", "sensitivityOverride",
               "posture")
           VALUES (gen_random_uuid(), 1, '{project}', 'invoices', 'cloud:aws:invoices', 'AWS S3 Bucket',
               'aws', 'Object storage', 'Production', '2026-12-17T07:00:00Z', 'Restricted',
               '{"readAt": "2026-12-17T07:00:00.000Z", "publicRead": true, "blockPublicAccess": false,
                 "encryptedAtRest": true, "accessLogging": true, "versioning": true}')"#,
    ])
    .await?;
    Ok(Some(h))
}

/// What the job of the issues that opened is told.
async fn job_of(h: &Harness) -> TestResult<Value> {
    let jobs = h
        .read(&format!(
            r#"SELECT "payload"->'data' AS "data" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = '{ISSUES_OPENED_JOB}'"#
        ))
        .await?;
    match jobs.as_slice() {
        [one] => Ok(one["data"].clone()),
        jobs => Err(format!("not one job: {jobs:?}").into()),
    }
}

/// Of each Critical issue: whether it links to its case, its alert and its incident, and the lines
/// of its timeline about them.
async fn started(h: &Harness) -> TestResult<Vec<Value>> {
    h.read(
        r#"SELECT issue."securityCaseId" IS NOT NULL AS "case", issue."alertId" IS NOT NULL AS "alert",
                  issue."incidentId" IS NOT NULL AS "incident",
                  (SELECT jsonb_agg(feed."dataSecurityIssueFeedEventType" ORDER BY feed."createdAt")
                   FROM "DataSecurityIssueFeed" feed
                   WHERE feed."dataSecurityIssueId" = issue."_id"
                     AND feed."dataSecurityIssueFeedEventType"
                         IN ('SecurityCaseOpened', 'AlertRaised', 'IncidentDeclared')) AS "told"
           FROM "DataSecurityIssue" issue WHERE issue."severity" = 'Critical'"#,
    )
    .await
}

/// How many cases, detections, alerts and incidents there are, deleted ones too, and how often
/// each check counted for its store's risk.
async fn written(h: &Harness) -> TestResult<Value> {
    let rows = h
        .read(
            r#"SELECT (SELECT COUNT(*) FROM "SecurityCase") AS "cases",
                      (SELECT COUNT(*) FROM "SecurityDetection" WHERE "source" = 'Data Security') AS "detections",
                      (SELECT COUNT(*) FROM "Alert") AS "alerts",
                      (SELECT COUNT(*) FROM "Incident") AS "incidents",
                      (SELECT MAX((source->>'hits')::int) FROM "SecurityEntityRisk" risk,
                              jsonb_array_elements(risk."contributions") source) AS "hits""#,
        )
        .await?;
    Ok(rows.into_iter().next().unwrap_or_default())
}

/// What there is once each of `critical` issues started what it should, once.
fn each_once(critical: usize) -> Value {
    json!({
        "cases": 1, "detections": critical, "alerts": critical, "incidents": critical, "hits": 1,
    })
}

#[tokio::test]
async fn a_critical_issue_gets_its_case_alert_and_incident_once_the_database_takes_them(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let nothing = json!({ "case": false, "alert": false, "incident": false, "told": null });
    let critical = started(&h).await?.len();
    assert!(critical > 0);
    assert_eq!(started(&h).await?, vec![nothing; critical]);
    let job = job_of(&h).await?;

    // The cases are refused in one try, the alerts in two and the incidents in three: each is
    // tried whatever became of the others.
    let of_each = u32::try_from(critical)?;
    refuse_inserts(&h.pool, "SecurityDetection", "", of_each, PASSES).await?;
    refuse_inserts(&h.pool, "Alert", "", of_each * 2, PASSES).await?;
    refuse_inserts(&h.pool, "Incident", "", of_each * 3, PASSES).await?;
    for (detections, alerts) in [(0, 0), (critical, 0), (critical, critical)] {
        let tried = h.job(ISSUES_OPENED_JOB, job.clone()).await;
        assert!(tried.is_err(), "{tried:?}");
        let so_far = written(&h).await?;
        assert_eq!(
            (
                &so_far["detections"],
                &so_far["alerts"],
                &so_far["incidents"]
            ),
            (&json!(detections), &json!(alerts), &json!(0))
        );
    }

    // The next try has all of them, and one more adds nothing.
    for _ in 0..2 {
        h.job(ISSUES_OPENED_JOB, job.clone()).await?;
        assert_eq!(written(&h).await?, each_once(critical));
        for issue in started(&h).await? {
            assert_eq!(
                (&issue["case"], &issue["alert"], &issue["incident"]),
                (&json!(true), &json!(true), &json!(true))
            );
            assert_eq!(issue["told"].as_array().map_or(0, Vec::len), 3, "{issue}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_somebody_deleted_in_the_meantime_does_not_open_again() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let job = job_of(&h).await?;
    let critical = started(&h).await?.len();

    // An issue that is no longer open starts nothing.
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved'"#])
        .await?;
    h.job(ISSUES_OPENED_JOB, job.clone()).await?;
    let none = json!({ "cases": 0, "detections": 0, "alerts": 0, "incidents": 0, "hits": null });
    assert_eq!(written(&h).await?, none);
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Open'"#])
        .await?;

    refuse_inserts(&h.pool, "Incident", "", u32::try_from(critical)?, PASSES).await?;
    assert!(h.job(ISSUES_OPENED_JOB, job.clone()).await.is_err());
    h.run(&[
        r#"UPDATE "Alert" SET "deletedAt" = now()"#,
        r#"UPDATE "SecurityDetection" SET "deletedAt" = now()"#,
        r#"UPDATE "SecurityCase" SET "deletedAt" = now()"#,
    ])
    .await?;
    h.job(ISSUES_OPENED_JOB, job).await?;
    assert_eq!(written(&h).await?, each_once(critical));
    Ok(())
}

#[tokio::test]
async fn an_issue_opens_with_the_job_of_what_it_starts_or_not_at_all() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    refuse_inserts(&h.pool, "ou_jobs", ISSUES_OPENED_JOB, 1, PASSES).await?;
    let first = evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let open =
        || h.read(r#"SELECT to_jsonb("_id") AS "id" FROM "DataSecurityIssue" ORDER BY "_id""#);
    assert_eq!(open().await?.len(), first.opened);
    let in_job = |job: &Value| job["issueIds"].as_array().map_or(0, Vec::len);
    assert_eq!(in_job(&job_of(&h).await?), first.opened);

    // The one that could not open opens with the next evaluation, and is in the store's job.
    let second = evaluate_project(&h.deps, h.project, at("2026-12-17T08:10:00Z")).await?;
    assert_eq!(second.opened, 1);
    assert_eq!(in_job(&job_of(&h).await?), first.opened + 1);
    let mut ids: Vec<Value> = job_of(&h).await?["issueIds"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    ids.sort_by_key(ToString::to_string);
    let opened: Vec<Value> = open().await?.iter().map(|row| row["id"].clone()).collect();
    assert_eq!(ids, opened);
    Ok(())
}
