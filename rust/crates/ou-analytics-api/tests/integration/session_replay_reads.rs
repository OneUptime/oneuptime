//! What the routes of session replay tell about a recording, against real PostgreSQL and
//! ClickHouse servers: which one was watched, and what its recorder can capture (#17219).

use crate::audit_p0_security::{
    add_user, build_live_router, seed_labeled_project_resources, APP_A,
};
use crate::common::TEST_TENANT_ID;
use crate::session_replay_access::{
    ask, auth_resolver, clickhouse_time, grant, insert, seed_people, SOMEONE, TABLES,
};
use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use sqlx::PgPool;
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
