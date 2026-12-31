//! The two jobs: what a tick queues, and what each run leaves on its row, its connection and in
//! the project's security events.

use crate::support::{
    falcon, falcon_alert, falcon_by_window, minutes_ago, okta, okta_event, secops,
    secops_detection, secops_key, server, text, Server, TestResult, FALCON_SECRET, OKTA_TOKEN,
    OKTA_URL, SECOPS_INSTANCE, SECOPS_TOKEN,
};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::security_connections::platform_health::SCHEDULER_JOB;
use ou_domain_platform::security_connections::run::{RunOptions, RunType};
use ou_domain_platform::security_connections::run_executor::{
    NotQueued, RunRequest, TickSummary, RUN_JOB,
};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_detection::SecurityDetectionAndOpsExecutor;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, REFUSED};
use ou_security_connectors::testing::{answer, path_of, query_of, FakeApi};
use ou_security_connectors::{iso, CheckStatus, ConnectorSettings, Provider};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor as _};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use uuid::Uuid;

const BUSY: &str =
    "This connection already has a queued or running operation. Open run history for its progress.";

fn moment(value: &Value, key: &str) -> TestResult<DateTime<Utc>> {
    let text = text(value, key);
    let text = if text.ends_with('Z') || text.contains('+') {
        text.to_string()
    } else {
        format!("{text}Z")
    };
    Ok(DateTime::parse_from_rfc3339(&text)
        .map_err(|error| format!("{key} {text}: {error}"))?
        .with_timezone(&Utc))
}

fn asks(server: &Server, connection: Uuid, options: RunOptions) -> RunRequest {
    RunRequest {
        project_id: server.project,
        connection_id: connection,
        options,
        requested_by: None,
        is_scheduled: false,
    }
}

/// Queues what is due and carries it out, as a minute of the schedule does.
async fn tick(server: &Server, connections: &SecurityConnections) -> TestResult<TickSummary> {
    let tick = connections.enqueue_due_connections().await?;
    let queued = server
        .rows(
            r#"SELECT to_jsonb(r."_id") FROM "SecurityEventConnectionRun" r
               WHERE "status" = 'queued' ORDER BY "createdAt""#,
        )
        .await?;
    for run in queued {
        connections
            .execute_run(Uuid::parse_str(run.as_str().unwrap_or_default())?)
            .await?;
    }
    Ok(tick)
}

