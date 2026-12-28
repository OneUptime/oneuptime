//! Which replay sessions the jobs finish, and in which order.

use super::*;
use crate::execution::CronRunReport;
use crate::executors::telemetry::waiting_sessions::waiting_sessions;
use crate::test_helpers::unreachable_pg_pool;
use axum::body::Bytes;
use axum::http::{StatusCode, Uri};
use axum::Router;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TABLES: [&str; 4] = [
    "RumSessionV1",
    "RumSessionChunkV1",
    "SpanItemV3",
    "ExceptionItemV3",
];

/// Sessions as the ingest stores them: its rows carry when it took them as their version.
#[derive(Default)]
struct Recorded {
    headers: String,
    chunks: String,
}

impl Recorded {
    /// A session the visitor's clock says began at `started`, the last of which arrived at
    /// `arrived`: one chunk of each of its `tabs`, as its index and whether it is the final one.
    fn session(
        &mut self,
        project: Uuid,
        session: &str,
        started: DateTime<Utc>,
        arrived: DateTime<Utc>,
        tabs: &[(i64, bool)],
    ) {
        let start = ou_db_ch::format_clickhouse_datetime64(started);
        let kept_until = "2099-01-01 00:00:00";
        let header = json!({
            "projectId": project, "rumApplicationId": project, "sessionId": session,
            "startTime": start, "endTime": start, "version": arrived.timestamp_millis(),
            "isFinalized": false, "retentionDate": kept_until,
        });
        self.headers.push_str(&format!("{header}\n"));
        for (tab, (index, is_final)) in tabs.iter().enumerate() {
            let chunk = json!({
                "projectId": project, "rumApplicationId": project, "sessionId": session,
                "tabId": format!("tab-{tab}"), "chunkIndex": index, "isFinal": is_final,
                "version": arrived.timestamp_millis(), "retentionDate": kept_until,
            });
            self.chunks.push_str(&format!("{chunk}\n"));
        }
    }

    async fn store(self, ch: &ClickHouseClient) -> TestResult {
        for (table, rows) in [
            ("RumSessionV1", self.headers),
            ("RumSessionChunkV1", self.chunks),
        ] {
            ch.insert_json_each_row_bytes(table, rows.as_bytes())
                .await?;
        }
        Ok(())
    }
}

/// The names of the first `most` sessions that wait at `now`.
async fn waiting(
    ch: &ClickHouseClient,
    mode: FinalizeMode,
    now: DateTime<Utc>,
    most: usize,
) -> TestResult<Vec<String>> {
    let sessions = waiting_sessions(ch, mode, now, most).await?;
    Ok(sessions
        .into_iter()
        .map(|session| session.session_id)
        .collect())
}

#[tokio::test]
async fn one_run_finishes_every_session_that_waits() -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let deps = test_deps(unreachable_pg_pool()?).with_clickhouse(ch.clone());
    let project = Uuid::new_v4();
    let now = Utc::now();
    let started = now - ChronoDuration::minutes(50);
    let ago = |minutes| now - ChronoDuration::minutes(minutes);
    let mut recorded = Recorded::default();
    // Nothing is stored of the oldest ones but their headers.
    for n in 0..300 {
        recorded.session(project, &format!("empty-{n}"), started, ago(40), &[]);
    }
    for n in 0..1_000 {
        let name = format!("quiet-{n}");
        recorded.session(project, &name, started, ago(11), &[(0, false)]);
    }
    for n in 0..500 {
        recorded.session(project, &format!("over-{n}"), started, ago(2), &[(0, true)]);
    }
    recorded.store(&ch).await?;

    let report = CronRunReport::new();
    let no_end = JobDeadline::none();
    let over = finalize_rum_sessions(&deps, FinalizeMode::Ended, &no_end, &report).await?;
    assert_eq!(over, 500, "the sessions whose tabs said they closed");
    let quiet = finalize_rum_sessions(&deps, FinalizeMode::IdleTimeout, &no_end, &report).await?;
    assert_eq!(quiet, 1_000, "the sessions nothing arrived of any more");
    assert_eq!(report.into_failure(), None);

    let unfinished = ch
        .query_json_rows::<Value>(&format!(
            "SELECT sessionId FROM {}.RumSessionV1 GROUP BY sessionId \
             HAVING argMax(isFinalized, version) = false",
            ch.database()
        ))
        .await?;
    assert_eq!(unfinished.len(), 300, "only those without a chunk are left");
    Ok(())
}

