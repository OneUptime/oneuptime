//! What the routes of session replay tell about a recording, against real PostgreSQL and
//! ClickHouse servers: which one was watched and what its recorder can capture (#17219), how many
//! there are of an error, and its events, in as few bytes as they take (#17235).

use crate::audit_p0_security::{
    add_user, build_live_router, seed_labeled_project_resources, APP_A, APP_B,
};
use crate::common::TEST_TENANT_ID;
use crate::session_replay_access::{
    ask, auth_resolver, clickhouse_time, grant, insert, seed_people, SOMEONE, TABLES,
};
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use flate2::read::GzDecoder;
use http_body_util::BodyExt;
use ou_db_ch::{format_clickhouse_datetime64, ClickHouseClient};
use ou_telemetry::pinned_replays::pinned_copies_kept_until;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::io::Read;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Records a session of `APP_A` that began at `began`, with `more` in its header.
async fn record(
    client: &ClickHouseClient,
    session_id: &str,
    began: DateTime<Utc>,
    more: Value,
) -> TestResult {
    let at = clickhouse_time(began);
    let mut header = json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": at,
        "projectId": TEST_TENANT_ID,
        "rumApplicationId": APP_A,
        "primaryEntityId": APP_A,
        "primaryEntityType": "RealUserMonitor",
        "sessionId": session_id,
        "version": 1,
        "startTime": at,
        "endTime": at,
        "chunkCount": 1,
        "isFinalized": true,
        "retentionDate": clickhouse_time(Utc::now() + Duration::days(30)),
    });
    if let (Some(header), Some(more)) = (header.as_object_mut(), more.as_object()) {
        header.extend(more.clone());
    }
    insert(client, "RumSessionV1", header).await
}

/// The API over both databases, and the token of an owner of its project.
async fn owners_api(
    clickhouse: &ClickHouseClient,
    pool: PgPool,
) -> Result<(Router, String), Box<dyn std::error::Error>> {
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    seed_people(&pool).await?;
    let resolver = auth_resolver(TEST_TENANT_ID);
    let owner = vec![grant("ProjectOwner")];
    let token = add_user(&resolver, TEST_TENANT_ID, SOMEONE, owner)?;
    let router = build_live_router(clickhouse.clone(), resolver, pool, true);
    Ok((router, token))
}

