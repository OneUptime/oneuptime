//! Closing a case closes its alerts where they came from (`SecurityCaseSourceAlerts.test.ts`): the
//! case's job queues one job per connection that closes alerts, a connection's job closes its
//! alerts in Google SecOps with the case's verdict, note and link and says so on the case's
//! timeline, and closing the case is what queues it.

use crate::support::{secops_key, server, text, Server, TestResult, SECOPS_INSTANCE, SECOPS_TOKEN};
use async_trait::async_trait;
use ou_db_pg::testing::Outage;
use ou_domain_platform::security_connections::source_alerts::{
    case_closed_job, SECURITY_CASE_SOURCE_ALERTS_JOB,
};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_jobs::{retry_backoff_for_attempt, PgJobQueue};
use ou_security_connectors::alert_closing::Pause;
use ou_security_connectors::testing::{answer, json_of, path_of, FakeApi};
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const FEED: &str = r#"SELECT to_jsonb(f) FROM "SecurityCaseFeed" f
                      WHERE "feedInfoInMarkdown" LIKE '%Google SecOps%' ORDER BY "createdAt""#;

/// Waits none of the pauses it is asked for.
struct NoPause;

#[async_trait]
impl Pause for NoPause {
    async fn pause(&self, _delay: Duration) {}
}

/// A Chronicle whose alert updates answer `status`, noting each update's body.
fn chronicle(status: u16, updates: Arc<Mutex<Vec<Value>>>) -> Arc<FakeApi> {
    chronicle_that(move |_| status, updates)
}

/// The same, answering for each alert what `status_of` says.
fn chronicle_that(
    status_of: impl Fn(&str) -> u16 + Send + Sync + 'static,
    updates: Arc<Mutex<Vec<Value>>>,
) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        if request.url == GOOGLE_TOKEN_URI {
            return Ok(answer(
                200,
                &json!({ "access_token": SECOPS_TOKEN, "expires_in": 3599 }),
            ));
        }
        if path_of(request).ends_with("/legacy:legacyUpdateAlert") {
            let update = json_of(request);
            let status = status_of(text(&update, "alertId"));
            updates.lock().push(update);
            let body = if status == 200 {
                json!({})
            } else {
                json!({ "error": { "code": status, "message": "quota", "status": "RESOURCE_EXHAUSTED" } })
            };
            return Ok(answer(status, &body));
        }
        Ok(answer(404, &json!({})))
    })
}

struct Case {
    id: Uuid,
    connection: Uuid,
    closed_status: Uuid,
    open_status: Uuid,
}

/// A detection of the case: the alert `uid` of the connection `from`, or a detection rule's finding.
async fn detection(server: &Server, case: Uuid, uid: &str, from: Option<Uuid>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" ("_id", "projectId", "securityCaseId", "title",
               "severity", "source", "securityEventConnectionId", "eventUid", "fingerprint",
               "eventCount", "fireCount", "firstSeenAt", "lastSeenAt", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Suspicious sign-in', 'High', $4, $5, $6, $6, 1, 1, NOW(),
                   NOW(), 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(server.project)
    .bind(case)
    .bind(if from.is_some() {
        "Connected Product"
    } else {
        "Detection Rule"
    })
    .bind(from)
    .bind(uid)
    .execute(&server.pool)
    .await?;
    Ok(())
}

/// A closed case of two Google SecOps alerts, through a connection that closes alerts, and of a
/// detection rule's finding.
async fn closed_case(server: &Server, closes: bool) -> TestResult<Case> {
    let connection = server
        .connect(
            "google-secops",
            json!({
                "region": "us",
                "instanceResourceName": SECOPS_INSTANCE,
                "closeAlertsWhenCaseCloses": closes,
            }),
            json!({ "serviceAccountJson": secops_key()? }),
        )
        .await?;
    let project = server.project;
    let closed_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "isClosedStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Closed', $3, '#22c55e', 5, false, true, 1, 'System', now(), now())"#,
    )
    .bind(closed_status)
    .bind(project)
    .bind(format!("closed-{}", project.simple()))
    .execute(&server.pool)
    .await?;
    let open_status: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseStatus" WHERE "projectId" = $1 AND "isNewStatus" = true"#,
    )
    .bind(project)
    .fetch_one(&server.pool)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId",
               "securityCasePriorityId", "verdict", "closingNote", "caseNumberWithPrefix",
               "version", "createdByActorType", "createdAt", "updatedAt")
           SELECT $1, $2, 'Phished credentials', 'Connected Product', $3, priority."_id",
                  'True Positive', 'Account reset.', 'CASE-42', 1, 'System', NOW(), NOW()
           FROM "SecurityCasePriority" priority WHERE priority."projectId" = $2"#,
    )
    .bind(id)
    .bind(project)
    .bind(closed_status)
    .execute(&server.pool)
    .await?;
    for (uid, from) in [
        ("de_1111", Some(connection)),
        ("de_2222", Some(connection)),
        ("rule-finding", None),
    ] {
        detection(server, id, uid, from).await?;
    }
    Ok(Case {
        id,
        connection,
        closed_status,
        open_status,
    })
}

