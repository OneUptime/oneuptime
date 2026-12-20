//! The notification router's Slack, Microsoft Teams and Bot Framework endpoints,
//! with Slack, Teams and the Bot Framework key endpoints faked on 127.0.0.1.

mod router_support;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use router_support::{
    assert_unexplained, post_json, router, send, FakeProvider, Reply, TestResult,
};
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::Arc;
use uuid::Uuid;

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
            assert_eq!(
                reply.json()?["message"],
                "Slack Signature Verification Failed."
            );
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
            assert_eq!(
                reply.json()?["message"],
                "SLACK_APP_SIGNING_SECRET env variable not found."
            );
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

#[tokio::test]
async fn slack_replay_guard_deduplicates_events_and_actions_but_exempts_url_verification(
) -> TestResult {
    let app = router(NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        ..NotificationRouterState::default()
    });
    let now = Utc::now().timestamp();
    let event_body = r#"{"type":"event_callback","event":{"type":"app_mention","ts":"1"}}"#;
    let sig = slack_signature(SLACK_SECRET, now, event_body)?;

    // First delivery runs the handler and returns JSON { "ok": true }.
    let first = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/slack/events")
            .header("content-type", "application/json")
            .header("x-slack-request-timestamp", now.to_string())
            .header("x-slack-signature", &sig)
            .body(Body::from(event_body))?,
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.json()?, json!({ "ok": true }));

    // Replayed identical signed delivery is short-circuited by SlackAuthorization with empty 200 OK.
    let replay = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/slack/events")
            .header("content-type", "application/json")
            .header("x-slack-request-timestamp", now.to_string())
            .header("x-slack-signature", &sig)
            .body(Body::from(event_body))?,
    )
    .await?;
    assert_eq!(replay.status, StatusCode::OK);
    assert!(replay.body.is_empty(), "replay must return empty body");

    // url_verification (with application/json) is exempt from replay deduplication.
    let challenge_body = r#"{"type":"url_verification","challenge":"ch-exempt"}"#;
    let challenge_sig = slack_signature(SLACK_SECRET, now, challenge_body)?;
    for _ in 0..2 {
        let reply = send(
            &app,
            Request::builder()
                .method("POST")
                .uri("/api/slack/events")
                .header("content-type", "application/json")
                .header("x-slack-request-timestamp", now.to_string())
                .header("x-slack-signature", &challenge_sig)
                .body(Body::from(challenge_body))?,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({ "challenge": "ch-exempt" }));
    }
    Ok(())
}

fn slack_send_body() -> Value {
    json!({
        "channel": "C0123",
        "title": "Incident #7: Checkout API is down",
        "markdown": "*Severity:* Critical",
        "thread_ts": "1700000000.000100"
    })
}

#[tokio::test]
async fn slack_send_posts_the_message_in_its_thread_and_answers_the_ts() -> TestResult {
    let slack = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"ts":"1700000001.000200","channel":"C0123"}"#,
    )
    .await?;
    let app = router(NotificationRouterState {
        slack_client: Some(Arc::new(SlackClient::new(slack.base_url.clone(), false))),
        slack_bot_token: Some("xoxb-bot-token".to_owned()),
        ..NotificationRouterState::default()
    });

    let reply = post_json(&app, "/api/slack/send", &slack_send_body()).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({
            "ts": "1700000001.000200",
            "channel": "C0123",
            "retried_without_thread": false,
            "retried_without_images": false
        })
    );
    let request = slack.single_request()?;
    assert_eq!(request.path, "/chat.postMessage");
    assert_eq!(
        request.header("authorization"),
        Some("Bearer xoxb-bot-token")
    );
    let payload = request.json()?;
    assert_eq!(payload["channel"], "C0123");
    assert_eq!(payload["text"], "Incident #7: Checkout API is down");
    assert_eq!(payload["thread_ts"], "1700000000.000100");
    assert_eq!(payload["blocks"][0]["type"], "header");
    assert!(payload["blocks"].to_string().contains("Severity:"));
    Ok(())
}