#[tokio::test]
async fn a_due_connection_is_polled_and_what_is_new_is_stored_once() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let (first, second) = (minutes_ago(90), minutes_ago(30));
    let api = okta(vec![okta_event("A1", first), okta_event("B2", second)]);
    let connections = server.connections(&api);

    let tick_of = connections.enqueue_due_connections().await?;
    assert_eq!((tick_of.queued, tick_of.busy, tick_of.failed), (1, 0, 0));
    // The job names its run and no more: what is in the queue's table is no credential.
    let run = server.runs(connection).await?.pop().unwrap_or_default();
    let queued = server
        .rows(r#"SELECT jsonb_build_array("payload", "max_attempts") FROM "ou_jobs""#)
        .await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0][0]["jobName"],
        "SecurityEvents:RunSecurityEventConnection"
    );
    assert_eq!(queued[0][0]["data"], json!({ "runId": run["_id"] }));
    assert_eq!(queued[0][1], 3);
    // Still due while it waits, and not queued again.
    let again = connections.enqueue_due_connections().await?;
    assert_eq!((again.queued, again.busy), (0, 1));

    tick(&server, &connections).await?;
    let runs = server.runs(connection).await?;
    let [run] = runs.as_slice() else {
        return Err(format!("{} runs", runs.len()).into());
    };
    assert_eq!(
        (text(run, "type"), text(run, "status")),
        ("poll", "success")
    );
    assert_eq!(run["request"], json!({ "type": "poll", "scheduled": true }));
    let result = &run["result"];
    assert_eq!(result["fetchedCount"], 2);
    assert_eq!(
        (&result["ingestedCount"], &result["duplicateCount"]),
        (&json!(2), &json!(0))
    );
    let checks: Vec<&str> = result["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|check| text(check, "key"))
        .collect();
    assert_eq!(checks, ["configuration", "read", "import"]);

    let events = server.events().await?;
    let uids: Vec<&str> = events.iter().map(|event| text(event, "eventUid")).collect();
    assert_eq!(uids, ["A1", "B2"]);
    let attributes = &events[0]["attributes"];
    assert_eq!(
        attributes["oneuptime.security_connection.id"],
        json!(connection.to_string())
    );
    assert_eq!(attributes["oneuptime.security_connection.provider"], "okta");
    assert_eq!(text(&events[0], "principalUser"), "alice@example.com");
    assert_eq!(text(&events[0], "className"), "Authentication");

    // The first poll read a day, to its end: the next goes on from there.
    let row = server.connection(connection).await?;
    let request = &api.requests()[0];
    let asked = |name: &str| query_of(request, name).unwrap_or_default();
    assert_eq!(text(&row, "cursor"), asked("until"));
    let window = json!({ "since": asked("since"), "until": asked("until") });
    assert_eq!(
        moment(&window, "until")? - moment(&window, "since")?,
        Duration::days(1)
    );
    assert_eq!(row["lastError"], Value::Null);
    for column in [
        "lastPolledAt",
        "lastSuccessfulPollAt",
        "lastEventIngestedAt",
    ] {
        assert!(moment(&row, column)? > minutes_ago(5), "{column}");
    }

    // Not due for five minutes; then read from Okta's overlap before where it got to.
    assert_eq!(tick(&server, &connections).await?.queued, 0);
    server
        .change(
            connection,
            r#""lastPolledAt" = NOW() - INTERVAL '5 minutes'"#,
        )
        .await?;
    assert_eq!(tick(&server, &connections).await?.queued, 1);
    let next = api.requests().pop().ok_or("no request")?;
    let next = json!({ "since": query_of(&next, "since").unwrap_or_default() });
    assert_eq!(
        moment(&window, "until")? - moment(&next, "since")?,
        Duration::minutes(5)
    );
    // What it returns again is not stored again.
    let runs = server.runs(connection).await?;
    let result = &runs[1]["result"];
    assert_eq!(text(&runs[1], "status"), "success");
    assert_eq!(
        (&result["ingestedCount"], &result["duplicateCount"]),
        (&json!(0), &json!(2))
    );
    assert_eq!(server.events().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn what_a_poll_stores_is_handed_to_the_rules_that_run_in_real_time() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    // A rule of the project's that runs in real time, about who signs in.
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "shouldCreateAlert", "shouldCreateIncident", "shouldWriteDetectionFinding",
               "shouldCreateCase", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Alice signs in', $3, true, true, 5, 'principalUser', 1,
                     true, false, true, true, 'System', NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(server.project)
    .bind("title: Alice\ndetection:\n  s: {user: alice@example.com}\n  condition: s")
    .execute(&server.pool)
    .await?;
    let api = okta(vec![okta_event("A1", minutes_ago(30))]);
    tick(&server, &server.connections(&api)).await?;

    let events = server.events().await?;
    let [event] = events.as_slice() else {
        return Err(format!("{} events", events.len()).into());
    };
    // Queued for the rule, to be judged a few seconds later once ClickHouse can read the event.
    let queued = server
        .rows(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
        )
        .await?;
    let [job] = queued.as_slice() else {
        return Err(format!("{} real-time jobs", queued.len()).into());
    };
    let data = &job["data"];
    assert_eq!(data["projectId"], json!(server.project.to_string()));
    let ids: Vec<&str> = data["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|candidate| text(candidate, "id"))
        .collect();
    assert_eq!(ids, [text(event, "_id")]);
    let rules: Vec<&str> = data["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|screened| text(screened, "ruleId"))
        .collect();
    assert_eq!(rules, [rule.to_string()]);

    // What is not stored again is not screened again.
    server
        .change(
            connection,
            r#""lastPolledAt" = NOW() - INTERVAL '5 minutes'"#,
        )
        .await?;
    tick(&server, &server.connections(&api)).await?;
    let again = server
        .rows(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
        )
        .await?;
    assert_eq!(again.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_poll_the_product_refuses_says_why_and_keeps_its_place() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let cursor = iso(minutes_ago(10));
    server
        .change(connection, &format!(r#""cursor" = '{cursor}'"#))
        .await?;
    // Okta says the token back, as a proxy's error page might.
    let api = FakeApi::new(|request, _| {
        let said = request.header_value("authorization").unwrap_or_default();
        Ok(answer(
            401,
            &json!({ "errorCode": "E0000011", "errorSummary": format!("Invalid token provided: {said}") }),
        ))
    });
    tick(&server, &server.connections(&api)).await?;

    let runs = server.runs(connection).await?;
    let row = server.connection(connection).await?;
    assert_eq!(text(&runs[0], "status"), "failed");
    let error = text(&runs[0], "error");
    assert!(error.contains("401"), "{error}");
    assert_eq!(text(&row, "lastError"), error);
    assert_eq!(text(&row, "cursor"), cursor);
    assert_eq!(row["lastSuccessfulPollAt"], Value::Null);
    assert!(moment(&row, "lastPolledAt")? > minutes_ago(5));
    // The credential is on neither row.
    let mut kept = row.clone();
    kept["secrets"] = Value::Null;
    for written in [&runs[0], &kept] {
        assert!(!written.to_string().contains(OKTA_TOKEN), "{written}");
    }
    assert!(server.events().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_alert_opens_its_case_and_adds_to_the_risk_of_who_it_names() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server
        .connect(
            "crowdstrike-falcon",
            json!({ "clientId": "5c3a1f6e8b7d4c2a9e0f1b2c3d4e5f60", "cloud": "us-2" }),
            json!({ "clientSecret": FALCON_SECRET }),
        )
        .await?;
    let api = falcon_by_window(vec![
        falcon_alert("c:ind:1", "high", "web-01", minutes_ago(30 * 60)),
        falcon_alert("c:ind:2", "low", "web-02", minutes_ago(29 * 60)),
    ]);
    let connections = server.connections(&api);

    // Alerts from before the day that the first poll reads, imported by a person: events, and no
    // case to work on.
    let now = Utc::now();
    let backfill = RunOptions {
        run_type: RunType::Backfill,
        run_id: None,
        range: Some((now - Duration::hours(48), now)),
    };
    let run = connections
        .enqueue(asks(&server, connection, backfill))
        .await?;
    connections.execute_run(run).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[0], "status"), "success", "{}", runs[0]);
    assert_eq!(server.events().await?.len(), 2);
    let cases = r#"SELECT to_jsonb(c) FROM "SecurityCase" c ORDER BY "createdAt""#;
    assert!(server.rows(cases).await?.is_empty());
    let row = server.connection(connection).await?;
    assert_eq!(
        (&row["cursor"], &row["lastPolledAt"]),
        (&Value::Null, &Value::Null)
    );
    assert!(moment(&row, "lastEventIngestedAt")? > minutes_ago(5));

    // Two the poll finds new: the High one opens a case, from the connection's Open Cases From.
    let api = falcon(vec![
        falcon_alert("c:ind:1", "high", "web-01", minutes_ago(30 * 60)),
        falcon_alert("c:ind:3", "high", "db-01", minutes_ago(20)),
        falcon_alert("c:ind:4", "low", "db-02", minutes_ago(10)),
    ]);
    tick(&server, &server.connections(&api)).await?;
    let runs = server.runs(connection).await?;
    let result = &runs[1]["result"];
    assert_eq!(
        (&result["ingestedCount"], &result["duplicateCount"]),
        (&json!(2), &json!(1))
    );
    let cases = server.rows(cases).await?;
    let [case] = cases.as_slice() else {
        return Err(format!("{} cases: {cases:?}", cases.len()).into());
    };
    assert!(text(case, "title").contains("Credential dumping"), "{case}");
    assert!(case["entities"].to_string().contains("db-01"), "{case}");

    // Both add to the risk of who they name, the low one for less.
    let risks = server
        .rows(
            r#"SELECT jsonb_build_array("entityType", "entityValue", "riskScore")
               FROM "SecurityEntityRisk" ORDER BY "entityType", "entityValue""#,
        )
        .await?;
    assert_eq!(
        risks,
        [
            json!(["Host", "db-01", 50]),
            json!(["Host", "db-02", 10]),
            json!(["User", "alice", 50])
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_preview_reads_the_range_picked_and_stores_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let before = server.connection(connection).await?;
    let api = okta(vec![okta_event("A1", minutes_ago(90))]);
    let connections = server.connections(&api);
    let range = (minutes_ago(180), minutes_ago(60));
    let preview = RunOptions {
        run_type: RunType::Preview,
        run_id: None,
        range: Some(range),
    };
    let run = connections
        .enqueue(asks(&server, connection, preview))
        .await?;
    connections.execute_run(run).await?;

    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[0], "status"), "success");
    assert_eq!(runs[0]["result"]["fetchedCount"], 1);
    assert_eq!(runs[0]["result"]["samples"][0]["id"], "A1");
    let request = &api.requests()[0];
    assert_eq!(query_of(request, "since"), Some(iso(range.0)));
    assert_eq!(query_of(request, "until"), Some(iso(range.1)));
    assert!(server.events().await?.is_empty());
    assert_eq!(server.connection(connection).await?, before);
    Ok(())
}

#[tokio::test]
async fn a_run_that_read_less_than_its_window_goes_on_from_there_next() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    server
        .change(
            connection,
            &format!(r#""cursor" = '{}'"#, iso(minutes_ago(120))),
        )
        .await?;
    // A page after each page, for as long as it is asked: twenty are read, a minute apart.
    let api = FakeApi::new(|_, before| {
        let published = minutes_ago(100 - i64::try_from(before).unwrap_or(0));
        let next = format!("<{OKTA_URL}/api/v1/logs?after=p{before}>; rel=\"next\"");
        Ok(ou_security_connectors::testing::with_header(
            answer(200, &json!([okta_event(&format!("E{before}"), published)])),
            "Link",
            &next,
        ))
    });
    tick(&server, &server.connections(&api)).await?;
    let row = server.connection(connection).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[0], "status"), "partial");
    let events = server.events().await?;
    let last = events.last().ok_or("no events")?;
    assert_eq!(events.len(), api.requests().len());
    assert!(api.requests().len() > 1);
    // Past the cursor, to the last it read; what is unread is said, and is no successful poll.
    assert!(
        (moment(&row, "cursor")?
            - moment(
                &json!({ "time": text(last, "time").replace(' ', "T") }),
                "time"
            )?)
        .abs()
            < Duration::seconds(1)
    );
    assert!(text(&row, "lastError").contains("the next poll resumes from there"));
    assert_eq!(row["lastSuccessfulPollAt"], Value::Null);
    assert!(moment(&row, "lastEventIngestedAt")? > minutes_ago(5));
    Ok(())
}

#[tokio::test]
async fn a_google_secops_poll_imports_its_detections_once_and_moves_on() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let key = secops_key()?;
    let connection = server
        .connect(
            "google-secops",
            json!({ "region": "us", "instanceResourceName": SECOPS_INSTANCE }),
            json!({ "serviceAccountJson": key }),
        )
        .await?;
    // Made half an hour ago, of what happened an hour before: read by when Google made it.
    let api = secops(vec![secops_detection(
        "de_2f9c4a6e",
        minutes_ago(30),
        minutes_ago(90),
    )]);
    let connections = server.connections(&api);
    tick(&server, &connections).await?;

    let runs = server.runs(connection).await?;
    let [run] = runs.as_slice() else {
        return Err(format!("{} runs", runs.len()).into());
    };
    assert_eq!(
        (text(run, "type"), text(run, "status")),
        ("poll", "success")
    );
    let result = &run["result"];
    assert_eq!(
        (&result["fetchedCount"], &result["ingestedCount"]),
        (&json!(1), &json!(1))
    );
    let passes: Vec<&str> = result["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|check| text(check, "key"))
        .filter(|key| key.starts_with("read-"))
        .collect();
    assert_eq!(
        passes,
        [
            "read-rule-detections",
            "read-curated-detections",
            "read-alerts-view"
        ]
    );
    let events = server.events().await?;
    let [event] = events.as_slice() else {
        return Err(format!("{} events", events.len()).into());
    };
    assert_eq!(text(event, "eventUid"), "de_2f9c4a6e");
    assert_eq!(text(event, "className"), "Detection Finding");
    assert_eq!(
        (text(event, "vendorName"), text(event, "productName")),
        ("Google", "Google SecOps")
    );
    assert_eq!(text(event, "severityName"), "High");
    assert_eq!(text(event, "principalHost"), "ws-042");
    assert_eq!(
        event["attributes"]["oneuptime.security_connection.provider"],
        "google-secops"
    );
    // Google was signed in to with the pasted key, and asked with the token it gave.
    let requests = api.requests();
    assert_eq!(requests[0].url, "https://oauth2.googleapis.com/token");
    let signed = format!("Bearer {SECOPS_TOKEN}");
    assert!(requests[1..]
        .iter()
        .all(|request| request.header_value("Authorization") == Some(signed.as_str())));
    let row = server.connection(connection).await?;
    assert_eq!(row["lastError"], Value::Null);
    assert!(moment(&row, "lastSuccessfulPollAt")? > minutes_ago(5));
    assert!(!run.to_string().contains("PRIVATE KEY"));

    // What Google returns again is not stored again.
    server
        .change(
            connection,
            r#""lastPolledAt" = NOW() - INTERVAL '5 minutes'"#,
        )
        .await?;
    tick(&server, &connections).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[1], "status"), "success");
    assert_eq!(
        (
            &runs[1]["result"]["ingestedCount"],
            &runs[1]["result"]["duplicateCount"]
        ),
        (&json!(0), &json!(1))
    );
    assert_eq!(server.events().await?.len(), 1);
    Ok(())
}

/// From the schedule to the stored events, each job as the queue holds it (#17444).
#[tokio::test]
async fn a_connection_that_is_due_has_its_events_after_the_worker_ran() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let api = okta(vec![okta_event("A1", minutes_ago(10))]);
    let worker = server.worker(&api).await?;

    let scheduled = json!({ "jobName": SCHEDULER_JOB, "isScheduledRun": true, "data": {} });
    let polled = worker.run_alone(&scheduled).await?;
    let queued = server.runs(connection).await?;
    assert_eq!(queued.len(), 1, "{polled:?}");
    assert_eq!(text(&queued[0], "status"), "queued");

    let run = text(&queued[0], "_id");
    assert_eq!(
        worker.run(RUN_JOB).await?,
        [Ok(format!(
            "Carried out the security event connection run {run}"
        ))]
    );
    let events = server.events().await?;
    let [event] = events.as_slice() else {
        return Err(format!("{} events", events.len()).into());
    };
    assert_eq!(text(event, "eventUid"), "A1");
    let runs = server.runs(connection).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(text(&runs[0], "status"), "success");
    assert_eq!(runs[0]["result"]["ingestedCount"], json!(1));
    let row = server.connection(connection).await?;
    assert_eq!(row["lastError"], Value::Null);
    assert!(moment(&row, "lastSuccessfulPollAt")? > minutes_ago(5));
    Ok(())
}