#[tokio::test]
async fn the_oldest_sessions_go_first_and_every_project_has_its_turn() -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (busy, small) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Utc::now();
    let started = now - ChronoDuration::hours(3);
    let mut recorded = Recorded::default();
    for n in 0..5_000 {
        // The first one is the last to have gone quiet.
        let arrived = now - ChronoDuration::minutes(20) - ChronoDuration::seconds(n);
        let name = format!("busy-{n}");
        recorded.session(busy, &name, started, arrived, &[(0, false)]);
    }
    let arrived = now - ChronoDuration::minutes(11);
    recorded.session(small, "small", started, arrived, &[(0, false)]);
    // One that began too long ago to be looked for every few minutes is left to the sweep.
    let long_ago = now - ChronoDuration::days(6);
    recorded.session(small, "long-ago", long_ago, long_ago, &[(0, false)]);
    recorded.store(&ch).await?;

    assert_eq!(
        waiting(&ch, FinalizeMode::IdleTimeout, now, 4).await?,
        ["busy-4999", "small", "busy-4998", "busy-4997"]
    );
    assert_eq!(
        waiting(&ch, FinalizeMode::OrphanSweep, now, 4).await?,
        ["long-ago"]
    );
    Ok(())
}

#[tokio::test]
async fn a_session_is_quiet_once_nothing_arrives_whatever_the_visitors_clock_says() -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let now = Utc::now();
    let ago = |minutes| now - ChronoDuration::minutes(minutes);
    let mut recorded = Recorded::default();
    // A clock an hour behind, and the visitor is still there.
    recorded.session(project, "behind", ago(65), ago(1), &[(0, false)]);
    // A clock three hours ahead, and the visitor has left.
    let ahead = now + ChronoDuration::hours(3);
    recorded.session(project, "ahead", ahead, ago(11), &[(0, false)]);
    recorded.store(&ch).await?;

    let idle = FinalizeMode::IdleTimeout;
    assert_eq!(waiting(&ch, idle, now, 10).await?, ["ahead"]);
    let later = now + ChronoDuration::minutes(10);
    assert_eq!(waiting(&ch, idle, later, 10).await?, ["ahead", "behind"]);
    Ok(())
}

#[tokio::test]
async fn a_session_is_over_when_each_of_its_tabs_is() -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let now = Utc::now();
    let started = now - ChronoDuration::minutes(30);
    let ago = |seconds| now - ChronoDuration::seconds(seconds);
    let mut recorded = Recorded::default();
    for (session, arrived, tabs) in [
        ("closed", ago(300), vec![(3, true), (1, true)]),
        ("one-open", ago(300), vec![(3, true), (1, false)]),
        // A tab records no more after this many chunks.
        ("full", ago(200), vec![(479, false)]),
        ("just-closed", ago(30), vec![(3, true)]),
    ] {
        recorded.session(project, session, started, arrived, &tabs);
    }
    recorded.store(&ch).await?;

    assert_eq!(
        waiting(&ch, FinalizeMode::Ended, now, 10).await?,
        ["closed", "full"]
    );
    Ok(())
}