fn connections(server: &Server, api: &Arc<FakeApi>) -> SecurityConnections {
    SecurityConnections::new(server.deps.clone()).with_transport(api.clone())
}

fn case_job(server: &Server, case: &Case) -> Value {
    json!({ "kind": "case", "projectId": server.project.to_string(), "securityCaseId": case.id.to_string() })
}

fn connection_job(server: &Server, case: &Case) -> Value {
    json!({
        "kind": "connection",
        "projectId": server.project.to_string(),
        "securityCaseId": case.id.to_string(),
        "connectionId": case.connection.to_string(),
    })
}

/// The jobs of this job's name queued, as their data and tries.
async fn queued(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(&format!(
            r#"SELECT jsonb_build_array("payload"->'data', "max_attempts") FROM "ou_jobs"
               WHERE "payload"->>'jobName' = '{SECURITY_CASE_SOURCE_ALERTS_JOB}' ORDER BY "id""#
        ))
        .await
}

#[tokio::test]
async fn the_cases_job_queues_one_job_per_connection_that_closes_alerts() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    let api = chronicle(200, Arc::default());
    connections(&server, &api)
        .close_source_alerts_pausing(&case_job(&server, &case), true, &NoPause)
        .await?;
    let jobs = queued(&server).await?;
    assert_eq!(jobs, [json!([connection_job(&server, &case), 7])]);
    // Nothing is asked of Google SecOps yet.
    assert!(api.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_connection_with_the_option_off_closes_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, false).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let api = chronicle(200, Arc::clone(&updates));
    let runs = connections(&server, &api);
    runs.close_source_alerts_pausing(&case_job(&server, &case), true, &NoPause)
        .await?;
    runs.close_source_alerts_pausing(&connection_job(&server, &case), true, &NoPause)
        .await?;
    assert!(queued(&server).await?.is_empty());
    assert!(updates.lock().is_empty());
    assert!(server.rows(FEED).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_connections_job_closes_its_alerts_with_the_cases_verdict_note_and_link_and_says_so_once(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let api = chronicle(200, Arc::clone(&updates));
    connections(&server, &api)
        .close_source_alerts_pausing(&connection_job(&server, &case), false, &NoPause)
        .await?;
    let updates = updates.lock().clone();
    let mut ids: Vec<&str> = updates
        .iter()
        .map(|update| text(update, "alertId"))
        .collect();
    ids.sort_unstable();
    // Only the connection's alerts, each once: not the detection rule's finding.
    assert_eq!(ids, ["de_1111", "de_2222"]);
    let feedback = &updates[0]["feedback"];
    assert_eq!(
        (
            text(feedback, "status"),
            text(feedback, "reason"),
            text(feedback, "verdict")
        ),
        ("CLOSED", "REASON_MALICIOUS", "TRUE_POSITIVE")
    );
    let comment = text(feedback, "comment");
    assert!(
        comment.starts_with("Closed in OneUptime with CASE-42 as True Positive. Account reset."),
        "{comment}"
    );
    assert!(
        comment.ends_with(&format!(
            "/{}/security-events/cases/{}",
            server.project, case.id
        )),
        "{comment}"
    );

    let feed = server.rows(FEED).await?;
    let [entry] = feed.as_slice() else {
        return Err(format!("{} timeline entries", feed.len()).into());
    };
    assert_eq!(
        text(entry, "feedInfoInMarkdown"),
        "Closed 2 alerts in **Google SecOps** through the connection **Production**."
    );
    assert_eq!(text(entry, "securityCaseFeedEventType"), "ResponseAction");
    assert_eq!(text(entry, "displayColor"), "#22c55e");
    Ok(())
}

/// The one line on the case's timeline about its alerts in Google SecOps or the product they came
/// from.
async fn said(server: &Server) -> TestResult<String> {
    let lines = server
        .rows(
            r#"SELECT to_jsonb("feedInfoInMarkdown") FROM "SecurityCaseFeed"
               WHERE "feedInfoInMarkdown" LIKE '%alert%'"#,
        )
        .await?;
    let [line] = lines.as_slice() else {
        return Err(format!("not one line on the timeline: {lines:?}").into());
    };
    Ok(line.as_str().unwrap_or_default().to_string())
}

/// However many alerts a case has, each of its jobs closes a portion of them and queues the next,
/// and the timeline says once what all of them came to (#17772).
#[tokio::test]
async fn a_case_of_many_alerts_has_them_all_closed_portion_by_portion() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    // One more, one that came twice, and one without an id.
    for uid in ["de_3333", " de_1111 ", ""] {
        detection(&server, case.id, uid, Some(case.connection)).await?;
    }
    let updates = Arc::new(Mutex::new(Vec::new()));
    let api = chronicle(200, Arc::clone(&updates));
    let runs = connections(&server, &api).with_alerts_per_close(1);

    let first = connection_job(&server, &case);
    runs.close_source_alerts_pausing(&first, false, &NoPause)
        .await?;
    let mut second = first.clone();
    second["progress"] = json!({ "after": "de_1111", "closed": 1, "notFound": 0, "refused": 0 });
    assert_eq!(queued(&server).await?, [json!([second, 7])]);
    // Tried again after it queued the next one, a job queues it no second time.
    runs.close_source_alerts_pausing(&first, false, &NoPause)
        .await?;
    assert_eq!(queued(&server).await?.len(), 1);
    assert!(server.rows(FEED).await?.is_empty());

    runs.close_source_alerts_pausing(&second, false, &NoPause)
        .await?;
    let jobs = queued(&server).await?;
    assert_eq!(jobs.len(), 2);
    assert!(server.rows(FEED).await?.is_empty());
    runs.close_source_alerts_pausing(&jobs[1][0], false, &NoPause)
        .await?;
    let ids: Vec<String> = updates
        .lock()
        .iter()
        .map(|update| text(update, "alertId").to_string())
        .collect();
    assert_eq!(ids, ["de_1111", "de_1111", "de_2222", "de_3333"]);
    assert_eq!(queued(&server).await?.len(), 2);
    assert_eq!(
        said(&server).await?,
        "Closed 3 alerts in **Google SecOps** through the connection **Production**."
    );
    Ok(())
}

