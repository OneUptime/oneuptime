//! A page to somebody in Mattermost arrives, once, when the server of their company is away for
//! some seconds (#18130).

use super::seed_timeline;
use super::workspace_dm_refusals::{OnCall, ACCOUNT, BOT_TOKEN};
use crate::test_helpers::{answered, Endpoint};
use crate::user_notifications::NotificationAbout;
use axum::response::IntoResponse;
use axum::Json;
use futures::future::try_join_all;
use ou_http_kit::testing::TestError;
use serde_json::json;
use std::time::{Duration, Instant};

type TestResult = Result<(), TestError>;

const AWAY: Duration = Duration::from_secs(3);

/// Pages somebody whose server answers with this status while it is away, or cannot be reached.
async fn page_while_away(trouble: Option<u16>) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let began = Instant::now();
    let answer = move |_: &str, _: usize| match trouble {
        Some(status) if began.elapsed() < AWAY => answered(status),
        _ => Json(json!({ "id": "an-id" })).into_response(),
    };
    let server = if trouble.is_some() {
        Endpoint::answering(answer).await?
    } else {
        Endpoint::starting_for(AWAY, answer)?
    };
    let connection = json!({ "serverUrl": server.url, "accessToken": BOT_TOKEN });
    on_call
        .connects("Mattermost", &connection.to_string(), json!({}))
        .await?;
    let line = seed_timeline(&pool, on_call.project, on_call.person, "Sending", "")
        .await
        .map_err(|error| error.to_string())?;
    let about = NotificationAbout {
        project_id: Some(on_call.project),
        user_id: Some(on_call.person),
        user_on_call_log_timeline_id: Some(line),
        ..NotificationAbout::default()
    };
    let page = "Checkout is down";
    let sent = on_call
        .dispatcher(&server.url)
        .send_workspace_dm("Mattermost", ACCOUNT, "Page", page, &about)
        .await;
    assert!(sent.sent, "{trouble:?}: {}", sent.status_message);
    let messages = server.taken("/api/v4/posts");
    assert_eq!(messages.len(), 1, "{trouble:?}: {messages:?}");
    Ok(())
}

#[tokio::test]
async fn a_page_arrives_once_when_a_mattermost_server_is_away_for_three_seconds() -> TestResult {
    try_join_all([None, Some(429), Some(502), Some(503)].map(page_while_away)).await?;
    Ok(())
}