/// The access log asks what the recordings on its page were.
#[tokio::test]
async fn the_access_log_is_told_which_recording_was_watched() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let began = Utc::now() - Duration::minutes(5);
    record(
        &clickhouse,
        "s-watched",
        began,
        json!({
            "durationMs": 5000,
            "entryUrl": "https://shop.example.com/",
            "browserName": "Chrome",
            "browserVersion": "131.0",
            "osName": "macOS",
            "deviceType": "desktop",
        }),
    )
    .await?;

    let (status, body) = ask(
        &router,
        &token,
        "session-replay/summaries",
        json!({ "rumApplicationId": APP_A, "sessionIds": ["s-gone", "s-watched"] }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let began = DateTime::from_timestamp(began.timestamp(), 0).ok_or("no such time")?;
    assert_eq!(
        serde_json::from_str::<Value>(&body)?,
        json!({ "sessions": [{
            "sessionId": "s-watched",
            "startTime": began.to_rfc3339_opts(SecondsFormat::Millis, true),
            "startTimeUnixMs": began.timestamp_millis(),
            "durationMs": 5000,
            "entryUrl": "https://shop.example.com/",
            "browserName": "Chrome",
            "browserVersion": "131.0",
            "osName": "macOS",
            "deviceType": "desktop",
        }] })
    );

    for asked in [json!({}), json!({ "sessionIds": [] })] {
        let mut asked = asked;
        asked["rumApplicationId"] = json!(APP_A);
        let (status, body) = ask(&router, &token, "session-replay/summaries", asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("sessionIds"), "{body}");
    }
    Ok(())
}

/// The player moves the pointer at the speed that `mousemove-50ms` tells of, and the health page
/// lists what the newest recorder can do. Headers of the first Rust servers hold a JSON list.
#[tokio::test]
async fn the_player_and_the_health_page_are_told_what_a_recorder_can_capture() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;

    // Each session is newer than the one before it, so the health page tells of it.
    for (minutes_ago, stored) in [
        (3, r#"["click-events","mousemove-50ms"]"#),
        (2, "click-events,mousemove-50ms"),
    ] {
        let session_id = format!("s-{minutes_ago}");
        record(
            &clickhouse,
            &session_id,
            Utc::now() - Duration::minutes(minutes_ago),
            json!({ "attributes": { "recorder.capabilities": stored } }),
        )
        .await?;
        for (path, asked, place) in [
            (
                "session-replay/manifest",
                json!({ "sessionId": session_id }),
                "/header/recorderCapabilities",
            ),
            (
                "session-replay/ingest-status",
                json!({ "rumApplicationId": APP_A }),
                "/recorderCapabilities",
            ),
        ] {
            let (status, body) = ask(&router, &token, path, asked).await?;
            assert_eq!(status, StatusCode::OK, "{path} of {stored}: {body}");
            assert_eq!(
                serde_json::from_str::<Value>(&body)?.pointer(place),
                Some(&json!(["click-events", "mousemove-50ms"])),
                "{path} of {stored}: {body}"
            );
        }
    }
    Ok(())
}

/// The ids of the sessions `path` answers to `asked`, in its order.
async fn sessions_of(
    (router, token): (&Router, &str),
    path: &str,
    asked: Value,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (status, body) = ask(router, token, path, asked).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    let answer: Value = serde_json::from_str(&body)?;
    let sessions = answer["sessions"].as_array().ok_or("no sessions")?;
    let id = |session: &Value| session["sessionId"].as_str().map(ToString::to_string);
    Ok(sessions.iter().filter_map(id).collect())
}

/// The card on the page of an exception asks without a number, and shows how many there are.
#[tokio::test]
async fn the_page_of_an_exception_is_told_of_its_twenty_newest_recordings() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    for minutes_ago in 1..=21 {
        let began = Utc::now() - Duration::minutes(minutes_ago);
        let broken = json!({ "exceptionFingerprints": ["fp-checkout"], "hasError": true });
        record(&clickhouse, &format!("s-{minutes_ago}"), began, broken).await?;
    }
    for (more, count) in [
        (json!({}), 20),
        (json!({ "limit": 3 }), 3),
        (json!({ "limit": 1000 }), 20),
    ] {
        let mut asked = more.clone();
        asked["fingerprint"] = json!("fp-checkout");
        let path = "session-replay/for-exception";
        let newest: Vec<String> = (1..=count).map(|minutes| format!("s-{minutes}")).collect();
        assert_eq!(
            sessions_of((&router, &token), path, asked).await?,
            newest,
            "{more}"
        );
    }
    Ok(())
}