/// A case that is opened again, or a connection that is turned off, between two portions: no more
/// is closed, and the timeline says how many alerts are still open (#17772).
#[tokio::test]
async fn a_closing_that_ends_between_two_portions_says_how_many_alerts_are_still_open() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let api = chronicle(200, Arc::clone(&updates));
    let runs = connections(&server, &api).with_alerts_per_close(1);
    let first = connection_job(&server, &case);
    runs.close_source_alerts_pausing(&first, false, &NoPause)
        .await?;
    let next = queued(&server).await?[0][0].clone();

    let status = |status: Uuid| {
        let pool = server.pool.clone();
        async move {
            sqlx::query(r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = $2 WHERE "_id" = $1"#)
                .bind(case.id)
                .bind(status)
                .execute(&pool)
                .await
        }
    };
    status(case.open_status).await?;
    runs.close_source_alerts_pausing(&next, false, &NoPause)
        .await?;
    assert_eq!(updates.lock().len(), 1);
    assert_eq!(
        said(&server).await?,
        "Stopped closing the case's alerts in the product they came from, because the case was opened again. It closed 1 before it stopped. 1 alert is still open there."
    );

    sqlx::query(r#"DELETE FROM "SecurityCaseFeed""#)
        .execute(&server.pool)
        .await?;
    status(case.closed_status).await?;
    sqlx::query(
        r#"UPDATE "SecurityEventConnection"
           SET "config" = "config" || '{"closeAlertsWhenCaseCloses": false}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(case.connection)
    .execute(&server.pool)
    .await?;
    runs.close_source_alerts_pausing(&next, false, &NoPause)
        .await?;
    assert_eq!(updates.lock().len(), 1);
    assert_eq!(
        said(&server).await?,
        "Stopped closing the case's alerts in the product they came from, because their connection does not close alerts any more. It closed 1 before it stopped. 1 alert is still open there."
    );
    Ok(())
}

#[tokio::test]
async fn a_failure_that_may_pass_is_handed_back_to_the_queue_and_written_on_the_last_try(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    let api = chronicle(429, Arc::default());
    let runs = connections(&server, &api);
    let failed = runs
        .close_source_alerts_pausing(&connection_job(&server, &case), false, &NoPause)
        .await;
    assert!(
        failed
            .as_ref()
            .is_err_and(|failure| failure.contains("HTTP 429")),
        "{failed:?}"
    );
    // Nothing is said yet: the queue tries again.
    assert!(server.rows(FEED).await?.is_empty());

    // On the last try it is said, with how many are still open, however few one job closes.
    runs.with_alerts_per_close(1)
        .close_source_alerts_pausing(&connection_job(&server, &case), true, &NoPause)
        .await?;
    let feed = server.rows(FEED).await?;
    let [entry] = feed.as_slice() else {
        return Err(format!("{} timeline entries", feed.len()).into());
    };
    let said = text(entry, "feedInfoInMarkdown");
    assert!(
        said.starts_with("Could not close the case's alerts in **Google SecOps** through the connection **Production**: Google SecOps is rate limiting this service account (HTTP 429)."),
        "{said}"
    );
    assert!(said.ends_with(" 2 alerts are still open there."), "{said}");
    assert_eq!(text(entry, "displayColor"), "#ef4444");
    Ok(())
}

/// From the first try of each job to its last, as long as the page on Google SecOps says: about an
/// hour (#18738).
#[tokio::test]
async fn each_job_of_a_closing_is_tried_again_for_about_an_hour_with_waits_that_grow() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let queue = PgJobQueue::new(server.pool.clone());
    queue.ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    // The case's own, the one it queues for the connection, and that one's next.
    let project = server.project.to_string();
    case_closed_job(&project, &case.id.to_string())
        .queue_on(&mut *server.pool.acquire().await?)
        .await?;
    let runs = connections(&server, &chronicle(200, Arc::default())).with_alerts_per_close(1);
    for job in [case_job(&server, &case), connection_job(&server, &case)] {
        runs.close_source_alerts_pausing(&job, false, &NoPause)
            .await?;
    }
    let jobs = server
        .rows(r#"SELECT jsonb_build_array("payload", "max_attempts") FROM "ou_jobs""#)
        .await?;
    assert_eq!(jobs.len(), 3);
    for job in jobs {
        let first = job[0][JOB_BACKOFF_DELAY_FIELD]
            .as_u64()
            .map(Duration::from_millis)
            .ok_or("a job that does not say how long it waits")?;
        let tries = i32::try_from(job[1].as_i64().unwrap_or_default())?;
        let waits: Vec<Duration> = (1..tries)
            .map(|failed| retry_backoff_for_attempt(first, Duration::MAX, failed))
            .collect();
        assert!(waits.windows(2).all(|two| two[0] < two[1]), "{waits:?}");
        let minutes = waits.iter().sum::<Duration>().as_secs() / 60;
        assert!((50..=75).contains(&minutes), "{minutes} minutes: {waits:?}");
    }
    Ok(())
}

/// Google SecOps takes so many requests an hour and no more: what it closed is not closed again,
/// and the closing goes on from there with all its tries (#18738).
#[tokio::test]
async fn a_closing_that_fails_on_the_way_goes_on_after_the_last_alert_it_closed() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    detection(&server, case.id, "de_3333", Some(case.connection)).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let is_full = Arc::new(AtomicBool::new(true));
    let status_of = {
        let is_full = Arc::clone(&is_full);
        move |alert: &str| {
            if alert != "de_1111" && is_full.load(Ordering::Relaxed) {
                429
            } else {
                200
            }
        }
    };
    let runs = connections(&server, &chronicle_that(status_of, Arc::clone(&updates)));

    // On its last try too: the product answered again.
    let first = connection_job(&server, &case);
    runs.close_source_alerts_pausing(&first, true, &NoPause)
        .await?;
    let mut next = first.clone();
    next["progress"] = json!({ "after": "de_1111", "closed": 1, "notFound": 0, "refused": 0 });
    assert_eq!(queued(&server).await?, [json!([next, 7])]);
    let is_waiting = server
        .rows(r#"SELECT to_jsonb("available_at" > NOW() + interval '30 seconds') FROM "ou_jobs""#)
        .await?;
    assert_eq!(is_waiting, [json!(true)]);
    assert!(server.rows(FEED).await?.is_empty());

    // Nothing more was closed: the queue waits, and after the last try the timeline says it.
    let failed = runs
        .close_source_alerts_pausing(&next, false, &NoPause)
        .await;
    assert!(
        failed
            .as_ref()
            .is_err_and(|failure| failure.contains("HTTP 429")),
        "{failed:?}"
    );
    assert_eq!(queued(&server).await?.len(), 1);
    assert!(server.rows(FEED).await?.is_empty());
    runs.close_source_alerts_pausing(&next, true, &NoPause)
        .await?;
    let given_up = said(&server).await?;
    assert!(
        given_up.ends_with(" It closed 1 before it stopped. 2 alerts are still open there."),
        "{given_up}"
    );
    sqlx::query(r#"DELETE FROM "SecurityCaseFeed""#)
        .execute(&server.pool)
        .await?;

    is_full.store(false, Ordering::Relaxed);
    updates.lock().clear();
    runs.close_source_alerts_pausing(&next, false, &NoPause)
        .await?;
    let ids: Vec<String> = updates
        .lock()
        .iter()
        .map(|update| text(update, "alertId").to_string())
        .collect();
    assert_eq!(ids, ["de_2222", "de_3333"]);
    assert_eq!(
        said(&server).await?,
        "Closed 3 alerts in **Google SecOps** through the connection **Production**."
    );
    Ok(())
}

/// Waiting does not make a client of settings that are none: the case says so at once (#18738).
#[tokio::test]
async fn a_connection_whose_settings_are_not_right_is_said_on_the_case_at_once() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    server
        .change(
            case.connection,
            r#""config" = "config" || '{"region": "nowhere"}'::jsonb"#,
        )
        .await?;
    let api = chronicle(200, Arc::default());
    connections(&server, &api)
        .close_source_alerts_pausing(&connection_job(&server, &case), false, &NoPause)
        .await?;
    assert!(api.requests().is_empty());
    let said = said(&server).await?;
    assert!(said.contains("Region must be a Google SecOps"), "{said}");
    assert!(said.ends_with(" 2 alerts are still open there."), "{said}");
    Ok(())
}

#[tokio::test]
async fn a_case_reopened_before_its_jobs_run_closes_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    let case = closed_case(&server, true).await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = $2 WHERE "_id" = $1"#)
        .bind(case.id)
        .bind(case.open_status)
        .execute(&server.pool)
        .await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let api = chronicle(200, Arc::clone(&updates));
    let runs = connections(&server, &api);
    runs.close_source_alerts_pausing(&case_job(&server, &case), true, &NoPause)
        .await?;
    runs.close_source_alerts_pausing(&connection_job(&server, &case), true, &NoPause)
        .await?;
    assert!(queued(&server).await?.is_empty());
    assert!(updates.lock().is_empty());
    assert!(server.rows(FEED).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn bad_ids_in_the_job_are_nothing_to_do() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let api = chronicle(200, Arc::default());
    let runs = connections(&server, &api);
    for data in [
        json!({}),
        json!({ "kind": "case", "projectId": "nope", "securityCaseId": Uuid::new_v4().to_string() }),
        json!({ "kind": "connection", "projectId": server.project.to_string(), "securityCaseId": Uuid::new_v4().to_string() }),
    ] {
        assert!(runs
            .close_source_alerts_pausing(&data, true, &NoPause)
            .await
            .is_ok());
    }
    assert!(api.requests().is_empty());
    Ok(())
}

/// From the queue to the product and the case's timeline, each job as the queue holds it (#17444).
#[tokio::test]
async fn the_worker_closes_a_closed_cases_alerts_at_the_product() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let worker = server.worker(&chronicle(200, Arc::clone(&updates))).await?;
    case_closed_job(&server.project.to_string(), &case.id.to_string())
        .queue_on(&mut *server.pool.acquire().await?)
        .await?;

    // The case's job, then the one it queued for the connection.
    let ends = worker.run(SECURITY_CASE_SOURCE_ALERTS_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_), Ok(_)]), "{ends:?}");
    let mut ids: Vec<String> = updates
        .lock()
        .iter()
        .map(|update| text(update, "alertId").to_string())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["de_1111", "de_2222"]);
    let feed = server.rows(FEED).await?;
    let said: Vec<&str> = feed
        .iter()
        .map(|entry| text(entry, "feedInfoInMarkdown"))
        .collect();
    assert_eq!(
        said,
        ["Closed 2 alerts in **Google SecOps** through the connection **Production**."]
    );
    Ok(())
}

