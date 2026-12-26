//! The alerts of a poll that do not all open their cases at once: which go first, when the others
//! follow, and what the connection says of them meanwhile (#17771).

use crate::common::stored_jobs::{Ended, StoredJobs};
use crate::support::{
    falcon, falcon_alert, minutes_ago, server, Server, TestResult, FALCON_SECRET,
};
use chrono::{DateTime, Utc};
use ou_domain_platform::security_connections::run::{RunOptions, RunType};
use ou_domain_platform::security_connections::run_executor::RunRequest;
use ou_domain_platform::security_threats_waiting::{
    CASES_PER_RUN, MOST_IN_LINE, OPEN_WAITING_CASES_JOB, WAITING_FOR_CASE_KEY,
};
use ou_domain_platform::security_user_erasure::records::unname_records;
use ou_domain_platform::security_user_erasure::unnaming::ErasedName;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use std::iter;
use uuid::Uuid;

/// A Falcon whose alerts open cases from Medium on.
pub(super) async fn connect(server: &Server) -> TestResult<Uuid> {
    let connection = server
        .connect(
            "crowdstrike-falcon",
            json!({ "clientId": "5c3a1f6e8b7d4c2a9e0f1b2c3d4e5f60", "cloud": "us-2" }),
            json!({ "clientSecret": FALCON_SECRET }),
        )
        .await?;
    server
        .change(connection, r#""caseMinimumSeverity" = 'Medium'"#)
        .await?;
    Ok(connection)
}

/// `count` alerts of Medium severity about web-01, and after them a critical one about db-01.
fn a_critical_alert_behind(count: usize, created: DateTime<Utc>) -> Vec<Value> {
    (0..count)
        .map(|nth| falcon_alert(&format!("c:ind:{nth}"), "medium", "web-01", created))
        .chain(iter::once(falcon_alert(
            "c:ind:critical",
            "critical",
            "db-01",
            created + chrono::Duration::minutes(1),
        )))
        .collect()
}

/// A poll of `connection`, as the schedule asks for it.
pub(super) fn poll_of(server: &Server, connection: Uuid) -> RunRequest {
    RunRequest {
        project_id: server.project,
        connection_id: connection,
        options: RunOptions {
            run_type: RunType::Poll,
            run_id: None,
            range: None,
        },
        requested_by: None,
        is_scheduled: true,
    }
}

/// Polls `connection`, whose product has `alerts`: the run's row.
pub(super) async fn polled(
    server: &Server,
    connection: Uuid,
    alerts: Vec<Value>,
) -> TestResult<Value> {
    let connections = server.connections(&falcon(alerts));
    let run = connections.enqueue(poll_of(server, connection)).await?;
    connections.execute_run(run).await?;
    let last = server.runs(connection).await?.pop();
    last.ok_or_else(|| "no run".into())
}

/// The same, for a poll that has to go well.
pub(super) async fn poll(server: &Server, connection: Uuid, alerts: Vec<Value>) -> TestResult {
    let run = polled(server, connection, alerts).await?;
    assert_eq!(run["status"], json!("success"), "{run}");
    Ok(())
}

/// The minute's job, run by a worker as the queue holds it.
pub(super) async fn a_minute_later(server: &Server) -> TestResult<Vec<Ended>> {
    let worker = StoredJobs::new(&server.deps).await?;
    let scheduled =
        json!({ "jobName": OPEN_WAITING_CASES_JOB, "isScheduledRun": true, "data": {} });
    worker.run_alone(&scheduled).await
}

pub(super) fn opened(cases: u64, sources: usize) -> Vec<Ended> {
    vec![Ok(format!(
        "Opened {cases} cases of threats that waited, from {sources} sources"
    ))]
}

/// Each case, by what it is about, with its detections: how many of which severity.
pub(super) async fn cases(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(
            r#"SELECT jsonb_build_array("groupValue", "severity", COUNT(*))
               FROM "SecurityDetection" WHERE "securityCaseId" IS NOT NULL
               GROUP BY "groupValue", "severity" ORDER BY "groupValue", "severity""#,
        )
        .await
}

/// What the page of `connection` says of the alerts that wait.
async fn said(server: &Server, connection: Uuid) -> TestResult<Value> {
    let row = server.connection(connection).await?;
    Ok(row["lastPollResult"][WAITING_FOR_CASE_KEY].clone())
}

/// Leaves `count` threats about `host` in the line of `source`, as a run before did.
async fn leave(
    server: &Server,
    source: Uuid,
    (name, severity): (&str, i32),
    host: &str,
    count: i64,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "ou_threats_waiting"
               ("source_id", "project_id", "fingerprint", "severity", "signal")
           SELECT $1, $2, $5 || ' ' || nth, $4, jsonb_build_object(
               'project_id', $2, 'source', 'Connected Product', 'fingerprint', $5 || ' ' || nth,
               'firing_key', $5 || ' ' || nth, 'title', 'Credential dumping — ' || $5,
               'severity', $3, 'event_count', 1, 'group_value', $5, 'seen_at', now(),
               'entities', jsonb_build_array(jsonb_build_object('type', 'Host', 'value', $5))
           )::text
           FROM generate_series(1, $6) nth"#,
    )
    .bind(source)
    .bind(server.project)
    .bind(name)
    .bind(severity)
    .bind(host)
    .bind(count)
    .execute(&server.pool)
    .await?;
    Ok(())
}

