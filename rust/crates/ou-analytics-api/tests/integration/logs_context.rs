//! The lines around a log, and around an exception that has no trace (#18127). On a real
//! ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Lines = (Vec<String>, Vec<String>);

const CONTEXT: &str = "/telemetry/logs/context";
const OTHER_SERVICE: &str = "33333333-3333-4000-8000-000000000002";

/// A line of the service, at `time` of 14 May, whose ID is `id`.
fn line(time: &str, id: &str, more: &[(&str, Value)]) -> Result<Value, chrono::ParseError> {
    let at = format!("2026-05-14T{time}Z").parse::<DateTime<Utc>>()?;
    let mut row = telemetry_row(at, json!({ "_id": id, "body": id }));
    if let Some(row) = row.as_object_mut() {
        row.extend(
            more.iter()
                .map(|(key, value)| (key.to_string(), value.clone())),
        );
    }
    Ok(row)
}

/// A server that holds `lines`.
async fn holding(
    lines: &[Value],
) -> Result<Option<(TestClickHouseDatabase, Router)>, Box<dyn std::error::Error>> {
    let Some((database, clickhouse)) = fresh_clickhouse_tables(&["LogItemV3"]).await? else {
        return Ok(None);
    };
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(lines).as_bytes())
        .await?;
    let state = AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers));
    Ok(Some((database, analytics_router(Arc::new(state)))))
}

/// The IDs of the lines before and after what `asked` names, each side as it is shown.
async fn around(router: &Router, asked: Value) -> Result<Lines, Box<dyn std::error::Error>> {
    let mut body = json!({ "primaryEntityId": TEST_SERVICE_ID, "count": 5 });
    if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
        body.extend(asked.clone());
    }
    let (status, answer) =
        send_json(router, Method::POST, CONTEXT, &owner_headers(), Some(body)).await?;
    if status != StatusCode::OK {
        return Err(format!("{status}: {answer}").into());
    }
    let answer: Value = serde_json::from_str(&answer)?;
    let ids = |side: &str| -> Vec<String> {
        answer[side]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|line| line["_id"].as_str().map(ToString::to_string))
            .collect()
    };
    Ok((ids("before"), ids("after")))
}

fn lines(before: &[&str], after: &[&str]) -> Lines {
    let owned = |side: &[&str]| side.iter().map(ToString::to_string).collect();
    (owned(before), owned(after))
}

/// Ten lines of one second, and one of another service between them.
#[tokio::test]
async fn the_lines_around_a_log_are_those_right_before_and_right_after_it() -> TestResult {
    let mut stored = vec![line(
        "12:00:05.650",
        "other",
        &[("primaryEntityId", json!(OTHER_SERVICE))],
    )?];
    for n in 1..=10 {
        stored.push(line(
            &format!("12:00:05.{:03}", n * 90),
            &format!("line-{n:02}"),
            &[],
        )?);
    }
    let (_database, router) = ou_testkit::or_skip!(holding(&stored).await?);

    let sixth = json!({ "logId": "line-06", "time": "2026-05-14T12:00:05.540Z" });
    assert_eq!(
        around(&router, sixth).await?,
        lines(
            &["line-01", "line-02", "line-03", "line-04", "line-05"],
            &["line-07", "line-08", "line-09", "line-10"]
        )
    );
    let last = json!({ "logId": "line-10", "time": "2026-05-14T12:00:05.900Z", "count": 2 });
    assert_eq!(
        around(&router, last).await?,
        lines(&["line-08", "line-09"], &[])
    );
    Ok(())
}

/// A browser sends the time of a log to the millisecond. Lines are kept to the nanosecond, and
/// many loggers write the same one for several lines.
#[tokio::test]
async fn lines_of_one_millisecond_and_of_one_time_are_each_on_their_own_side() -> TestResult {
    let mut stored = Vec::new();
    for (time, id) in [
        ("12:00:05.700100000", "a"),
        ("12:00:05.700200000", "b"),
        ("12:00:05.700300000", "c1"),
        ("12:00:05.700300000", "c2"),
        ("12:00:05.700300000", "c3"),
        ("12:00:05.700400000", "d"),
        ("12:00:05.700500000", "e"),
    ] {
        stored.push(line(time, id, &[])?);
    }
    let (_database, router) = ou_testkit::or_skip!(holding(&stored).await?);

    let sent = |id: &str| json!({ "logId": id, "time": "2026-05-14T12:00:05.700Z" });
    assert_eq!(
        around(&router, sent("c2")).await?,
        lines(&["a", "b", "c1"], &["c3", "d", "e"])
    );
    assert_eq!(
        around(&router, sent("a")).await?,
        lines(&[], &["b", "c1", "c2", "c3", "d"])
    );
    assert_eq!(
        around(&router, sent("e")).await?,
        lines(&["b", "c1", "c2", "c3", "d"], &[])
    );

    // An exception is no line. One of its very moment is shown once, as one that led to it.
    let exception = json!({
        "logId": "exception-occurrence",
        "time": "2026-05-14T12:00:05.700300Z",
    });
    assert_eq!(
        around(&router, exception).await?,
        lines(&["a", "b", "c1", "c2", "c3"], &["d", "e"])
    );
    Ok(())
}

