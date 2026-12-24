//! What an issue that opens starts: written with the issue, and tried again until each part of it
//! is there, once (#18740, #18835).

use crate::support::{at, texts, Harness, Refusal, TestResult};
use ou_config::EnvSource;
use ou_domain_platform::data_security::evaluator::{evaluate_project, EvaluationResult};
use ou_domain_platform::data_security::jobs::EMAIL_OWNERS_JOB;
use ou_domain_platform::data_security::opened_issues::ISSUES_OPENED_JOB;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
use serde_json::{json, Value};
use sqlx::pool::PoolConnection;
use sqlx::Postgres;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// A project that has a case, an alert and an incident opened for its Critical issues, with one
/// public store of card numbers.
pub async fn harness() -> TestResult<Option<Harness>> {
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

/// What the one waiting job called `name` is told.
pub async fn job_of(h: &Harness, name: &str) -> TestResult<Value> {
    let jobs = h
        .read(&format!(
            r#"SELECT "payload"->'data' AS "data" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = '{name}'"#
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
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;

    // The cases are refused in one try, the alerts in two and the incidents in three: each is
    // tried whatever became of the others.
    let of_each = u32::try_from(critical)?;
    refuse_inserts(&h.pool, "SecurityDetection", "", of_each, PASSES).await?;
    refuse_inserts(&h.pool, "Alert", "", of_each * 2, PASSES).await?;
    refuse_inserts(&h.pool, "Incident", "", of_each * 3, PASSES).await?;
    for (attempt, detections, alerts) in [(1, 0, 0), (2, critical, 0), (3, critical, critical)] {
        let tried = h.job_on_try(ISSUES_OPENED_JOB, job.clone(), (attempt, 5));
        assert!(tried.await.is_err(), "try {attempt}");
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

/// While the server opens no alerts, or no incidents, by itself, an issue gets its case, and a job
/// looks at it again until it has the others too (#20674).
#[tokio::test]
async fn an_issue_gets_its_alert_and_incident_once_the_server_opens_them_again() -> TestResult {
    let Some(mut h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let critical = started(&h).await?.len();
    let usual = h.deps.clone();
    let no_alerts = ("DISABLE_AUTOMATIC_ALERT_CREATION", "true");
    let no_incidents = ("DISABLE_AUTOMATIC_INCIDENT_CREATION", "true");
    for (settings, alerts, incidents) in [
        (vec![no_alerts, no_incidents], 0, 0),
        (vec![no_alerts, no_incidents], 0, 0),
        (vec![no_incidents], critical, 0),
        (vec![], critical, critical),
    ] {
        h.deps = usual.clone().with_env(EnvSource::from_pairs(settings));
        assert_eq!(h.run_waiting(ISSUES_OPENED_JOB).await?, 1);
        let mut expected = each_once(critical);
        expected["alerts"] = json!(alerts);
        expected["incidents"] = json!(incidents);
        assert_eq!(written(&h).await?, expected);
    }
    assert_eq!(h.run_waiting(ISSUES_OPENED_JOB).await?, 0);
    Ok(())
}

#[tokio::test]
async fn what_somebody_resolved_or_deleted_in_the_meantime_does_not_open_again() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;
    let critical = started(&h).await?.len();

    // An issue that is no longer open starts nothing.
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved'"#])
        .await?;
    h.job(ISSUES_OPENED_JOB, job.clone()).await?;
    let none = json!({ "cases": 0, "detections": 0, "alerts": 0, "incidents": 0, "hits": null });
    assert_eq!(written(&h).await?, none);
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Open'"#])
        .await?;

    refuse_inserts(
        &h.pool,
        "Incident",
        "",
        u32::try_from(critical * 2)?,
        PASSES,
    )
    .await?;
    for (attempt, meanwhile) in [
        (
            1,
            r#"UPDATE "Alert" SET "currentAlertStateId" =
                 (SELECT "_id" FROM "AlertState" WHERE "isResolvedState")"#,
        ),
        (2, r#"UPDATE "Alert" SET "deletedAt" = now()"#),
    ] {
        let tried = h.job_on_try(ISSUES_OPENED_JOB, job.clone(), (attempt, 5));
        assert!(tried.await.is_err(), "try {attempt}");
        h.run(&[meanwhile]).await?;
    }
    h.run(&[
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
    assert_eq!(in_job(&job_of(&h, ISSUES_OPENED_JOB).await?), first.opened);

    // The one that could not open opens with the next evaluation, and is in the store's job.
    let second = evaluate_project(&h.deps, h.project, at("2026-12-17T08:10:00Z")).await?;
    assert_eq!(second.opened, 1);
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;
    assert_eq!(in_job(&job), first.opened + 1);
    let mut ids: Vec<Value> = job["issueIds"].as_array().cloned().unwrap_or_default();
    ids.sort_by_key(ToString::to_string);
    let opened: Vec<Value> = open().await?.iter().map(|row| row["id"].clone()).collect();
    assert_eq!(ids, opened);
    Ok(())
}

#[tokio::test]
async fn the_timeline_says_what_an_issue_could_not_start() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;
    let critical = started(&h).await?.len();
    refuse_inserts(&h.pool, "Alert", "", 1_000, PASSES).await?;
    // While there is another try it says nothing.
    for (attempt, lines) in [(1, 0), (2, critical)] {
        let tried = h.job_on_try(ISSUES_OPENED_JOB, job.clone(), (attempt, 2));
        assert!(tried.await.is_err(), "try {attempt}");
        let told = h
            .read(
                r#"SELECT "feedInfoInMarkdown" AS "line" FROM "DataSecurityIssueFeed"
                   WHERE "dataSecurityIssueFeedEventType" = 'AlertRaised'"#,
            )
            .await?;
        assert_eq!(told.len(), lines);
        for line in texts(&told, "line") {
            assert!(
                line.starts_with("OneUptime could not raise an alert for this issue, so nobody on call was paged about it. "),
                "{line}"
            );
        }
    }
    Ok(())
}

/// An evaluation of a project with a second store, which stands still as that one's first issue
/// opens.
struct StandsStill {
    evaluation: JoinHandle<Result<EvaluationResult, String>>,
    lock: PoolConnection<Postgres>,
}

impl StandsStill {
    async fn at_the_second_store(h: &Harness) -> TestResult<Self> {
        let second = Uuid::new_v4();
        h.run(&[
            // The newest store is judged first.
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "family", "environment", "configurationReadAt",
                       "sensitivityOverride", "posture", "createdAt")
                   SELECT '{second}', 1, "projectId", 'receipts', 'cloud:aws:receipts', "kind",
                       "provider", "family", "environment", "configurationReadAt",
                       "sensitivityOverride", "posture", "createdAt" - interval '1 day'
                   FROM "DataStore""#
            ),
            r#"CREATE FUNCTION "stand_still"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN PERFORM pg_advisory_xact_lock_shared(18835); RETURN NEW; END $$"#,
            &format!(
                r#"CREATE TRIGGER "stand_still" BEFORE INSERT ON "DataSecurityIssue" FOR EACH ROW
                   WHEN (NEW."dataStoreId" = '{second}') EXECUTE FUNCTION "stand_still"()"#
            ),
        ])
        .await?;
        let mut lock = h.pool.acquire().await?;
        sqlx::query("SELECT pg_advisory_lock(18835)")
            .execute(&mut *lock)
            .await?;
        let (deps, project) = (h.deps.clone(), h.project);
        let evaluation = tokio::spawn(async move {
            evaluate_project(&deps, project, at("2026-12-17T08:00:00Z")).await
        });
        wait_for_locks(h, r#"NOT "granted""#, true).await?;
        Ok(Self { evaluation, lock })
    }

    async fn unlock(mut lock: PoolConnection<Postgres>) -> TestResult {
        sqlx::query("SELECT pg_advisory_unlock(18835)")
            .execute(&mut *lock)
            .await?;
        Ok(())
    }

    /// Lets it go on to its end.
    async fn go_on(self) -> TestResult<EvaluationResult> {
        Self::unlock(self.lock).await?;
        Ok(self.evaluation.await??)
    }

    /// Ends it where it stands, as a server that stops does.
    async fn stop(self, h: &Harness) -> TestResult {
        self.evaluation.abort();
        assert!(self.evaluation.await.is_err(), "it had come to its end");
        Self::unlock(self.lock).await?;
        wait_for_locks(h, "true", false).await
    }
}

/// Waits until there are advisory locks of `which` in the test's database, or none.
async fn wait_for_locks(h: &Harness, which: &str, there: bool) -> TestResult {
    let sql = format!(
        r#"SELECT "pid" FROM pg_locks WHERE "locktype" = 'advisory' AND {which}
             AND "database" = (SELECT "oid" FROM pg_database WHERE "datname" = current_database())"#
    );
    for _ in 0..1_500 {
        if h.read(&sql).await?.is_empty() != there {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(format!("no change of the locks: {which}").into())
}

/// Has each of `emails` own the project's stores.
pub async fn owners(h: &Harness, emails: &[&str]) -> TestResult {
    for email in emails {
        let owner = h.member(email).await?;
        h.run(&[&format!(
            r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
               SELECT 1, "projectId", '{owner}', "_id", true FROM "DataStore""#
        )])
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn whoever_is_on_call_is_paged_before_the_projects_other_stores_are_judged() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let evaluation = StandsStill::at_the_second_store(&h).await?;
    let due = h
        .read(&format!(
            r#"SELECT "payload"->>'jobName' AS "name" FROM "ou_jobs"
               WHERE "available_at" <= now()
                 AND "payload"->>'jobName' IN ('{ISSUES_OPENED_JOB}', '{EMAIL_OWNERS_JOB}')
               ORDER BY 1"#
        ))
        .await?;
    assert_eq!(texts(&due, "name"), [EMAIL_OWNERS_JOB, ISSUES_OPENED_JOB]);
    h.run_waiting(ISSUES_OPENED_JOB).await?;
    let critical = started(&h).await?.len();
    assert!(critical > 0);
    assert_eq!(written(&h).await?, each_once(critical));
    assert_eq!(evaluation.go_on().await?.stores, 2);
    Ok(())
}

#[tokio::test]
async fn what_an_issue_starts_is_started_also_when_its_evaluation_never_ends() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    owners(&h, &["ada@example.com"]).await?;
    h.run(&[r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true"#])
        .await?;
    let evaluation = StandsStill::at_the_second_store(&h).await?;
    let open = h.read(r#"SELECT "_id" FROM "DataSecurityIssue""#).await?;
    let waiting = h
        .read(
            r#"SELECT "payload"->>'jobName' AS "name", COUNT(*) AS "count" FROM "ou_jobs"
               WHERE "payload"->>'jobName' LIKE 'DataSecurity:%' GROUP BY 1 ORDER BY 1"#,
        )
        .await?;
    assert_eq!(
        waiting,
        [
            json!({ "name": "DataSecurity:AiEvaluateIssue", "count": open.len() }),
            json!({ "name": "DataSecurity:EmailOwners", "count": 1 }),
            json!({ "name": "DataSecurity:IssuesOpened", "count": 1 }),
        ]
    );
    evaluation.stop(&h).await?;

    // The next one opens the other store's issues; those of the first start what they had not.
    h.run(&[r#"UPDATE "Project" SET "enableAutomaticDataSecurityAi" = false"#])
        .await?;
    for time in ["2026-12-17T08:10:00Z", "2026-12-17T08:20:00Z"] {
        h.evaluate(at(time)).await?;
        let mut each = each_once(started(&h).await?.len());
        // One for each store.
        each["cases"] = json!(2);
        assert_eq!(written(&h).await?, each);
        assert_eq!(h.mailbox.sent().len(), 1);
    }
    Ok(())
}

/// Whether the public store's issue is marked as told to its owners, and what its timeline says of
/// them.
async fn told(h: &Harness) -> TestResult<Vec<Value>> {
    h.read(
        r#"SELECT COALESCE(issue."isOwnerNotified", false) AS "marked", feed."feedInfoInMarkdown" AS "line"
           FROM "DataSecurityIssue" issue
           LEFT JOIN "DataSecurityIssueFeed" feed ON feed."dataSecurityIssueId" = issue."_id"
             AND feed."dataSecurityIssueFeedEventType" = 'OwnersNotified'
           WHERE issue."checkId" = 'public-read'"#,
    )
    .await
}

#[tokio::test]
async fn each_owner_is_emailed_once_and_the_timeline_says_how_many_were() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (ada, bo, cyd) = ("ada@example.com", "bo@example.com", "cyd@example.com");
    owners(&h, &[ada, bo, cyd]).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let job = job_of(&h, EMAIL_OWNERS_JOB).await?;
    h.mailbox.refuse(bo, Some(Refusal::Away));
    h.mailbox.refuse(cyd, Some(Refusal::Unknown));

    // Another try is for those who may still get it.
    for (attempt, asked) in [(1, vec![ada, bo, cyd]), (2, vec![bo])] {
        let tried = h.job_on_try(EMAIL_OWNERS_JOB, job.clone(), (attempt, 5));
        assert!(tried.await.is_err(), "try {attempt}");
        assert_eq!(h.mailbox.take_asked(), asked);
        let nothing = json!({ "marked": false, "line": null });
        assert_eq!(told(&h).await?, [nothing]);
    }

    // The mail server is back. A server that stops right after has the job done once more.
    h.mailbox.refuse(bo, None);
    for (attempt, asked) in [(3, vec![bo]), (4, vec![])] {
        let said = h
            .job_on_try(EMAIL_OWNERS_JOB, job.clone(), (attempt, 5))
            .await?;
        assert!(said.starts_with("Emailed 2 owners of store "), "{said}");
        assert_eq!(h.mailbox.take_asked(), asked);
        assert_eq!(
            told(&h).await?,
            [json!({
                "marked": true,
                "line": "2 of the store's 3 owners were emailed about this issue. OneUptime could not email the others.",
            })]
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_issue_whose_email_went_to_nobody_is_not_marked_as_told() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    owners(&h, &["ada@example.com"]).await?;
    h.mailbox.refuse("ada@example.com", Some(Refusal::Unknown));
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    h.run_waiting(EMAIL_OWNERS_JOB).await?;
    assert_eq!(
        told(&h).await?,
        [json!({
            "marked": false,
            "line": "OneUptime could not email the store's owner about this issue.",
        })]
    );
    Ok(())
}