#[tokio::test]
async fn a_connection_whose_settings_no_longer_pass_fails_its_runs_and_keeps_its_place(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    // A key that is no key, as one carried over from before today's rules can be.
    let connection = server
        .connect(
            "google-secops",
            json!({ "region": "us", "instanceResourceName": "projects/p/locations/us/instances/i" }),
            json!({ "serviceAccountJson": "{}" }),
        )
        .await?;
    let cursor = iso(minutes_ago(60 * 24 * 3));
    server
        .change(connection, &format!(r#""cursor" = '{cursor}'"#))
        .await?;

    // Through the jobs themselves, as the worker runs them.
    let executor = SecurityDetectionAndOpsExecutor::new(server.deps.clone());
    let carry_out = async |name: &str, payload: Value, attempt: i32| {
        let spec = find_job_spec(name, false).ok_or("no such job")?;
        let entry = json!({ "jobName": name, "data": payload });
        let context = WorkerJobContext::new(name, QueueName::Worker, entry, JobDeadline::none())
            .with_attempt(attempt, 3);
        executor
            .execute(spec, &context)
            .await
            .map_err(|error| error.to_string())
    };
    let polled = carry_out(SCHEDULER_JOB, json!({}), 1).await?;
    assert_eq!(polled.records_processed, 1);
    let queued = server.runs(connection).await?;
    carry_out(RUN_JOB, json!({ "runId": queued[0]["_id"] }), 1).await?;

    let runs = server.runs(connection).await?;
    let said = "Service account JSON must contain client_email and private_key as strings.";
    assert_eq!(
        (text(&runs[0], "status"), text(&runs[0], "error")),
        ("failed", said)
    );
    let row = server.connection(connection).await?;
    assert_eq!(text(&row, "lastError"), said);
    assert_eq!(text(&row, "cursor"), cursor);
    assert_eq!(row["lastSuccessfulPollAt"], Value::Null);

    let no_run = carry_out(RUN_JOB, json!({ "connectionId": connection }), 1).await;
    assert_eq!(
        no_run.err().as_deref(),
        Some("job failed: A valid security event connection operation ID is required.")
    );
    // A run that ended is not done again.
    carry_out(RUN_JOB, json!({ "runId": queued[0]["_id"] }), 2).await?;
    assert_eq!(server.runs(connection).await?, runs);
    Ok(())
}

#[tokio::test]
async fn a_connection_has_one_run_in_flight_until_it_is_given_up_on() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let api = okta(Vec::new());
    let connections = server.connections(&api);
    let test = RunOptions {
        run_type: RunType::Test,
        ..RunOptions::POLL
    };
    let first = connections.enqueue(asks(&server, connection, test)).await?;
    let refused = connections
        .enqueue(asks(&server, connection, RunOptions::POLL))
        .await;
    assert_eq!(refused, Err(NotQueued::Busy));
    assert_eq!(NotQueued::Busy.to_string(), BUSY);

    // Nothing was written to it for twenty minutes: no worker will finish it.
    let idle = |minutes: u32| {
        format!(
            r#"UPDATE "SecurityEventConnectionRun" SET "updatedAt" = NOW() - INTERVAL '{minutes} minutes' WHERE "_id" = '{first}'"#
        )
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(idle(19)))
        .execute(&server.pool)
        .await?;
    assert_eq!(connections.enqueue_due_connections().await?.expired, 0);
    sqlx::raw_sql(sqlx::AssertSqlSafe(idle(21)))
        .execute(&server.pool)
        .await?;
    let swept = connections.enqueue_due_connections().await?;
    assert_eq!((swept.expired, swept.queued), (1, 1));
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[0], "status"), "failed");
    assert_eq!(
        text(&runs[0], "error"),
        "The worker did not finish this operation within twenty minutes. Check worker health and run it again."
    );
    assert_eq!(
        (text(&runs[1], "type"), text(&runs[1], "status")),
        ("poll", "queued")
    );
    Ok(())
}

