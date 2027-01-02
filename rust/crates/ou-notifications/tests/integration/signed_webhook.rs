//! Outgoing signed webhooks as Node's `WebhookService` sends them — headers, body
//! limit, which answers are tried again and how long to wait (`WebhookRetryPolicy`,
//! `RetryAfter`) — against a local receiver, the host name dialed only at the
//! addresses its SSRF check approved.
use crate::support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};
use chrono::Utc;
use ou_http_kit::testing::SilentAddress;
use ou_http_kit::{sign_oneuptime_webhook, AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::{send_custom_channel, CustomChannelConfig};
use ou_notifications::messaging_push::{
    MAX_WEBHOOK_BODY_LENGTH, WEBHOOK_MAX_RESPONSE_BYTES, WEBHOOK_USER_AGENT,
};
use ou_notifications::{send_signed_webhook, MessagingError, SignedWebhookDelivery};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const QUICK: [Duration; 2] = [Duration::from_millis(1), Duration::from_millis(1)];
const SLOW: [Duration; 2] = [Duration::from_secs(30), Duration::from_secs(30)];

fn local_policy() -> SsrfPolicy {
    let mut policy = SsrfPolicy::default();
    policy.allowlist.extend(AllowlistEntry::parse("127.0.0.1"));
    policy
}

async fn send(
    url: &str,
    secret: Option<&str>,
    event: Option<&str>,
    payload: &Value,
    delays: [Duration; 2],
) -> Result<SignedWebhookDelivery, MessagingError> {
    send_signed_webhook(
        &local_policy(),
        url,
        vec![LOCALHOST],
        secret,
        event,
        payload,
        delays,
    )
    .await
}

/// Sends to a receiver answering `first`, then 200; how long it took and the delivery.
async fn retried_after(
    first: Answer,
) -> Result<(Duration, SignedWebhookDelivery), Box<dyn std::error::Error>> {
    let server = FakeServer::start(vec![first, Answer::new(200, "")]).await?;
    let started = Instant::now();
    let delivery = send(&server.base, None, None, &json!({}), SLOW).await?;
    assert!(delivery.delivered);
    assert_eq!(server.hits(), 2);
    Ok((started.elapsed(), delivery))
}

#[tokio::test]
async fn webhook_is_signed_json_from_oneuptime() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let payload = json!({ "event": "incident.created", "id": "inc-1" });
    let delivery = send(
        &format!("{}/hooks/in", server.base),
        Some("wh-secret"),
        Some("incident.created"),
        &payload,
        QUICK,
    )
    .await?;
    assert_eq!(
        delivery,
        SignedWebhookDelivery {
            delivered: true,
            status_code: Some(200),
            attempts: 1,
            error: None,
            response_body: Some(String::new()),
        }
    );
    let request = server.request(0)?;
    assert_eq!(request.path, "/hooks/in");
    assert_eq!(request.header("content-type"), "application/json");
    assert_eq!(request.header("user-agent"), "OneUptime-Webhook/1.0");
    assert_eq!(WEBHOOK_USER_AGENT, "OneUptime-Webhook/1.0");
    assert_eq!(request.header("x-oneuptime-event"), "incident.created");
    assert_eq!(
        request.header("x-oneuptime-signature"),
        sign_oneuptime_webhook("wh-secret", payload.to_string().as_bytes())
    );
    assert_eq!(request.json()?, payload);
    Ok(())
}