#[tokio::test]
async fn slack_send_ignores_caller_supplied_auth_token_when_server_or_project_token_is_unset(
) -> TestResult {
    let slack = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"ts":"1700000001.000200","channel":"C0123"}"#,
    )
    .await?;
    let app = router(NotificationRouterState {
        slack_client: Some(Arc::new(SlackClient::new(slack.base_url.clone(), false))),
        ..NotificationRouterState::default()
    });

    let reply = post_json(
        &app,
        "/api/slack/send",
        &json!({
            "auth_token": "xoxb-attacker-token",
            "channel": "C0123",
            "title": "Alert",
            "markdown": "Down"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.error()?,
        "Slack workspace auth token is not configured."
    );
    assert!(slack.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn slack_send_answers_500_with_slacks_error() -> TestResult {
    let slack = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":false,"error":"channel_not_found"}"#,
    )
    .await?;
    let app = router(NotificationRouterState {
        slack_client: Some(Arc::new(SlackClient::new(slack.base_url.clone(), false))),
        slack_bot_token: Some("xoxb-bot-token".to_owned()),
        ..NotificationRouterState::default()
    });

    let reply = post_json(&app, "/api/slack/send", &slack_send_body()).await?;

    assert_unexplained(&reply)?;
    Ok(())
}

#[tokio::test]
async fn slack_send_answers_400_without_a_slack_client() -> TestResult {
    let app = router(NotificationRouterState::default());

    let reply = post_json(&app, "/api/slack/send", &slack_send_body()).await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "Slack client is not configured.");
    Ok(())
}

// ----------------------------------------------------------------------------
// Bot Framework
// ----------------------------------------------------------------------------

const BOT_APP_ID: &str = "00000000-0000-0000-0000-00000000b07";

struct BotKeys {
    key_pair: RsaKeyPair,
    openid: FakeProvider,
    _jwks: FakeProvider,
}

/// A Bot Framework signing key published at a fake OpenID metadata / JWKS pair.
async fn bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "bot-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks = FakeProvider::start(StatusCode::OK, &jwks.to_string()).await?;
    let metadata = json!({ "jwks_uri": format!("{}/keys", jwks.base_url) });
    let openid = FakeProvider::start(StatusCode::OK, &metadata.to_string()).await?;
    Ok(BotKeys {
        key_pair,
        openid,
        _jwks: jwks,
    })
}

fn bot_token(key_pair: &RsaKeyPair, audience: &str) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": audience,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/teams/"
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

async fn bot_activity(
    keys: &BotKeys,
    authorization: Option<String>,
    channel_id: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        bot_verifier: Some(Arc::new(BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            BOT_APP_ID,
            Some(format!("{}/openid", keys.openid.base_url)),
        ))),
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json");
    if let Some(authorization) = authorization {
        request = request.header("authorization", authorization);
    }
    let activity = json!({ "type": "message", "channelId": channel_id, "text": "ack" });
    send(&app, request.body(Body::from(activity.to_string()))?).await
}

#[tokio::test]
async fn bot_activity_with_a_token_bot_framework_signed_for_this_bot_is_accepted() -> TestResult {
    let keys = bot_keys().await?;
    let token = bot_token(&keys.key_pair, BOT_APP_ID)?;

    let reply = bot_activity(&keys, Some(format!("Bearer {token}")), "msteams").await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "ok": true, "service_url": "https://smba.trafficmanager.net/teams/" })
    );
    Ok(())
}

#[tokio::test]
async fn bot_activity_without_a_token_for_this_bot_is_401() -> TestResult {
    let keys = bot_keys().await?;
    let other_bot = bot_token(&keys.key_pair, "another-bot-app-id")?;
    let ours = bot_token(&keys.key_pair, BOT_APP_ID)?;
    let cases = [
        (
            Some(format!("Bearer {other_bot}")),
            "msteams",
            "Bot Framework JWT verification failed: BotAppIdMismatch: audience 'another-bot-app-id' does not match configured app ID",
        ),
        (
            None,
            "msteams",
            "Bot Framework JWT verification failed: missing Bearer token",
        ),
        (
            Some(format!("Bearer {ours}")),
            "slack",
            "Bot Framework JWT verification failed: unsupported channelId 'slack', expected 'msteams'",
        ),
    ];
    for (authorization, channel_id, error) in cases {
        let reply = bot_activity(&keys, authorization, channel_id).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply.error()?, error);
    }
    Ok(())
}

#[tokio::test]
async fn bot_activity_answers_503_without_a_verifier() -> TestResult {
    let app = router(NotificationRouterState::default());

    let reply = post_json(
        &app,
        "/api/microsoft-bot/messages",
        &json!({ "type": "message", "channelId": "msteams" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.error()?, "bot framework verifier not configured");
    Ok(())
}

// ----------------------------------------------------------------------------
// Microsoft Teams
// ----------------------------------------------------------------------------

fn teams_state(enforce_microsoft_hosts: bool) -> NotificationRouterState {
    NotificationRouterState {
        teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            enforce_microsoft_hosts,
        ))),
        teams_bot_token: Some("bot-access-token".to_owned()),
        ..NotificationRouterState::default()
    }
}