/// An exception of a service was seen in 300 sessions, and few of them were recorded: the newest
/// recordings are found, whichever sessions they are of.
#[tokio::test]
async fn the_newest_recordings_of_a_services_exception_are_found_among_all_its_sessions(
) -> TestResult {
    const SERVICE: &str = "dd440000-0000-4000-8000-00000000005e";
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let now = Utc::now();
    let minutes_ago = |minutes: i64| now - Duration::minutes(minutes);
    let mut seen = String::new();
    for minutes in 1..=300 {
        let at = minutes_ago(minutes);
        let exception = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": clickhouse_time(at),
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SERVICE,
            "primaryEntityType": "Service",
            "time": format_clickhouse_datetime64(at),
            "timeUnixNano": at.timestamp_nanos_opt().ok_or("no such time")?,
            "exceptionType": "TypeError",
            "fingerprint": "fp-cart",
            "sessionId": format!("s-{minutes}"),
            "duplicateOf": "",
            "attributes": {},
            "retentionDate": clickhouse_time(now + Duration::days(30)),
        });
        seen.push_str(&format!("{exception}\n"));
    }
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3", seen.as_bytes())
        .await?;
    for minutes in [1, 2, 150, 290] {
        let session = format!("s-{minutes}");
        record(&clickhouse, &session, minutes_ago(minutes), json!({})).await?;
    }
    record(&clickhouse, "s-without-it", minutes_ago(3), json!({})).await?;

    for (more, sessions) in [
        (json!({}), &["s-1", "s-2", "s-150", "s-290"][..]),
        (json!({ "limit": 2 }), &["s-1", "s-2"]),
        (json!({ "sessionId": "s-290" }), &["s-290"]),
        (json!({ "sessionId": "s-without-it" }), &[]),
        (json!({ "fingerprint": "fp-of-another" }), &[]),
    ] {
        let mut asked = json!({
            "fingerprint": "fp-cart",
            "primaryEntityId": SERVICE,
            "primaryEntityType": "OpenTelemetry",
        });
        if let (Some(asked), Some(more)) = (asked.as_object_mut(), more.as_object()) {
            asked.extend(more.clone());
        }
        let path = "session-replay/for-exception";
        assert_eq!(
            sessions_of((&router, &token), path, asked).await?,
            sessions,
            "{more}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_user_flow_reads_as_many_sessions_as_it_is_asked_for() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    for minutes_ago in 1..=3 {
        let began = Utc::now() - Duration::minutes(minutes_ago);
        let visit = json!({ "entryUrl": "https://shop.example.com/", "routes": ["/"] });
        record(&clickhouse, &format!("s-{minutes_ago}"), began, visit).await?;
    }
    for (asked, sessions) in [
        (
            json!({ "rumApplicationId": APP_A }),
            &["s-1", "s-2", "s-3"][..],
        ),
        (
            json!({ "rumApplicationId": APP_A, "limit": 2 }),
            &["s-1", "s-2"],
        ),
    ] {
        let path = "session-replay/user-flow";
        assert_eq!(sessions_of((&router, &token), path, asked).await?, sessions);
    }
    Ok(())
}

/// A tab that somebody left and opened again with the Back button goes on after the piece that
/// closed it, with a recorder of an older release: the list and the player say that it records
/// until that is closed as well (#18190).
#[tokio::test]
async fn a_tab_that_went_on_after_it_was_closed_is_still_recording() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let start = Utc::now() - Duration::minutes(10);
    let at = |ms| format_clickhouse_datetime64(start + Duration::milliseconds(ms));
    // When each piece of a tab began and ended, and whether it closed the tab.
    let closed = vec![(0, 20_000, false), (20_000, 40_000, true)];
    // What a recorder of an older release still sends, up to a flush interval and ten seconds
    // after what it saw last.
    let seen_off = vec![(0, 40_000, true), (65_000, 65_000, false)];
    let back = vec![(0, 40_000, true), (65_001, 80_000, false)];
    let back_and_closed = vec![
        (0, 40_000, true),
        (300_000, 310_000, false),
        (310_000, 320_000, true),
    ];
    // The tabs of each session, and which of them ended.
    let sessions = [
        ("closed", vec![&closed], vec![true]),
        ("seen-off", vec![&seen_off], vec![true]),
        ("back", vec![&back], vec![false]),
        ("back-and-closed", vec![&back_and_closed], vec![true]),
        ("one-back", vec![&closed, &back], vec![true, false]),
    ];
    for (session_id, tabs, _) in &sessions {
        let header = json!({ "isFinalized": false });
        record(&clickhouse, session_id, start, header).await?;
        for (tab, pieces) in tabs.iter().enumerate() {
            for (index, &(began, ended, is_final)) in pieces.iter().enumerate() {
                let chunk = json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": clickhouse_time(Utc::now() - Duration::minutes(2)),
                    "projectId": TEST_TENANT_ID,
                    "rumApplicationId": APP_A,
                    "primaryEntityId": APP_A,
                    "primaryEntityType": "RealUserMonitor",
                    "sessionId": session_id,
                    "tabId": format!("tab-{tab}"),
                    "chunkIndex": index,
                    "version": 1,
                    "isFinal": is_final,
                    "sessionStartTime": at(0),
                    "chunkStartOffsetMs": began,
                    "chunkEndOffsetMs": ended,
                    "chunkStartTime": at(began),
                    "chunkEndTime": at(ended),
                    "payloadEncoding": "raw",
                    "payload": "[]",
                    "retentionDate": clickhouse_time(Utc::now() + Duration::days(30)),
                });
                insert(&clickhouse, "RumSessionChunkV1", chunk).await?;
            }
        }
    }

    let path = "session-replay/list";
    let (status, body) = ask(&router, &token, path, json!({ "rumApplicationId": APP_A })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    let listed = list["sessions"].as_array().ok_or("no sessions")?;
    assert_eq!(listed.len(), sessions.len(), "{body}");
    for (session_id, _, tabs_ended) in &sessions {
        let has_ended = tabs_ended.iter().all(|has_ended| *has_ended);
        let is_it = |session: &&Value| session["sessionId"] == *session_id;
        let session = listed.iter().find(is_it).ok_or("it is not in the list")?;
        assert_eq!(session["hasRecordingEnded"], has_ended, "{session_id}");

        let path = "session-replay/manifest";
        let asked = json!({ "sessionId": session_id });
        let (status, body) = ask(&router, &token, path, asked).await?;
        assert_eq!(status, StatusCode::OK, "{session_id}: {body}");
        let player: Value = serde_json::from_str(&body)?;
        assert_eq!(player["header"]["hasRecordingEnded"], has_ended, "{body}");
        let tabs = player["tabs"].as_array().ok_or("no tabs")?;
        let ended: Vec<&Value> = tabs.iter().map(|tab| &tab["hasRecordingEnded"]).collect();
        assert_eq!(ended, *tabs_ended, "{session_id}: {body}");
    }
    Ok(())
}