/// A tab that somebody left and opened again with the Back button goes on after the piece that
/// closed it, with a recorder of an older release: it is over once that is closed as well (#18190).
#[tokio::test]
async fn a_tab_that_went_on_after_it_was_closed_is_not_over() -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let now = Utc::now();
    let started = now - ChronoDuration::minutes(30);
    let at =
        |ms| ou_db_ch::format_clickhouse_datetime64(started + ChronoDuration::milliseconds(ms));
    let mut recorded = Recorded::default();
    // When each piece began and ended, and whether it closed the tab.
    for (minutes_ago, session, pieces) in [
        (
            9,
            "closed",
            vec![(0, 20_000, false), (20_000, 40_000, true)],
        ),
        // What a recorder of an older release still sends, up to a flush interval and ten seconds
        // after what it saw last.
        (
            8,
            "seen-off",
            vec![(0, 40_000, true), (65_000, 65_000, false)],
        ),
        (7, "back", vec![(0, 40_000, true), (65_001, 80_000, false)]),
        (
            6,
            "back-and-closed",
            vec![
                (0, 40_000, true),
                (300_000, 310_000, false),
                (310_000, 320_000, true),
            ],
        ),
        // The pieces of a tab arrive in any order.
        (
            5,
            "back-first",
            vec![(300_000, 310_000, false), (0, 40_000, true)],
        ),
    ] {
        let arrived = now - ChronoDuration::minutes(minutes_ago);
        recorded.session(project, session, started, arrived, &[]);
        for (index, (began, ended, is_final)) in pieces.into_iter().enumerate() {
            let chunk = json!({
                "projectId": project, "rumApplicationId": project, "sessionId": session,
                "tabId": "tab", "chunkIndex": index, "isFinal": is_final,
                "chunkStartTime": at(began), "chunkEndTime": at(ended),
                "version": arrived.timestamp_millis(), "retentionDate": "2099-01-01 00:00:00",
            });
            recorded.chunks.push_str(&format!("{chunk}\n"));
        }
    }
    recorded.store(&ch).await?;

    assert_eq!(
        waiting(&ch, FinalizeMode::Ended, now, 10).await?,
        ["closed", "seen-off", "back-and-closed"]
    );
    // The others are over once nothing arrives of them any more.
    let later = now + ChronoDuration::minutes(5);
    assert_eq!(
        waiting(&ch, FinalizeMode::IdleTimeout, later, 10).await?,
        [
            "closed",
            "seen-off",
            "back",
            "back-and-closed",
            "back-first"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_session_that_cannot_be_read_waits_and_the_others_are_finished() -> TestResult {
    let project = Uuid::new_v4();
    let start = "2026-12-01 10:00:00.000000000";
    let sessions: String = ["broken", "whole"]
        .into_iter()
        .map(|session| {
            let row = json!({
                "projectId": project, "rumApplicationId": project, "sessionId": session,
                "firstStart": start, "lastStart": start,
            });
            format!("{row}\n")
        })
        .collect();
    let header = json!({ "projectId": project, "sessionId": "whole", "startTime": start });
    let answer = move |request: Uri, body: Bytes| {
        let request = format!("{request} {}", String::from_utf8_lossy(&body));
        std::future::ready(if request.contains("row_number()") {
            (StatusCode::OK, sessions.clone())
        } else if request.contains("broken") {
            let error = "Code: 241. DB::Exception: too much memory".to_string();
            (StatusCode::INTERNAL_SERVER_ERROR, error)
        } else if request.contains("SELECT *, ") {
            (StatusCode::OK, header.to_string())
        } else if request.contains("chunkStartOffsetMs") {
            (
                StatusCode::OK,
                r#"{"tabId":"t","chunkIndex":0}"#.to_string(),
            )
        } else {
            (StatusCode::OK, String::new())
        })
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(answer)).await;
    });
    let ch = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let deps = test_deps(unreachable_pg_pool()?).with_clickhouse(ch);

    let report = CronRunReport::new();
    let no_end = JobDeadline::none();
    let finished =
        finalize_rum_sessions(&deps, FinalizeMode::IdleTimeout, &no_end, &report).await?;
    server.abort();
    assert_eq!(finished, 1);
    let failure = report.into_failure().ok_or("a session failed")?.message;
    assert!(
        failure.starts_with("1 of 2 sessions failed, the first: ")
            && failure.contains("too much memory"),
        "{failure}"
    );
    Ok(())
}