/// A firewall may let in the pages of the company's own app by that header, as Node's server
/// sent it (#18191).
#[tokio::test]
async fn requests_to_a_custom_channel_say_that_they_are_for_one() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let channel = CustomChannelConfig {
        id: None,
        name: "Pager".to_owned(),
        transport: "http".to_owned(),
        webhook_url: Some(server.base.clone()),
        secret: None,
        delivery_health: None,
        mqtt: None,
    };
    let kinds = ["page", "notification", "test"];
    for kind in kinds {
        let sent = send_custom_channel(&local_policy(), &channel, kind, &json!({}), None).await;
        assert!(sent.delivered, "{kind}: {sent:?}");
    }
    let requests = server.requests();
    assert_eq!(requests.len(), kinds.len());
    for (request, kind) in requests.iter().zip(kinds) {
        assert_eq!(request.header("x-oneuptime-event"), kind);
        assert_eq!(
            request.header("user-agent"),
            "OneUptime-CustomChannel/1.0",
            "{kind}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn webhook_without_secret_or_event_names_neither() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(204, "")]).await?;
    send(&server.base, Some(""), Some(""), &json!({}), QUICK).await?;
    send(&server.base, None, None, &json!({}), QUICK).await?;
    for request in server.requests() {
        assert!(request.headers.get("x-oneuptime-signature").is_none());
        assert!(request.headers.get("x-oneuptime-event").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn host_name_is_dialed_only_at_its_approved_addresses() -> TestResult {
    // No resolver knows this name: the request reaches the receiver only through the
    // addresses the SSRF check approved.
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let port = server.base.rsplit(':').next().ok_or("port")?;
    let url = format!("http://hooks.oneuptime-test.invalid:{port}/in");
    let delivery = send(&url, None, None, &json!({}), QUICK).await?;
    assert!(delivery.delivered);
    assert_eq!(
        server.request(0)?.header("host"),
        format!("hooks.oneuptime-test.invalid:{port}")
    );
    Ok(())
}

/// One machine of several behind a name is down: the page goes to the next one, in the same
/// attempt (#17559).
#[tokio::test]
async fn a_webhook_goes_to_the_next_address_when_one_does_not_answer() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let port: u16 = server.base.rsplit(':').next().ok_or("port")?.parse()?;
    let silent = SilentAddress::on(port).await?;
    let addresses = vec![silent.address().ip(), LOCALHOST];
    let mut policy = local_policy();
    let silent_ip = silent.address().ip().to_string();
    policy.allowlist.extend(AllowlistEntry::parse(&silent_ip));
    let url = format!("http://hooks.oneuptime-test.invalid:{port}/in");
    let delivery =
        send_signed_webhook(&policy, &url, addresses, None, None, &json!({}), SLOW).await?;
    assert!(delivery.delivered, "{delivery:?}");
    assert_eq!((delivery.attempts, server.hits()), (1, 1));
    Ok(())
}

#[tokio::test]
async fn webhook_to_a_blocked_address_is_not_sent() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let blocked = send_signed_webhook(
        &SsrfPolicy::default(),
        &server.base,
        vec![LOCALHOST],
        None,
        None,
        &json!({}),
        QUICK,
    )
    .await;
    assert!(matches!(blocked, Err(MessagingError::SsrfBlocked(_))));
    assert_eq!(server.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn webhook_over_200000_characters_is_not_sent() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let too_long = json!({ "text": "x".repeat(MAX_WEBHOOK_BODY_LENGTH) });
    let refused = send(&server.base, None, None, &too_long, QUICK).await;
    assert!(matches!(
        refused,
        Err(MessagingError::Validation(m))
            if m == "Webhook payload exceeds maximum allowed size of 200000 bytes."
    ));
    // Characters as Node's `.length` counts them, not bytes.
    let multibyte = json!({ "text": "€".repeat(66_000) });
    assert!(
        send(&server.base, None, None, &multibyte, QUICK)
            .await?
            .delivered
    );
    assert_eq!(server.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn an_event_name_http_cannot_carry_is_refused() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "")]).await?;
    let refused = send(
        &server.base,
        None,
        Some("incident\ncreated"),
        &json!({}),
        QUICK,
    )
    .await;
    assert!(matches!(refused, Err(MessagingError::Validation(_))));
    assert_eq!(server.hits(), 0);
    Ok(())
}

#[tokio::test]
async fn receiver_errors_and_throttling_are_tried_again() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(500, ""),
        Answer::new(429, ""),
        Answer::new(200, ""),
    ])
    .await?;
    let delivery = send(&server.base, None, None, &json!({}), QUICK).await?;
    assert!(delivery.delivered);
    assert_eq!(delivery.attempts, 3);
    assert_eq!(delivery.error, None);
    Ok(())
}

#[tokio::test]
async fn receiver_still_failing_after_three_attempts_is_not_delivered() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(503, "")]).await?;
    let delivery = send(&server.base, None, None, &json!({}), QUICK).await?;
    assert_eq!(
        delivery,
        SignedWebhookDelivery {
            delivered: false,
            status_code: Some(503),
            attempts: 3,
            error: Some("HTTP 503".to_owned()),
            response_body: Some(String::new()),
        }
    );
    Ok(())
}

#[tokio::test]
async fn other_answers_are_not_tried_again() -> TestResult {
    for status in [301, 404, 422, 600] {
        let server = FakeServer::start(vec![Answer::new(status, "")]).await?;
        let delivery = send(&server.base, None, None, &json!({}), QUICK).await?;
        assert_eq!(delivery.attempts, 1, "HTTP {status}");
        assert_eq!(delivery.status_code, Some(status));
        assert!(!delivery.delivered);
    }
    Ok(())
}