/// Those that wait, by the severity they have in the line.
pub(super) async fn waiting(server: &Server) -> TestResult<Vec<Value>> {
    server
        .rows(
            r#"SELECT jsonb_build_array("severity", COUNT(*), SUM("tries"))
               FROM "ou_threats_waiting" GROUP BY "severity" ORDER BY "severity""#,
        )
        .await
}

#[tokio::test]
async fn the_most_severe_alert_of_a_poll_opens_its_case_first_and_the_others_a_minute_later(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    // It was polled before.
    let cursor = ou_security_connectors::iso(minutes_ago(30));
    server
        .change(connection, &format!(r#""cursor" = '{cursor}'"#))
        .await?;
    let polled = Utc::now();
    let alerts = a_critical_alert_behind(CASES_PER_RUN + 5, minutes_ago(20));
    poll(&server, connection, alerts.clone()).await?;
    assert_eq!(
        cases(&server).await?,
        [
            json!(["db-01", "Critical", 1]),
            json!(["web-01", "Medium", CASES_PER_RUN - 1])
        ]
    );
    let page = said(&server, connection).await?;
    assert_eq!(
        (&page["count"], &page["leftOut"]),
        (&json!(6), &json!(0)),
        "{page}"
    );
    let since = page["since"].as_str().ok_or("since when")?;
    let since = DateTime::parse_from_rfc3339(since)?;
    // To the millisecond.
    assert!(since >= polled - chrono::Duration::milliseconds(1) && since <= Utc::now());

    // The next poll finds nothing new, and does not forget those that wait.
    poll(&server, connection, alerts).await?;
    assert_eq!(said(&server, connection).await?, page);

    // They join the case of their host.
    assert_eq!(a_minute_later(&server).await?, opened(0, 1));
    assert_eq!(
        cases(&server).await?,
        [
            json!(["db-01", "Critical", 1]),
            json!(["web-01", "Medium", CASES_PER_RUN + 5])
        ]
    );
    let result = &server.connection(connection).await?["lastPollResult"];
    assert_eq!(result.get(WAITING_FOR_CASE_KEY), None, "{result}");
    assert_eq!(result["ingestedCount"], json!(0), "{result}");
    assert_eq!(a_minute_later(&server).await?, opened(0, 0));
    Ok(())
}

/// The first poll looks back, and finds what is long dealt with.
#[tokio::test]
async fn of_the_alerts_from_before_a_product_was_connected_the_200_most_severe_open_cases(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    let alerts = a_critical_alert_behind(CASES_PER_RUN + 5, minutes_ago(20));
    poll(&server, connection, alerts).await?;
    let first = [
        json!(["db-01", "Critical", 1]),
        json!(["web-01", "Medium", CASES_PER_RUN - 1]),
    ];
    assert_eq!(cases(&server).await?, first);
    assert_eq!(said(&server, connection).await?, Value::Null);
    assert_eq!(a_minute_later(&server).await?, opened(0, 0));
    assert_eq!(cases(&server).await?, first);
    Ok(())
}

#[tokio::test]
async fn a_full_line_makes_room_for_what_is_more_severe_and_says_how_many_it_left_out() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    let cursor = ou_security_connectors::iso(minutes_ago(30));
    server
        .change(connection, &format!(r#""cursor" = '{cursor}'"#))
        .await?;
    leave(&server, connection, ("Medium", 3), "web-02", MOST_IN_LINE).await?;
    let alerts = a_critical_alert_behind(2, minutes_ago(20));
    poll(&server, connection, alerts).await?;
    // It brought three, and the three that go first are the critical one and two that waited.
    assert_eq!(
        cases(&server).await?,
        [
            json!(["db-01", "Critical", 1]),
            json!(["web-02", "Medium", 2])
        ]
    );
    let page = said(&server, connection).await?;
    // Its two others found no place, nor did the last of those that waited.
    assert_eq!(
        (&page["count"], &page["leftOut"]),
        (&json!(MOST_IN_LINE - 3), &json!(3)),
        "{page}"
    );
    Ok(())
}

#[tokio::test]
async fn a_threat_opens_no_case_any_more_once_its_source_says_so() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let [opens, is_off, is_gone] = [
        connect(&server).await?,
        connect(&server).await?,
        connect(&server).await?,
    ];
    for source in [opens, is_off, is_gone] {
        let host = source.to_string();
        leave(&server, source, ("Medium", 3), &host, 2).await?;
        leave(&server, source, ("High", 4), &format!("{host}-db"), 1).await?;
    }
    server
        .change(opens, r#""caseMinimumSeverity" = 'High'"#)
        .await?;
    server.change(is_off, r#""isEnabled" = false"#).await?;
    server.change(is_gone, r#""deletedAt" = now()"#).await?;
    assert_eq!(a_minute_later(&server).await?, opened(1, 3));
    assert_eq!(
        cases(&server).await?,
        [json!([format!("{opens}-db"), "High", 1])]
    );
    // Those of the one that is off wait until it is on again.
    assert_eq!(
        waiting(&server).await?,
        [json!([3, 2, 0]), json!([4, 1, 0])]
    );
    server.change(is_off, r#""isEnabled" = true"#).await?;
    assert_eq!(a_minute_later(&server).await?, opened(2, 1));
    assert!(waiting(&server).await?.is_empty());

    // For a week at most.
    leave(&server, is_off, ("High", 4), "web-03", 1).await?;
    server
        .rows(r#"UPDATE "ou_threats_waiting" SET "arrived_at" = now() - INTERVAL '8 days' RETURNING '1'::jsonb"#)
        .await?;
    assert_eq!(a_minute_later(&server).await?, opened(0, 1));
    assert!(waiting(&server).await?.is_empty());
    assert_eq!(cases(&server).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_threat_that_cannot_be_recorded_holds_up_no_other_and_is_given_up_in_the_end(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    leave(&server, connection, ("Critical", 5), "db-01", 1).await?;
    server
        .rows(r#"UPDATE "ou_threats_waiting" SET "signal" = 'not JSON' RETURNING '1'::jsonb"#)
        .await?;
    leave(&server, connection, ("Medium", 3), "web-01", 1).await?;
    assert_eq!(a_minute_later(&server).await?, opened(1, 1));
    assert_eq!(cases(&server).await?, [json!(["web-01", "Medium", 1])]);
    assert_eq!(waiting(&server).await?, [json!([5, 1, 1])]);
    assert_eq!(said(&server, connection).await?["count"], json!(1));
    // It is not due again before five minutes are over.
    assert_eq!(a_minute_later(&server).await?, opened(0, 0));

    server
        .rows(
            r#"UPDATE "ou_threats_waiting" SET "tries" = 9,
                   "taken_at" = now() - INTERVAL '6 minutes' RETURNING '1'::jsonb"#,
        )
        .await?;
    assert_eq!(a_minute_later(&server).await?, opened(0, 1));
    assert!(waiting(&server).await?.is_empty());
    assert_eq!(said(&server, connection).await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn an_erased_person_is_named_by_no_case_that_opens_later() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    leave(&server, connection, ("High", 4), "alice", 1).await?;
    leave(&server, connection, ("High", 4), "web-01", 1).await?;
    let names = [ErasedName {
        named: "alice".to_string(),
        hashed: "[HASHED:1f2e]".to_string(),
    }];
    unname_records(
        &server.pool,
        &server.deps.service,
        "connections-test-encryption-secret-0123456789",
        server.project,
        &names,
        Utc::now(),
        &JobDeadline::none(),
    )
    .await?;
    assert_eq!(a_minute_later(&server).await?, opened(2, 1));
    let titles = server
        .rows(r#"SELECT to_jsonb("title") FROM "SecurityCase" ORDER BY "title""#)
        .await?;
    assert_eq!(
        titles,
        [
            json!("Credential dumping — [HASHED:1f2e]"),
            json!("Credential dumping — web-01")
        ]
    );
    assert_eq!(
        cases(&server).await?,
        [
            json!(["[HASHED:1f2e]", "High", 1]),
            json!(["web-01", "High", 1])
        ]
    );
    Ok(())
}