/// A quiet service: its neighbours are minutes and hours away, up to a day.
#[tokio::test]
async fn lines_that_are_further_away_are_found_and_shown_in_their_order() -> TestResult {
    let mut stored = vec![line("12:00:00.500", "log", &[])?];
    for (time, id) in [
        ("01:00:00.000", "before-11h"),
        ("10:30:00.000", "before-90m"),
        ("11:45:00.500", "before-15m"),
        ("11:59:00.000", "before-1m"),
        ("12:15:00.500", "after-15m"),
        ("14:00:00.500", "after-2h"),
        ("14:00:00.501", "after-2h-1ms"),
        ("23:00:00.000", "after-11h"),
    ] {
        stored.push(line(time, id, &[("sessionId", json!("session-1"))])?);
    }
    let mut day_before = line("12:00:00.000", "before-a-day", &[])?;
    day_before["time"] = json!("2026-05-13 12:00:00.000000000");
    stored.push(day_before);
    stored.push(line(
        "12:00:01.000",
        "expired",
        &[("retentionDate", json!("2026-05-15 00:00:00"))],
    )?);
    stored.push(line("12:00:02.000", "after-2s", &[])?);
    let (_database, router) = ou_testkit::or_skip!(holding(&stored).await?);

    let log = |more: Value| {
        let mut asked = json!({ "logId": "log", "time": "2026-05-14T12:00:00.500Z" });
        if let (Some(asked), Some(more)) = (asked.as_object_mut(), more.as_object()) {
            asked.extend(more.clone());
        }
        asked
    };
    assert_eq!(
        around(&router, log(json!({ "count": 20 }))).await?,
        lines(
            &["before-11h", "before-90m", "before-15m", "before-1m"],
            &[
                "after-2s",
                "after-15m",
                "after-2h",
                "after-2h-1ms",
                "after-11h"
            ]
        ),
        "a line more than a day away is none around the log"
    );
    assert_eq!(
        around(&router, log(json!({ "count": 3 }))).await?,
        lines(
            &["before-90m", "before-15m", "before-1m"],
            &["after-2s", "after-15m", "after-2h"]
        )
    );
    assert_eq!(
        around(
            &router,
            log(json!({ "count": 2, "sessionIds": ["session-1"] }))
        )
        .await?,
        lines(&["before-15m", "before-1m"], &["after-15m", "after-2h"])
    );
    Ok(())
}

/// Each step asks for the lines that are still missing, from where the one before it ended, and
/// is not refused for how many rows its hours hold.
#[tokio::test]
async fn a_wider_step_reads_only_what_is_missing() -> TestResult {
    let mock = MockClickHouse::start(|raw| {
        let statement = inlined_statement(raw);
        let found = if statement.contains("SELECT time FROM") {
            r#"{"data":[{"time":"2026-05-14 12:00:00.500600700"}]}"#
        } else if statement.contains("LIMIT 5") {
            r#"{"data":[{"_id":"one"},{"_id":"two"}]}"#
        } else if statement.contains("LIMIT 3") {
            r#"{"data":[{"_id":"three"},{"_id":"four"},{"_id":"five"}]}"#
        } else {
            r#"{"data":[]}"#
        };
        (200, found.to_string())
    })
    .await?;
    let asked = json!({ "logId": "log", "time": "2026-05-14T12:00:00.500Z" });
    let (before, after) = around(&mock.router()?, asked).await?;
    assert_eq!(before, ["five", "four", "three", "two", "one"]);
    assert_eq!(after, ["one", "two", "three", "four", "five"]);

    let statements: Vec<String> = mock
        .requests
        .lock()
        .iter()
        .map(|raw| inlined_statement(raw))
        .collect();
    assert_eq!(statements.len(), 5, "{statements:#?}");
    for bounds in [
        "time >= 2026-05-14 12:00:00.500000000 AND time < 2026-05-14 12:00:00.501000000",
        "time >= 2026-05-14 11:45:00.500600700 AND time <= 2026-05-14 12:00:00.500600700",
        "time >= 2026-05-14 10:00:00.500600700 AND time < 2026-05-14 11:45:00.500600700",
        "time <= 2026-05-14 12:15:00.500600700 AND time >= 2026-05-14 12:00:00.500600700",
        "time <= 2026-05-14 14:00:00.500600700 AND time > 2026-05-14 12:15:00.500600700",
    ] {
        assert!(
            statements.iter().any(|sql| sql.contains(bounds)),
            "{bounds}: {statements:#?}"
        );
    }
    for sql in &statements {
        assert!(!sql.contains("max_rows_to_read"), "{sql}");
        assert!(sql.contains("optimize_read_in_order = 1"), "{sql}");
    }
    Ok(())
}