#[tokio::test]
async fn retry_after_seconds_is_waited_instead_of_the_backoff() -> TestResult {
    let (immediately, _) =
        retried_after(Answer::new(503, "").with_header("retry-after", " 0\t")).await?;
    assert!(immediately < Duration::from_secs(5));
    let (one_second, _) =
        retried_after(Answer::new(429, "").with_header("retry-after", "1")).await?;
    assert!(one_second >= Duration::from_millis(900));
    assert!(one_second < Duration::from_secs(5));
    Ok(())
}

#[tokio::test]
async fn retry_after_may_be_any_of_the_three_http_date_forms() -> TestResult {
    for past in [
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
    ] {
        let (waited, _) =
            retried_after(Answer::new(503, "").with_header("retry-after", past)).await?;
        assert!(waited < Duration::from_secs(5), "{past}");
    }
    Ok(())
}

#[tokio::test]
async fn retry_after_waits_at_most_five_seconds() -> TestResult {
    let in_a_minute = (Utc::now() + chrono::Duration::seconds(60))
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    let (waited, _) =
        retried_after(Answer::new(503, "").with_header("retry-after", in_a_minute)).await?;
    assert!(waited >= Duration::from_millis(4_900));
    assert!(waited < Duration::from_secs(20));
    Ok(())
}

#[tokio::test]
async fn unreadable_retry_after_waits_the_backoff() -> TestResult {
    // Not seconds, not a date, or not even visible ASCII (obs-text bytes).
    for unreadable in ["soon", "", "-1", "é"] {
        let server = FakeServer::start(vec![
            Answer::new(503, "").with_header("retry-after", unreadable),
            Answer::new(200, ""),
        ])
        .await?;
        let started = Instant::now();
        let backoff = [Duration::from_millis(300), Duration::from_millis(300)];
        assert!(
            send(&server.base, None, None, &json!({}), backoff)
                .await?
                .delivered
        );
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "{unreadable:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_webhook_that_never_reached_the_receiver_is_tried_again() -> TestResult {
    let delivery = send(&refused_url().await?, None, None, &json!({}), QUICK).await?;
    assert!(!delivery.delivered);
    assert_eq!(delivery.attempts, 3);
    assert_eq!(delivery.status_code, None);
    assert!(delivery.error.is_some());
    Ok(())
}

#[tokio::test]
async fn a_webhook_the_receiver_may_have_taken_is_not_sent_again() -> TestResult {
    // A reset or hang-up can come after the receiver took the event (#12947).
    let (base, connections) = hang_up_server().await?;
    let delivery = send(&base, None, None, &json!({}), QUICK).await?;
    assert_eq!(delivery.attempts, 1);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(delivery.error.is_some());
    Ok(())
}

#[tokio::test]
async fn a_success_after_a_failure_clears_the_error() -> TestResult {
    let (_, delivery) = retried_after(Answer::new(500, "").with_header("retry-after", "0")).await?;
    assert_eq!(delivery.status_code, Some(200));
    assert_eq!(delivery.error, None);
    assert_eq!(delivery.attempts, 2);
    Ok(())
}

#[tokio::test]
async fn delivery_keeps_the_last_answers_body_up_to_one_mib() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(503, "first attempt busy"),
        Answer::new(200, r#"{"accepted":true}"#),
    ])
    .await?;
    let ok = send(&server.base, None, None, &json!({}), QUICK).await?;
    assert!(ok.delivered);
    assert_eq!(ok.response_body.as_deref(), Some(r#"{"accepted":true}"#));

    let error_server = FakeServer::start(vec![Answer::new(404, "missing route")]).await?;
    let missing = send(&error_server.base, None, None, &json!({}), QUICK).await?;
    assert!(!missing.delivered);
    assert_eq!(missing.response_body.as_deref(), Some("missing route"));

    let refused = send(&refused_url().await?, None, None, &json!({}), QUICK).await?;
    assert_eq!(refused.response_body, None);

    let oversized = "z".repeat(WEBHOOK_MAX_RESPONSE_BYTES + 4_096);
    let big_server = FakeServer::start(vec![Answer::new(200, oversized)]).await?;
    let capped = send(&big_server.base, None, None, &json!({}), QUICK).await?;
    assert!(capped.delivered);
    let body = capped.response_body.as_deref().unwrap_or_default();
    assert_eq!(body.len(), WEBHOOK_MAX_RESPONSE_BYTES);
    assert!(body.bytes().all(|b| b == b'z'));
    Ok(())
}