/// A recording goes on the day its header is kept until, and a pinned one with its pin: its
/// copies are kept a day longer, and with a pin that has no end it does not go at all.
#[tokio::test]
async fn a_recording_says_when_it_goes_and_a_pinned_one_when_its_pin_ends() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let began = Utc::now() - Duration::minutes(10);
    let end = DateTime::from_timestamp((Utc::now() + Duration::days(60)).timestamp(), 0)
        .ok_or("no such time")?;
    let kept_until = |ends_at| {
        DateTime::from_timestamp(pinned_copies_kept_until(ends_at), 0).map(clickhouse_time)
    };
    let sessions = [
        ("s-ordinary", false, Some(clickhouse_time(end)), Some(end)),
        ("s-pinned-until", true, kept_until(Some(end)), Some(end)),
        ("s-pinned", true, kept_until(None), None),
    ];
    for (session_id, is_pinned_copy, kept_until, _) in &sessions {
        let header = json!({ "isPinnedCopy": is_pinned_copy, "retentionDate": kept_until });
        record(&clickhouse, session_id, began, header).await?;
    }

    let path = "session-replay/list";
    let (status, body) = ask(&router, &token, path, json!({ "rumApplicationId": APP_A })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    let listed = list["sessions"].as_array().ok_or("no sessions")?;
    for (session_id, _, _, goes_at) in &sessions {
        let goes_at = goes_at.map(|at| json!(at.timestamp_millis()));
        let is_it = |session: &&Value| session["sessionId"] == *session_id;
        let session = listed.iter().find(is_it).ok_or("it is not in the list")?;
        assert_eq!(session.get("expiresAtUnixMs"), goes_at.as_ref(), "{body}");

        let path = "session-replay/manifest";
        let asked = json!({ "sessionId": session_id });
        let (status, body) = ask(&router, &token, path, asked).await?;
        assert_eq!(status, StatusCode::OK, "{session_id}: {body}");
        let player: Value = serde_json::from_str(&body)?;
        let header = &player["header"];
        assert_eq!(header.get("expiresAtUnixMs"), goes_at.as_ref(), "{body}");
    }
    Ok(())
}

