//! What a person's or a custom channel's webhook keeps in the project's Webhook Log, as the
//! Node release's `WebhookService` kept it: the first 2,000 characters of the body it sent,
//! marked when the rest was left out, and Node's words for the endpoint's answer.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_config::EnvSource;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workers::user_notifications::{
    truncated_for_webhook_log, ChannelDispatcher, NotificationAbout,
};
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::fixtures::TestResult;

/// An endpoint on this machine that answers every post with `status` and `body`: its address,
/// and how many posts it was sent.
async fn answering(
    status: StatusCode,
    body: impl Into<String>,
) -> Result<(String, Arc<AtomicUsize>), std::io::Error> {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let body: String = body.into();
    let app = Router::new().fallback(move || {
        let counter = Arc::clone(&counter);
        let body = body.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            (status, body)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}"), asked))
}

async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(id)
    .bind(format!("p-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

#[test]
fn a_body_past_two_thousand_characters_is_cut_and_marked_as_node_cut_it() {
    let at_limit = "x".repeat(2_000);
    assert_eq!(truncated_for_webhook_log(&at_limit, 2_000), at_limit);
    let past = "y".repeat(2_001);
    assert_eq!(
        truncated_for_webhook_log(&past, 2_000),
        format!("{}…[truncated]", "y".repeat(2_000))
    );
    // Counted in UTF-16 code units, as JavaScript counts them: a character the cut splits in
    // two leaves its first half, which Node wrote to PostgreSQL as U+FFFD.
    let astral = format!("{}😀z", "a".repeat(1_999));
    assert_eq!(
        truncated_for_webhook_log(&astral, 2_000),
        format!("{}\u{fffd}…[truncated]", "a".repeat(1_999))
    );
    assert_eq!(truncated_for_webhook_log("", 2_000), "");
}

#[tokio::test]
async fn a_webhook_is_kept_in_the_log_with_nodes_words_and_its_body_cut() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://oneuptime.example.com",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let about = NotificationAbout {
        project_id: Some(project_id),
        ..NotificationAbout::default()
    };
    let long_answer = format!(r#"{{"received":"{}"}}"#, "r".repeat(2_500));
    let (taken, _) = answering(StatusCode::OK, long_answer.clone()).await?;
    let (missing, _) = answering(StatusCode::NOT_FOUND, "not found here").await?;
    let (busy, busy_asked) = answering(StatusCode::SERVICE_UNAVAILABLE, "try again later").await?;
    let long = json!({ "text": "x".repeat(3_000) });
    let short = json!({ "text": "short" });

    for (endpoint, payload, sent) in [
        (&taken, &long, true),
        (&missing, &short, false),
        (&busy, &short, false),
    ] {
        let outcome = dispatcher
            .send_webhook(
                &format!("{endpoint}/hook"),
                None,
                Some("incident.created"),
                payload,
                &about,
            )
            .await;
        assert_eq!(outcome.sent, sent, "{outcome:?}");
    }
    // A status worth sending again for is sent again, twice.
    assert_eq!(busy_asked.load(Ordering::SeqCst), 3);

    type WebhookLogRow = (Option<i32>, String, Option<String>, String, String, i32);
    let rows: Vec<WebhookLogRow> = sqlx::query_as(
        r#"SELECT "responseStatusCode", "requestBody", "responseBody", "status", "statusMessage", "attempts"
           FROM "WebhookLog" WHERE "projectId" = $1 ORDER BY "responseStatusCode""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let long_body = long.to_string();
    let kept_of_long = format!("{}…[truncated]", &long_body[..2_000]);
    let kept_of_long_answer = format!("{}…[truncated]", &long_answer[..2_000]);
    assert_eq!(
        rows,
        [
            (
                Some(200),
                kept_of_long,
                Some(kept_of_long_answer),
                "Success".to_string(),
                "Webhook delivered successfully (HTTP 200).".to_string(),
                1
            ),
            (
                Some(404),
                short.to_string(),
                Some("not found here".to_string()),
                "Error".to_string(),
                "Webhook endpoint returned status 404.".to_string(),
                1
            ),
            (
                Some(503),
                short.to_string(),
                Some("try again later".to_string()),
                "Error".to_string(),
                "Webhook endpoint returned status 503 after 3 attempts.".to_string(),
                3
            ),
        ]
    );
    Ok(())
}
