//! What a person imports: the alerts that no poll has read yet open their cases as a poll's do,
//! and are opened by no poll again. Older ones are history: events, and no cases (#18882).

use crate::support::{
    falcon_alert, falcon_by_window, minutes_ago, okta_event, server, text, Server, TestResult,
    OKTA_URL,
};
use crate::waiting::{cases, connect, poll_of, waiting};
use chrono::{Duration, Utc};
use ou_domain_platform::security_connections::run::{RunOptions, RunType};
use ou_domain_platform::security_connections::run_executor::RunRequest;
use ou_security_connectors::iso;
use ou_security_connectors::testing::{answer, query_of, with_header, FakeApi};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A day, in minutes.
const DAY: i64 = 24 * 60;

/// An import of the last `minutes`, as a person asks for it.
fn import_of(server: &Server, connection: Uuid, minutes: i64) -> RunRequest {
    let now = Utc::now();
    RunRequest {
        options: RunOptions {
            run_type: RunType::Backfill,
            run_id: None,
            range: Some((now - Duration::minutes(minutes), now)),
        },
        is_scheduled: false,
        ..poll_of(server, connection)
    }
}

/// Carries out what is asked for, with `api` behind the connection: the run's row afterwards.
async fn ran(server: &Server, api: &Arc<FakeApi>, asked: RunRequest) -> TestResult<Value> {
    let connection = asked.connection_id;
    let connections = server.connections(api);
    let run = connections.enqueue(asked).await?;
    connections.execute_run(run).await?;
    let last = server.runs(connection).await?.pop();
    last.ok_or_else(|| "no run".into())
}

/// How a run went: its status, how many it imported, and how many were imported before.
fn went(run: &Value) -> Value {
    let result = &run["result"];
    json!([
        run["status"],
        result["ingestedCount"],
        result["duplicateCount"]
    ])
}

/// Goes on from `minutes` ago, as after a poll that read until then.
async fn polled_until(server: &Server, connection: Uuid, minutes: i64) -> TestResult {
    let cursor = iso(minutes_ago(minutes));
    let set = format!(r#""cursor" = '{cursor}'"#);
    server.change(connection, &set).await
}

#[tokio::test]
async fn an_imported_alert_that_no_poll_has_read_yet_opens_its_case_once() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let mut opened = Vec::new();
    // Polled up to half an hour ago; not polled since an outage began three days ago; and not
    // polled yet, where the first poll looks a day back.
    for (nth, (until, older, unread)) in [
        (Some(30), 50, 20),
        (Some(3 * DAY), 4 * DAY, 2 * DAY + 60),
        (None, 30 * 60, 3 * 60),
    ]
    .into_iter()
    .enumerate()
    {
        let connection = connect(&server).await?;
        if let Some(minutes) = until {
            polled_until(&server, connection, minutes).await?;
        }
        let alert = |host: &str, severity: &str, minutes: i64| {
            let host = format!("{host}-{nth}");
            let id = format!("c:ind:{host}");
            let mut alert = falcon_alert(&id, severity, &host, minutes_ago(minutes));
            alert["user_name"] = json!(host);
            alert
        };
        let api = falcon_by_window(vec![
            alert("older", "critical", older),
            alert("unread", "high", unread),
            // Below the connection's Open Cases From.
            alert("low", "low", unread - 5),
        ]);

        let import = ran(&server, &api, import_of(&server, connection, 6 * DAY)).await?;
        assert_eq!(went(&import), json!(["success", 3, 0]), "{import}");
        assert_eq!(import["result"]["fetchedCount"], json!(3), "{import}");
        let checks = import["result"]["checks"].to_string();
        let said = "3 imported; 0 already imported. No poll had read 2 of them yet";
        assert!(checks.contains(said), "{until:?}: {checks}");
        opened.push(json!([format!("unread-{nth}"), "High", 1]));
        assert_eq!(cases(&server).await?, opened, "{until:?}");

        // The next poll reads the two that were new, and leaves their cases as they are.
        let poll = ran(&server, &api, poll_of(&server, connection)).await?;
        assert_eq!(went(&poll), json!(["success", 0, 2]), "{poll}");
        assert_eq!(cases(&server).await?, opened, "{until:?}");
    }
    assert!(waiting(&server).await?.is_empty());
    assert_eq!(server.events().await?.len(), 9);
    Ok(())
}

#[tokio::test]
async fn a_connection_that_is_not_enabled_opens_no_case_for_what_is_imported() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = connect(&server).await?;
    server.change(connection, r#""isEnabled" = false"#).await?;
    let alert = falcon_alert("c:ind:1", "critical", "db-01", minutes_ago(20));
    let api = falcon_by_window(vec![alert]);

    let import = ran(&server, &api, import_of(&server, connection, 120)).await?;
    assert_eq!(went(&import), json!(["success", 1, 0]), "{import}");
    assert!(cases(&server).await?.is_empty());
    assert!(waiting(&server).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_import_says_what_of_its_range_it_did_not_read() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    polled_until(&server, connection, 30).await?;
    // A page after each page, for as long as it is asked: what no poll has read yet takes all the
    // requests of the run.
    let api = FakeApi::new(|_, before| {
        let next = format!("<{OKTA_URL}/api/v1/logs?after=p{before}>; rel=\"next\"");
        let event = okta_event(&format!("E{before}"), minutes_ago(20));
        Ok(with_header(answer(200, &json!([event])), "Link", &next))
    });

    let import = ran(&server, &api, import_of(&server, connection, 120)).await?;
    assert_eq!(text(&import, "status"), "partial", "{import}");
    let asked = api.requests();
    let since = asked.first().and_then(|first| query_of(first, "since"));
    let since = since.ok_or("no request named a start")?;
    assert!(since > iso(minutes_ago(60)), "{since}");
    let warnings = import["result"]["warnings"].to_string();
    let left_out = format!("to {since} were not read. Import them by themselves.");
    assert!(warnings.contains("so the log events from "), "{warnings}");
    assert!(warnings.contains(&left_out), "{warnings}");
    Ok(())
}