/// A person's page offers a session to watch while the server has its recording: neither the pin
/// that it once had counts, nor a recording of another application (#20697).
#[tokio::test]
async fn a_persons_page_offers_to_watch_what_is_still_kept() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let began = Utc::now() - Duration::minutes(5);
    let past = clickhouse_time(Utc::now() - Duration::minutes(1));
    for (session_id, more) in [
        ("s-kept", json!({})),
        ("s-once-pinned", json!({ "retentionDate": past })),
        ("s-of-another", json!({ "rumApplicationId": APP_B })),
    ] {
        record(&clickhouse, session_id, began, more).await?;
    }
    let person = "0f".repeat(16);
    for session_id in ["s-gone", "s-kept", "s-of-another", "s-once-pinned"] {
        let session = json!({
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": APP_A,
            "startTime": clickhouse_time(began),
            "endTime": clickhouse_time(began),
            "sessionId": session_id,
            "visitorId": person,
            "isFinalized": true,
            "replayRetentionDate": "2100-01-01 00:00:00",
        });
        insert(&clickhouse, "RumProductAnalyticsSessionV1", session).await?;
    }

    let asked = json!({ "rumApplicationId": APP_A, "personKey": format!("v:{person}") });
    let path = "product-analytics/person";
    let (status, body) = ask(&router, &token, path, asked).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page: Value = serde_json::from_str(&body)?;
    let sessions = page["sessions"].as_array().ok_or("no sessions")?;
    let offered: BTreeMap<_, _> = sessions
        .iter()
        .map(|session| (session["sessionId"].as_str(), &session["isReplayKept"]))
        .collect();
    assert_eq!(
        json!(offered.into_iter().collect::<Vec<_>>()),
        json!([
            ["s-gone", false],
            ["s-kept", true],
            ["s-of-another", false],
            ["s-once-pinned", false],
        ])
    );
    Ok(())
}

/// A search ignores upper and lower case in every script, not only from A to Z.
#[tokio::test]
async fn a_search_ignores_upper_and_lower_case_in_every_script() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool).await?;
    let began = Utc::now() - Duration::minutes(10);
    for (session_id, header) in [
        ("s-name", json!({ "identifiedUserLabel": "Ольга Орлова" })),
        (
            "s-entry",
            json!({ "entryUrl": "https://shop.example/Übersicht" }),
        ),
        (
            "s-exit",
            json!({ "exitUrl": "https://shop.example/Écharpes" }),
        ),
        ("s-route", json!({ "routes": ["/Łódź/sklep"] })),
    ] {
        record(&clickhouse, session_id, began, header).await?;
    }

    for (search, found) in [
        ("ольга", "s-name"),
        ("ОРЛОВА", "s-name"),
        ("übersicht", "s-entry"),
        ("ÉCHARPES", "s-exit"),
        ("łódź", "s-route"),
    ] {
        let asked = json!({ "rumApplicationId": APP_A, "filters": { "search": search } });
        let sessions = sessions_of((&router, &token), "session-replay/list", asked).await?;
        assert_eq!(sessions, [found], "{search}");
    }
    Ok(())
}

/// The headers and the bytes of the page that holds `chunks` of `s-played`, sent to a client that
/// takes the codings `accepts`.
async fn page_of(
    (router, token): (&Router, &str),
    chunks: &[u32],
    accepts: Option<&str>,
) -> Result<(HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/rum/session-replay/chunks")
        .header("authorization", token)
        .header("tenantid", TEST_TENANT_ID)
        .header("content-type", "application/json");
    if let Some(accepts) = accepts {
        request = request.header("accept-encoding", accepts);
    }
    let asked = json!({ "sessionId": "s-played", "tabId": "tab", "chunkIndexes": chunks });
    let request = request.body(Body::from(asked.to_string()))?;
    let answer = router.clone().oneshot(request).await?;
    assert_eq!(answer.status(), StatusCode::OK, "{chunks:?}");
    let headers = answer.headers().clone();
    Ok((
        headers,
        answer.into_body().collect().await?.to_bytes().to_vec(),
    ))
}

