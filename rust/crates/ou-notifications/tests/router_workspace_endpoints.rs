//! The notification router's Slack, Microsoft Teams and Bot Framework endpoints,
//! with Slack, Teams and the Bot Framework key endpoints faked on 127.0.0.1.

mod router_support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_notifications::router::NotificationRouterState;
use router_support::{router, send, Reply, TestResult};
use serde_json::json;
use sha2::Sha256;

// ----------------------------------------------------------------------------
// Slack
// ----------------------------------------------------------------------------

const SLACK_SECRET: &str = "8f742231b10e8888abcd99yyyzzz85a5";

fn slack_signature(
    secret: &str,
    timestamp: i64,
    body: &str,
) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

async fn slack_request(
    configured_secret: Option<&str>,
    path: &str,
    body: &str,
    signed_with: Option<(&str, i64)>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        slack_signing_secret: configured_secret.map(str::to_owned),
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder().method("POST").uri(path);
    if let Some((secret, timestamp)) = signed_with {
        request = request
            .header("x-slack-request-timestamp", timestamp.to_string())
            .header(
                "x-slack-signature",
                slack_signature(secret, timestamp, body)?,
            );
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

#[tokio::test]
async fn slack_url_verification_signed_by_slack_answers_the_challenge() -> TestResult {
    let body = r#"{"type":"url_verification","challenge":"3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P"}"#;

    let reply = slack_request(
        Some(SLACK_SECRET),
        "/api/slack/events",
        body,
        Some((SLACK_SECRET, Utc::now().timestamp())),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "challenge": "3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P" })
    );
    Ok(())
}

#[tokio::test]
async fn slack_event_and_action_signed_by_slack_are_accepted() -> TestResult {
    let now = Utc::now().timestamp();
    let event = r#"{"type":"event_callback","event":{"type":"app_mention"}}"#;
    let action = "payload=%7B%22type%22%3A%22block_actions%22%7D";

    let event_reply = slack_request(
        Some(SLACK_SECRET),
        "/api/slack/events",
        event,
        Some((SLACK_SECRET, now)),
    )
    .await?;
    let action_reply = slack_request(
        Some(SLACK_SECRET),
        "/api/slack/actions",
        action,
        Some((SLACK_SECRET, now)),
    )
    .await?;

    for reply in [event_reply, action_reply] {
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({ "ok": true }));
    }
    Ok(())
}

#[tokio::test]
async fn slack_requests_not_signed_by_slack_just_now_are_400() -> TestResult {
    let now = Utc::now().timestamp();
    let body = r#"{"type":"event_callback"}"#;
    let cases = [
        None,
        Some(("someone-elses-secret", now)),
        // Replayed after Slack's five minutes.
        Some((SLACK_SECRET, now - 301)),
    ];
    for path in ["/api/slack/events", "/api/slack/actions"] {
        for signed_with in cases {
            let reply = slack_request(Some(SLACK_SECRET), path, body, signed_with).await?;
            assert_eq!(
                reply.status,
                StatusCode::BAD_REQUEST,
                "{path} {signed_with:?}"
            );
            assert_eq!(reply.error()?, "invalid slack signature");
        }
    }
    Ok(())
}

#[tokio::test]
async fn slack_requests_are_refused_while_no_signing_secret_is_configured() -> TestResult {
    // Without a secret nothing can be checked: the request is refused, not let through.
    let now = Utc::now().timestamp();
    for path in ["/api/slack/events", "/api/slack/actions"] {
        for configured in [None, Some("")] {
            let reply = slack_request(
                configured,
                path,
                r#"{"type":"url_verification","challenge":"c"}"#,
                Some(("", now)),
            )
            .await?;
            assert_eq!(
                reply.status,
                StatusCode::BAD_REQUEST,
                "{path} {configured:?}"
            );
            assert_eq!(reply.error()?, "slack signing secret not configured");
        }
    }
    Ok(())
}

#[tokio::test]
async fn slack_event_signed_by_slack_but_not_json_is_400() -> TestResult {
    let reply = slack_request(
        Some(SLACK_SECRET),
        "/api/slack/events",
        "token=abc",
        Some((SLACK_SECRET, Utc::now().timestamp())),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "invalid json");
    Ok(())
}