/// Two servers took the pieces of these sessions, or one was restarted in between: each piece's
/// header says what its server knew (#17805).
#[tokio::test]
async fn a_session_has_its_first_start_and_its_visitor_whichever_server_took_its_pieces(
) -> TestResult {
    let (_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let deps = test_deps(unreachable_pg_pool()?).with_clickhouse(ch.clone());
    let project = Uuid::new_v4();
    let now = Utc::now();
    let ago = |minutes| now - ChronoDuration::minutes(minutes);
    let time = ou_db_ch::format_clickhouse_datetime64;
    let mut recorded = Recorded::default();
    // The first piece of each arrived long before the last, whose tab was closed or fell silent.
    for (session, last, is_closed) in [("closed", ago(2), true), ("quiet", ago(12), false)] {
        let common = json!({
            "projectId": project, "rumApplicationId": project, "sessionId": session,
            "retentionDate": "2099-01-01 00:00:00",
        });
        let first_piece = json!({
            "startTime": time(ago(90)), "version": ago(85).timestamp_millis(),
            "browserName": "Firefox", "browserVersion": "145", "osName": "Linux",
            "deviceType": "desktop", "viewportWidth": 1280, "viewportHeight": 720,
            "visitorId": "visitor-1", "appVersion": "2.4.0", "tags": { "tier": "gold" },
            "identifiedUserKey": "key-1", "identifiedUserLabel": "ada@example.com",
            "identifiedUserTraits": { "plan": "pro" },
        });
        let last_piece = json!({
            "startTime": time(ago(30)), "version": last.timestamp_millis(),
        });
        let first_chunk = json!({
            "chunkIndex": 0, "chunkEndOffsetMs": 300_000, "version": ago(85).timestamp_millis(),
        });
        let last_chunk = json!({
            "chunkIndex": 1, "chunkStartOffsetMs": 300_000, "chunkEndOffsetMs": 5_100_000,
            "eventCount": 9, "isFinal": is_closed, "version": last.timestamp_millis(),
        });
        for (rows, facts) in [
            (&mut recorded.headers, [first_piece, last_piece]),
            (&mut recorded.chunks, [first_chunk, last_chunk]),
        ] {
            for fact in facts {
                let mut row = common.as_object().cloned().ok_or("an object")?;
                row.extend(fact.as_object().cloned().ok_or("an object")?);
                row.insert("tabId".into(), json!("tab"));
                rows.push_str(&format!("{}\n", Value::Object(row)));
            }
        }
    }
    recorded.store(&ch).await?;

    let report = CronRunReport::new();
    for mode in [FinalizeMode::Ended, FinalizeMode::IdleTimeout] {
        let finished = finalize_rum_sessions(&deps, mode, &JobDeadline::none(), &report).await?;
        assert_eq!(finished, 1, "{mode:?}");
    }
    assert_eq!(report.into_failure(), None);
    let sessions = ch
        .query_json_rows::<Value>(&format!(
            "SELECT sessionId, toString(startTime) AS start, toString(endTime) AS end, \
                    durationMs, browserName, browserVersion, osName, deviceType, viewportWidth, \
                    viewportHeight, visitorId, appVersion, tags, identifiedUserKey, \
                    identifiedUserLabel, identifiedUserTraits \
             FROM {}.RumSessionV1 WHERE isFinalized ORDER BY sessionId",
            ch.database()
        ))
        .await?;
    let finished = |session: &str| {
        json!({
            "sessionId": session, "start": time(ago(90)), "end": time(ago(5)),
            "durationMs": 5_100_000,
            "browserName": "Firefox", "browserVersion": "145", "osName": "Linux",
            "deviceType": "desktop", "viewportWidth": 1280, "viewportHeight": 720,
            "visitorId": "visitor-1", "appVersion": "2.4.0", "tags": { "tier": "gold" },
            "identifiedUserKey": "key-1", "identifiedUserLabel": "ada@example.com",
            "identifiedUserTraits": { "plan": "pro" },
        })
    };
    assert_eq!(sessions, [finished("closed"), finished("quiet")]);
    Ok(())
}