/// A page of a recording is text that repeats itself: the player waits for a tenth of it when it
/// is compressed. How much of the recording one page holds does not change.
#[tokio::test]
async fn a_page_of_a_recording_is_compressed_for_those_who_take_it() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let (router, token) = owners_api(&clickhouse, pool.clone()).await?;
    let began = Utc::now() - Duration::minutes(5);
    record(&clickhouse, "s-played", began, json!({})).await?;
    let payloads = [
        "a click ".repeat(200),
        "[]".to_string(),
        "x".repeat(5_000_000),
        "y".repeat(5_000_000),
    ];
    for (index, payload) in payloads.iter().enumerate() {
        let at = clickhouse_time(began);
        let chunk = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": APP_A,
            "primaryEntityId": APP_A,
            "primaryEntityType": "RealUserMonitor",
            "sessionId": "s-played",
            "tabId": "tab",
            "chunkIndex": index,
            "version": 1,
            "sessionStartTime": at,
            "chunkStartTime": at,
            "chunkEndTime": at,
            "payloadEncoding": "raw",
            "payload": payload,
            "retentionDate": clickhouse_time(Utc::now() + Duration::days(30)),
        });
        insert(&clickhouse, "RumSessionChunkV1", chunk).await?;
    }

    // What the player reads: each chunk's index, its length and its events.
    let frame = |index: u32| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let events = payloads[usize::try_from(index)?].as_bytes();
        let length = u32::try_from(events.len())?;
        Ok([&index.to_le_bytes()[..], &length.to_le_bytes(), events].concat())
    };
    let browser = Some("gzip, deflate, br");
    for (chunks, accepts, is_compressed, omitted) in [
        (&[0][..], browser, true, None),
        (&[0], None, false, None),
        (&[0], Some("br, gzip;q=0"), false, None),
        // Too short to gain anything.
        (&[1], browser, false, None),
        // More than 8 MB before they are compressed, and next to nothing after it.
        (&[2, 3], browser, true, Some("3")),
        (&[2, 3], None, false, Some("3")),
    ] {
        let (headers, sent) = page_of((&router, &token), chunks, accepts).await?;
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let asked = format!("{chunks:?} for {accepts:?}");
        assert_eq!(
            header("content-type"),
            Some("application/octet-stream"),
            "{asked}"
        );
        assert_eq!(header("vary"), Some("Accept-Encoding"), "{asked}");
        assert_eq!(
            header("content-encoding"),
            is_compressed.then_some("gzip"),
            "{asked}"
        );
        assert_eq!(
            header("content-length"),
            Some(sent.len().to_string().as_str()),
            "{asked}"
        );
        assert_eq!(
            header("x-oneuptime-replay-omitted-chunks"),
            omitted,
            "{asked}"
        );
        let page = frame(chunks[0])?;
        if is_compressed {
            assert!(sent.len() * 5 < page.len(), "{asked}: {} bytes", sent.len());
            let mut read = Vec::new();
            GzDecoder::new(sent.as_slice()).read_to_end(&mut read)?;
            assert!(read == page, "{asked}: {} bytes", read.len());
        } else {
            assert!(sent == page, "{asked}: {} bytes", sent.len());
        }
    }

    // Calling `/chunks` directly (without calling `/manifest` first) still records a
    // `RumSessionReplayView` access-log entry and reuses it across subsequent chunk reads
    // within the hour rather than duplicating rows.
    let views: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RumSessionReplayView"
           WHERE "projectId" = $1::uuid
             AND "rumApplicationId" = $2::uuid
             AND "sessionId" = 's-played'
             AND "deletedAt" IS NULL"#,
    )
    .bind(TEST_TENANT_ID)
    .bind(APP_A)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        views, 1,
        "direct /chunks reads must record exactly one access-log view within an hour"
    );
    Ok(())
}