#[tokio::test]
async fn a_run_queued_before_its_connection_was_turned_off_reads_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let api = okta(vec![okta_event("A1", minutes_ago(10))]);
    let connections = server.connections(&api);
    let scheduled = RunRequest {
        is_scheduled: true,
        ..asks(&server, connection, RunOptions::POLL)
    };
    let run = connections.enqueue(scheduled).await?;
    server.change(connection, r#""isEnabled" = false"#).await?;
    connections.execute_run(run).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[0], "error"), "The connection was deleted or scheduled polling was disabled before this operation started.");
    assert!(api.requests().is_empty());
    // Off, it is not due; a person may still poll it.
    assert_eq!(
        connections.enqueue_due_connections().await?,
        TickSummary::default()
    );
    let run = connections
        .enqueue(asks(&server, connection, RunOptions::POLL))
        .await?;
    connections.execute_run(run).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(text(&runs[1], "status"), "success");
    assert_eq!(server.events().await?.len(), 1);

    // A poll whose connection was written and whose run was not, by a worker that stopped in
    // between: its counts are the run's, and the product is not asked again.
    let asked = api.requests().len();
    let stopped = format!(
        r#"UPDATE "SecurityEventConnectionRun" SET "status" = 'running', "result" = NULL WHERE "_id" = '{run}'"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(stopped))
        .execute(&server.pool)
        .await?;
    connections.execute_run(run).await?;
    let again = server.runs(connection).await?;
    assert_eq!(again[1]["result"], runs[1]["result"]);
    assert_eq!(text(&again[1], "status"), "success");
    assert_eq!(api.requests().len(), asked);
    Ok(())
}