fn teams_send_body(service_url: &str) -> Value {
    json!({
        "service_url": service_url,
        "conversation_id": "19:incident-room@thread.tacv2",
        "title": "Incident #7",
        "markdown": "**Checkout API** is down",
        "buttons": [{ "title": "Open incident", "url": "https://oneuptime.example.com/incidents/7", "data": null }]
    })
}

#[tokio::test]
async fn teams_send_ignores_caller_supplied_bot_token_when_server_or_project_token_is_unset(
) -> TestResult {
    let teams = FakeProvider::start(StatusCode::CREATED, r#"{"id":"activity-1"}"#).await?;
    let app = router(NotificationRouterState {
        teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))),
        ..NotificationRouterState::default()
    });

    let reply = post_json(
        &app,
        "/api/microsoft-teams/send",
        &json!({
            "service_url": teams.base_url,
            "conversation_id": "19:room",
            "bot_token": "attacker-token",
            "title": "Incident #7",
            "markdown": "Down"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.error()?,
        "Microsoft Teams bot token is not configured."
    );
    assert!(teams.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn teams_send_posts_an_adaptive_card_to_the_conversation() -> TestResult {
    let teams = FakeProvider::start(StatusCode::CREATED, r#"{"id":"activity-1"}"#).await?;
    let app = router(teams_state(false));

    let reply = post_json(
        &app,
        "/api/microsoft-teams/send",
        &teams_send_body(&teams.base_url),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "activity_id": "activity-1", "budget_used": 40960, "stripped_images": false })
    );
    let request = teams.single_request()?;
    assert_eq!(
        request.path,
        "/v3/conversations/19:incident-room@thread.tacv2/activities"
    );
    assert_eq!(
        request.header("authorization"),
        Some("Bearer bot-access-token")
    );
    let activity = request.json()?;
    assert_eq!(
        activity["attachments"][0]["contentType"],
        "application/vnd.microsoft.card.adaptive"
    );
    let card = activity["attachments"][0]["content"].to_string();
    assert!(card.contains("Incident #7"));
    assert!(card.contains("Open incident"));
    Ok(())
}

#[tokio::test]
async fn teams_send_answers_500_when_teams_refuses() -> TestResult {
    let teams = FakeProvider::start(
        StatusCode::FORBIDDEN,
        r#"{"error":{"code":"BotNotInConversationRoster","message":"The bot is not part of the conversation roster."}}"#,
    )
    .await?;
    let app = router(teams_state(false));

    let reply = post_json(
        &app,
        "/api/microsoft-teams/send",
        &teams_send_body(&teams.base_url),
    )
    .await?;

    assert_unexplained(&reply)?;
    Ok(())
}

#[tokio::test]
async fn teams_send_to_a_service_url_off_microsofts_hosts_is_refused_unsent() -> TestResult {
    let elsewhere = FakeProvider::start(StatusCode::CREATED, r#"{"id":"activity-1"}"#).await?;
    let app = router(teams_state(true));

    let reply = post_json(
        &app,
        "/api/microsoft-teams/send",
        &teams_send_body(&elsewhere.base_url),
    )
    .await?;

    assert_unexplained(&reply)?;
    assert!(elsewhere.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn teams_webhook_posts_a_message_card() -> TestResult {
    let webhook = FakeProvider::start(StatusCode::OK, "1").await?;
    let app = router(teams_state(false));

    let reply = post_json(
        &app,
        "/api/microsoft-teams/webhook",
        &json!({
            "webhook_url": format!("{}/webhookb2/abc", webhook.base_url),
            "title": "Incident #7",
            "markdown": "**Checkout API** is down"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({}));
    let request = webhook.single_request()?;
    assert_eq!(request.path, "/webhookb2/abc");
    let card = request.json()?;
    assert_eq!(card["@type"], "MessageCard");
    assert_eq!(card["summary"], "Incident #7");
    assert!(card.to_string().contains("**Checkout API** is down"));
    Ok(())
}

#[tokio::test]
async fn teams_webhook_answers_500_when_refused_or_off_microsofts_hosts() -> TestResult {
    let webhook =
        FakeProvider::start(StatusCode::BAD_REQUEST, "Summary or Text is required.").await?;
    let body = json!({
        "webhook_url": format!("{}/webhookb2/abc", webhook.base_url),
        "title": "Incident #7",
        "markdown": "down"
    });

    let refused = post_json(
        &router(teams_state(false)),
        "/api/microsoft-teams/webhook",
        &body,
    )
    .await?;
    assert_unexplained(&refused)?;

    let untrusted = post_json(
        &router(teams_state(true)),
        "/api/microsoft-teams/webhook",
        &body,
    )
    .await?;
    assert_unexplained(&untrusted)?;
    assert_eq!(webhook.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn teams_endpoints_answer_400_without_a_teams_client() -> TestResult {
    let app = router(NotificationRouterState::default());

    let send_reply = post_json(
        &app,
        "/api/microsoft-teams/send",
        &teams_send_body("https://smba.trafficmanager.net/teams/"),
    )
    .await?;
    let webhook_reply = post_json(
        &app,
        "/api/microsoft-teams/webhook",
        &json!({ "webhook_url": "https://example.webhook.office.com/webhookb2/x", "title": "t", "markdown": "m" }),
    )
    .await?;

    for reply in [send_reply, webhook_reply] {
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.error()?, "Microsoft Teams client is not configured.");
    }
    Ok(())
}

/// Microsoft Teams `message/submitAction` with `actionName = "feedback"` posts the 👍/👎 feedback
/// to `NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK`, resolving the connected project from Postgres,
/// escaping Slack mentions like `<!channel>`, and answering `200 {}` (#14691).
#[tokio::test]
async fn teams_ai_answer_feedback_posts_to_operator_slack_webhook() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let tenant_id = "tenant-ai-feedback-test";
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme <!channel>', 'acme')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
               ("_id", "version", "projectId", "workspaceType", "authToken",
                "workspaceProjectId", "miscData")
           VALUES ($1, 1, $2, 'MicrosoftTeams', 'graph-token', $3, '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(tenant_id)
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let keys = bot_keys().await?;
    let token = bot_token(&keys.key_pair, BOT_APP_ID)?;
    let fake_slack = FakeProvider::start(StatusCode::OK, "ok").await?;

    let app = router(
        NotificationRouterState {
            bot_verifier: Some(Arc::new(BotFrameworkTokenVerifier::new(
                MicrosoftTeamsCloud::Commercial,
                BOT_APP_ID,
                Some(format!("{}/openid", keys.openid.base_url)),
            ))),
            slack_client: Some(Arc::new(SlackClient::new(&fake_slack.base_url, false))),
            notification_slack_webhook_on_ai_feedback: Some(format!(
                "{}/services/T0/B0/feedback",
                fake_slack.base_url
            )),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool, service, None),
    );

    // 1. Dislike with JSON-encoded feedback text containing a channel mention.
    let dislike = json!({
        "type": "invoke",
        "name": "message/submitAction",
        "channelId": "msteams",
        "replyToId": "msg-ai-99",
        "from": { "name": "Jane Doe" },
        "conversation": { "conversationType": "personal", "tenantId": tenant_id },
        "value": {
            "actionName": "feedback",
            "actionValue": {
                "reaction": "dislike",
                "feedback": "{\"feedbackText\":\"Wrong latency <!channel>\"}"
            }
        }
    });
    let reply = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(dislike.to_string()))?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({}));

    // 2. Like with empty feedback.
    let like = json!({
        "type": "invoke",
        "name": "message/submitAction",
        "channelId": "msteams",
        "replyToId": "msg-ai-100",
        "from": { "name": "Jane Doe" },
        "conversation": { "conversationType": "channel", "tenantId": tenant_id },
        "value": {
            "actionName": "feedback",
            "actionValue": {
                "reaction": "like",
                "feedback": ""
            }
        }
    });
    let like_reply = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(like.to_string()))?,
    )
    .await?;
    assert_eq!(like_reply.status, StatusCode::OK);
    assert_eq!(like_reply.json()?, json!({}));

    let requests = fake_slack.requests();
    assert_eq!(requests.len(), 2, "expected 2 Slack webhook posts");
    let first_body = requests[0].json()?.to_string();
    assert!(
        first_body.contains("OneUptime AI Answer Reported 👎"),
        "{first_body}"
    );
    assert!(first_body.contains(&project_id.to_string()), "{first_body}");
    assert!(
        first_body.contains("Microsoft Teams, personal chat"),
        "{first_body}"
    );
    assert!(first_body.contains("Jane Doe"), "{first_body}");
    assert!(first_body.contains("msg-ai-99"), "{first_body}");
    assert!(first_body.contains("> Wrong latency"), "{first_body}");
    assert!(
        !first_body.contains("<!channel>"),
        "<!channel> must be escaped: {first_body}"
    );

    let second_body = requests[1].json()?.to_string();
    assert!(
        second_body.contains("OneUptime AI Answer Liked 👍"),
        "{second_body}"
    );
    assert!(second_body.contains("_None given_"), "{second_body}");
    Ok(())
}