/// Changes the case through the server's hooks.
async fn change(server: &Server, case: &Case, data: Value) -> TestResult {
    let table = ou_db_pg::metadata::find_table("SecurityCase").ok_or("no SecurityCase table")?;
    let data = data.as_object().cloned().ok_or("an object")?;
    let root = ou_db_pg::InteractionProps::root();
    let service = &server.deps.service;
    service
        .update_one_by_id(table, case.id, data, None, &root)
        .await?;
    Ok(())
}

#[tokio::test]
async fn closing_a_case_queues_the_closing_of_its_alerts_and_any_other_change_does_not(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    // Open again, through the case's own hooks, then closed through them.
    let update = |status: Uuid| {
        let data = json!({ "securityCaseStatusId": status.to_string() });
        change(&server, &case, data)
    };
    PgJobQueue::new(server.pool.clone()).ensure_schema().await?;
    update(case.open_status).await?;
    assert!(queued(&server).await?.is_empty());
    update(case.closed_status).await?;
    let jobs = queued(&server).await?;
    assert_eq!(jobs, [json!([case_job(&server, &case), 5])]);
    // Closed again: nothing more.
    update(case.closed_status).await?;
    assert_eq!(queued(&server).await?.len(), 1);
    Ok(())
}

/// The database stops answering right after a case was closed: the case has its closing date, its
/// timeline says how it was closed, with the note, and its alerts are closed at the product once
/// the database answers again (#18859).
#[tokio::test]
async fn a_case_closed_as_the_database_fails_leaves_nothing_open() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    let updates = Arc::new(Mutex::new(Vec::new()));
    let worker = server.worker(&chronicle(200, Arc::clone(&updates))).await?;
    let open = json!({ "securityCaseStatusId": case.open_status.to_string() });
    change(&server, &case, open).await?;

    let values = ["SecurityCaseStatus", "SecurityCasePriority"];
    let outage = Outage::of_reads(&server.pool, "SecurityCase", &values).await?;
    let closed = json!({
        "securityCaseStatusId": case.closed_status.to_string(),
        "verdict": "False Positive",
        "closingNote": "The help desk had tried it out.",
    });
    change(&server, &case, closed).await?;
    outage.end(&server.pool).await?;

    let id = case.id;
    let kept = server
        .rows(&format!(
            r#"SELECT to_jsonb(c) FROM "SecurityCase" c WHERE "_id" = '{id}'"#
        ))
        .await?;
    assert!(
        matches!(kept.as_slice(), [row] if row["closedAt"].is_string() && row["verdict"] == "False Positive"),
        "{kept:?}"
    );
    let line = server
        .rows(&format!(
            r#"SELECT jsonb_build_array("feedInfoInMarkdown", "moreInformationInMarkdown")
               FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = '{id}'
                 AND "securityCaseFeedEventType" = 'StatusChanged'
               ORDER BY "postedAt" DESC LIMIT 1"#
        ))
        .await?;
    assert_eq!(
        line,
        [json!([
            "✅ Closed as **False Positive**.",
            "The help desk had tried it out."
        ])]
    );

    let ends = worker.run(SECURITY_CASE_SOURCE_ALERTS_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_), Ok(_)]), "{ends:?}");
    assert_eq!(updates.lock().len(), 2);
    Ok(())
}

/// The job that finds out where a case's alerts came from is done only when the closing of all of
/// them is queued: tried again, it does so once.
#[tokio::test]
async fn the_closing_of_a_cases_alerts_is_queued_whole_or_tried_again() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let case = closed_case(&server, true).await?;
    let runs = connections(&server, &chronicle(200, Arc::default()));
    let job = case_job(&server, &case);

    let outage = Outage::of_writes(&server.pool, &["ou_jobs"]).await?;
    let failed = runs
        .close_source_alerts_pausing(&job, false, &NoPause)
        .await;
    outage.end(&server.pool).await?;
    assert!(failed.is_err(), "{failed:?}");

    runs.close_source_alerts_pausing(&job, false, &NoPause)
        .await?;
    assert_eq!(
        queued(&server).await?,
        [json!([connection_job(&server, &case), 7])]
    );
    Ok(())
}