#[tokio::test]
async fn a_queued_test_checks_the_product_and_imports_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let api = okta(vec![okta_event("A1", minutes_ago(10))]);
    let connections = server.connections(&api);
    let test = RunOptions {
        run_type: RunType::Test,
        ..RunOptions::POLL
    };
    let run = connections.enqueue(asks(&server, connection, test)).await?;
    connections.execute_run(run).await?;
    let runs = server.runs(connection).await?;
    assert_eq!(
        (text(&runs[0], "type"), text(&runs[0], "status")),
        ("test", "success")
    );
    assert!(api
        .requests()
        .iter()
        .all(|request| path_of(request) == "/api/v1/logs"));
    assert!(!api.requests().is_empty());
    assert!(server.events().await?.is_empty());
    assert_eq!(
        server.connection(connection).await?["lastPolledAt"],
        Value::Null
    );
    Ok(())
}

/// Covers previously unrun paths in `security_connections`:
/// 1. `tester::test` failing fast on invalid connector settings without contacting upstream.
/// 2. `poller::sweep_late` importing late-arriving records on a beat-crossing Entra ID poll, and
///    recording a warning + incomplete `lateSweep` without stalling the cursor when the sweep fails.
/// 3. `run_executor::{expire_locked, enqueue_due_connections}` expiring a stale run and recording
///    `lastError` when queuing a scheduled poll is refused.
#[tokio::test]
async fn late_sweep_invalid_settings_test_and_enqueue_refusal_paths() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);

    // 1. Invalid connector settings -> configuration Fail, authentication Skip, 0 upstream requests.
    let untouched_api =
        FakeApi::new(|_, _| Ok(answer(500, &json!({ "error": "should not call" }))));
    let invalid = ConnectorSettings {
        provider: Provider::MicrosoftEntraId,
        config: serde_json::Map::new(),
        secrets: serde_json::Map::new(),
        alerting_only: false,
        blocking: None,
    };
    let report = server
        .connections(&untouched_api)
        .test(server.project, &invalid, None, false)
        .await;
    assert_eq!(report.status, CheckStatus::Fail);
    assert!(untouched_api.requests().is_empty());
    assert!(report
        .checks
        .iter()
        .any(|c| c.key == "configuration" && c.status == CheckStatus::Fail));
    assert!(report
        .checks
        .iter()
        .any(|c| c.key == "authentication" && c.status == CheckStatus::Skip));

    // 2. Microsoft Entra ID poll crossing a 60-minute late-sweep beat -> runs `sweep_late`.
    let entra_id = server
        .connect(
            "microsoft-entra-id",
            json!({
                "tenantId": "11111111-1111-4111-8111-111111111111",
                "clientId": "22222222-2222-4222-8222-222222222222"
            }),
            json!({ "clientSecret": "entra-test-secret-value" }),
        )
        .await?;
    let initial_cursor = iso(minutes_ago(75));
    server
        .change(entra_id, &format!(r#""cursor" = '{initial_cursor}'"#))
        .await?;

    let sign_in_calls = std::sync::Arc::new(AtomicUsize::new(0));
    let fail_late_sweep = std::sync::Arc::new(AtomicBool::new(false));
    let calls_hook = std::sync::Arc::clone(&sign_in_calls);
    let fail_hook = std::sync::Arc::clone(&fail_late_sweep);
    let entra_api = FakeApi::new(move |req, _| {
        if req.url.contains("/oauth2/v2.0/token") {
            return Ok(answer(
                200,
                &json!({ "access_token": "entra-tok", "expires_in": 3600 }),
            ));
        }
        if req.url.contains("/auditLogs/signIns") {
            let call = calls_hook.fetch_add(1, Ordering::SeqCst);
            if call % 2 == 1 {
                if fail_hook.load(Ordering::SeqCst) {
                    return Ok(answer(
                        500,
                        &json!({ "error": { "message": "late sweep unavailable" } }),
                    ));
                }
                return Ok(answer(
                    200,
                    &json!({
                        "value": [{
                            "id": "late-signin-1",
                            "createdDateTime": iso(minutes_ago(120)),
                            "userPrincipalName": "late@acme.com",
                            "ipAddress": "203.0.113.22",
                            "appDisplayName": "Portal",
                            "status": { "errorCode": 0 }
                        }]
                    }),
                ));
            }
            let uid = if call == 0 {
                "main-signin-1"
            } else {
                "main-signin-2"
            };
            return Ok(answer(
                200,
                &json!({
                    "value": [{
                        "id": uid,
                        "createdDateTime": iso(minutes_ago(5)),
                        "userPrincipalName": "alice@acme.com",
                        "ipAddress": "203.0.113.21",
                        "appDisplayName": "Portal",
                        "status": { "errorCode": 0 }
                    }]
                }),
            ));
        }
        Ok(answer(200, &json!({ "value": [] })))
    });
    let connections = server.connections(&entra_api);

    // 2a. Successful late sweep imports the late sign-in alongside the main window sign-in.
    let first_tick = tick(&server, &connections).await?;
    assert_eq!(first_tick.queued, 1);
    let runs = server.runs(entra_id).await?;
    let first_result = &runs[0]["result"];
    assert_eq!(
        first_result["lateSweep"]["complete"],
        json!(true),
        "{first_result}"
    );
    assert_eq!(
        first_result["lateSweep"]["ingestedCount"],
        json!(1),
        "{first_result}"
    );
    assert!(
        first_result["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["key"] == json!("late-sweep") && c["status"] == json!("pass")),
        "{first_result}"
    );
    assert_eq!(server.events().await?.len(), 2);

    // 2b. Failing late sweep records warning + incomplete `lateSweep`, while still advancing cursor.
    let reset_cursor = iso(minutes_ago(75));
    server
        .change(
            entra_id,
            &format!(
                r#""cursor" = '{reset_cursor}', "lastPolledAt" = NOW() - INTERVAL '10 minutes'"#
            ),
        )
        .await?;
    fail_late_sweep.store(true, Ordering::SeqCst);
    let second_tick = tick(&server, &connections).await?;
    assert_eq!(second_tick.queued, 1);
    let runs = server.runs(entra_id).await?;
    let second_result = &runs[1]["result"];
    assert_eq!(
        second_result["lateSweep"]["complete"],
        json!(false),
        "{second_result}"
    );
    assert!(
        second_result["lateSweep"]["error"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{second_result}"
    );
    assert!(
        second_result["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|w| w
                .as_str()
                .is_some_and(|s| s.contains("were not read again for ones made readable late"))),
        "{second_result}"
    );
    let updated_conn = server.connection(entra_id).await?;
    assert_ne!(text(&updated_conn, "cursor"), reset_cursor);

    // Disable Entra so only the Okta connection is due next.
    server.change(entra_id, r#""isEnabled" = false"#).await?;

    // 3. Stale running run expires + refused run insert records `lastError` on the connection.
    let okta_id = server.connect_okta().await?;
    let stale_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnectionRun"
               ("_id", "version", "projectId", "securityEventConnectionId", "type", "status",
                "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'poll', 'running',
                   NOW() - INTERVAL '30 minutes', NOW() - INTERVAL '30 minutes')"#,
    )
    .bind(stale_run)
    .bind(server.project)
    .bind(okta_id)
    .execute(&server.pool)
    .await?;

    refuse_inserts(&server.pool, "SecurityEventConnectionRun", "", 1, REFUSED).await?;
    let failed_tick = connections.enqueue_due_connections().await?;
    assert_eq!(failed_tick.expired, 1, "{failed_tick:?}");
    assert_eq!(failed_tick.failed, 1, "{failed_tick:?}");

    let expired_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityEventConnectionRun" WHERE "_id" = $1"#)
            .bind(stale_run)
            .fetch_one(&server.pool)
            .await?;
    assert_eq!(expired_status, "failed");

    let okta_conn = server.connection(okta_id).await?;
    assert!(
        text(&okta_conn, "lastError").starts_with("Scheduler could not queue a poll:"),
        "{okta_conn}"
    );
    Ok(())
}
