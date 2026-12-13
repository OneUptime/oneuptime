//! The HTTP mail engine every provider API goes through: its defaults, its
//! retries and waits, and how it keeps credentials out of what it reports
//! (Node's `Services/MailProviders/HttpMailApi.ts`).
//!
//! Every `send` here reads answers with the same [`read_answer`], so its
//! behaviors are all measured on one compiled `send`.

mod email_support;

use axum::routing::post;
use axum::Router;
use email_support::{serve, TestResult};
use http::{HeaderMap, StatusCode};
use ou_notifications::email::{EmailError, HttpMailApi, MailApiAnswer};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// One scripted answer of the fake provider: status, headers, body.
type Answer = (u16, Vec<(&'static str, String)>, String);

/// Reads a fake provider's answer: a 2xx body is the message id; `418` is not a
/// provider answer at all; anything else is a refusal, retryable for `408`,
/// `429` and `5xx`, waiting as long as an `x-wait` header asks.
fn read_answer(answer: &MailApiAnswer<'_>) -> Result<String, EmailError> {
    let (status, headers, body) = (answer.status, answer.headers, answer.body);
    if status.is_success() {
        return Ok(body.to_owned());
    }
    if status == StatusCode::IM_A_TEAPOT {
        return Err(EmailError::Validation(format!("unexpected answer: {body}")));
    }
    let retry_after_secs = headers
        .get("x-wait")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    Err(EmailError::Provider {
        provider: "Fake".to_owned(),
        status_code: Some(status.as_u16()),
        message: body.to_owned(),
        is_retryable: HttpMailApi::is_retryable_status(status.as_u16()),
        retry_after_secs,
        refused_inline_images: false,
    })
}

/// A fake provider answering `POST /send` from `script`, then `200 done`;
/// returns its URL and how many requests it answered.
async fn provider(
    script: Vec<Answer>,
) -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    let app = Router::new().route(
        "/send",
        post(move || {
            let script = Arc::clone(&script);
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                let (status, headers, body) =
                    script
                        .lock()
                        .pop_front()
                        .unwrap_or((200, Vec::new(), "done".to_owned()));
                let mut map = HeaderMap::new();
                for (name, value) in headers {
                    if let Ok(value) = value.parse() {
                        map.insert(name, value);
                    }
                }
                (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                    map,
                    body,
                )
            }
        }),
    );
    Ok((format!("{}/send", serve(app).await?), hits))
}

fn api(base_delay: Duration, max_retry_wait: Duration) -> HttpMailApi {
    let mut api = HttpMailApi::new(Duration::from_secs(5));
    api.base_delay = base_delay;
    api.max_retry_wait = max_retry_wait;
    api
}

async fn send(api: &HttpMailApi, url: &str, secrets: &[&str]) -> Result<String, EmailError> {
    api.send(
        "Fake",
        "slot",
        url,
        HeaderMap::new(),
        b"{}".to_vec(),
        secrets,
        read_answer,
    )
    .await
}

#[test]
fn default_engine_makes_four_attempts_waiting_at_most_a_minute() {
    let api = HttpMailApi::default();
    assert_eq!(api.max_attempts, 4);
    // Node's `getBackoffMs`: 2^(n-1) seconds, plus up to a second of jitter.
    assert_eq!(api.base_delay, Duration::from_secs(1));
    assert_eq!(api.max_retry_wait, Duration::from_secs(60));
    assert_eq!(api.max_in_flight_per_config, 10);
}

#[test]
fn scrubbing_redacts_secrets_and_collapses_whitespace_as_node_does() {
    assert_eq!(
        HttpMailApi::scrub_secrets("key  re_live_1234\n\tfailed ", &[" re_live_1234 ", "abc"]),
        "key [redacted] failed"
    );
    // A secret shorter than four characters is too common to redact.
    assert_eq!(
        HttpMailApi::scrub_secrets("abc failed", &["abc"]),
        "abc failed"
    );
}

#[test]
fn scrubbing_cuts_long_text_at_500_utf16_units() {
    let long = "x".repeat(600);
    let cut = HttpMailApi::scrub_secrets(&long, &[]);
    assert_eq!(cut, format!("{}…", "x".repeat(500)));
    // An emoji is two UTF-16 units in JavaScript's `slice`, so the 250th one ends the text.
    let emoji = "😀".repeat(251);
    let cut = HttpMailApi::scrub_secrets(&emoji, &[]);
    assert_eq!(cut, format!("{}…", "😀".repeat(250)));
    assert_eq!(HttpMailApi::scrub_secrets(&"x".repeat(500), &[]).len(), 500);
}

#[tokio::test]
async fn a_long_answer_is_read_whole_with_its_secrets_redacted() -> TestResult {
    let body = format!("{} sk_live_secret", "y".repeat(2_000));
    let (url, _) = provider(vec![(200, Vec::new(), body)]).await?;
    let answer = send(&HttpMailApi::default(), &url, &["sk_live_secret"]).await?;
    assert_eq!(answer, format!("{} [redacted]", "y".repeat(2_000)));
    Ok(())
}

// Each provider scrubs and cuts what the service said as it explains the
// refusal (Node's `HttpMailApi.scrub`); the engine only makes sure no secret
// is left in the explanation, whatever its length.
#[tokio::test]
async fn a_final_refusal_is_reported_with_its_secrets_redacted_without_retrying() -> TestResult {
    let body = format!("bad key sk_live_secret\n\n {}", "z".repeat(600));
    let (url, hits) = provider(vec![(400, Vec::new(), body)]).await?;
    let err = send(&HttpMailApi::default(), &url, &["sk_live_secret"]).await;
    let Err(EmailError::Provider {
        status_code,
        message,
        is_retryable,
        ..
    }) = err
    else {
        return Err(format!("expected a provider refusal, got {err:?}").into());
    };
    assert_eq!(status_code, Some(400));
    assert!(!is_retryable);
    assert_eq!(
        message,
        format!("bad key [redacted]\n\n {}", "z".repeat(600))
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_not_a_provider_refusal_is_returned_as_read() -> TestResult {
    let (url, hits) = provider(vec![(418, Vec::new(), "teapot sk_live_secret".to_owned())]).await?;
    let err = send(&HttpMailApi::default(), &url, &["sk_live_secret"]).await;
    assert!(
        matches!(&err, Err(EmailError::Validation(m)) if m == "unexpected answer: teapot [redacted]"),
        "{err:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn the_wait_a_provider_asks_for_is_honored() -> TestResult {
    // A backoff would wait ten seconds; the provider asks for none.
    let api = api(Duration::from_secs(10), Duration::from_secs(10));
    let (url, hits) = provider(vec![(
        429,
        vec![("x-wait", "0".to_owned())],
        "slow down".to_owned(),
    )])
    .await?;
    let started = Instant::now();
    assert_eq!(send(&api, &url, &[]).await?, "done");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn a_retry_after_header_is_honored_when_the_answer_names_no_wait() -> TestResult {
    let api = api(Duration::from_secs(10), Duration::from_secs(10));
    let (url, hits) = provider(vec![(
        503,
        vec![("retry-after", "0".to_owned())],
        "busy".to_owned(),
    )])
    .await?;
    let started = Instant::now();
    assert_eq!(send(&api, &url, &[]).await?, "done");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn without_a_named_wait_retries_back_off_exponentially() -> TestResult {
    // 100 ms before the second attempt, 200 ms before the third.
    let api = api(Duration::from_millis(100), Duration::from_secs(10));
    let (url, hits) = provider(vec![
        (500, Vec::new(), "oops".to_owned()),
        (408, Vec::new(), "timeout".to_owned()),
    ])
    .await?;
    let started = Instant::now();
    assert_eq!(send(&api, &url, &[]).await?, "done");
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    Ok(())
}

#[tokio::test]
async fn no_wait_is_longer_than_the_most_the_engine_waits() -> TestResult {
    let api = api(Duration::from_millis(1), Duration::from_millis(200));
    let (url, _) = provider(vec![(
        429,
        vec![("x-wait", "3600".to_owned())],
        "later".to_owned(),
    )])
    .await?;
    let started = Instant::now();
    assert_eq!(send(&api, &url, &[]).await?, "done");
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(200));
    assert!(waited < Duration::from_secs(5));
    Ok(())
}

#[tokio::test]
async fn a_retryable_refusal_on_the_last_attempt_is_reported() -> TestResult {
    let mut api = api(Duration::from_millis(1), Duration::from_millis(1));
    api.max_attempts = 2;
    let (url, hits) = provider(vec![
        (503, Vec::new(), "busy".to_owned()),
        (503, Vec::new(), "still busy".to_owned()),
    ])
    .await?;
    let err = send(&api, &url, &[]).await;
    assert!(
        matches!(&err, Err(EmailError::Provider { message, is_retryable: true, .. }) if message == "still busy"),
        "{err:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn a_dropped_connection_is_retried_then_reported_without_secrets() -> TestResult {
    // A server that takes each connection and hangs up without answering.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let mut api = api(Duration::from_millis(1), Duration::from_millis(1));
    api.max_attempts = 3;
    let url = format!("http://{addr}/send?key=sk_live_secret");
    let err = send(&api, &url, &["sk_live_secret"]).await;
    let Err(EmailError::Provider {
        provider,
        status_code,
        message,
        is_retryable,
        ..
    }) = err
    else {
        return Err(format!("expected a provider error, got {err:?}").into());
    };
    assert_eq!(provider, "Fake");
    assert_eq!(status_code, None);
    assert!(is_retryable);
    // Node's words for a request that got no answer: the host, never the URL.
    let prefix = format!("Fake could not be reached at {addr}: ");
    let suffix = format!(". Check that this server can reach {addr} over HTTPS (port 443).");
    assert!(message.starts_with(&prefix), "{message}");
    assert!(message.ends_with(&suffix), "{message}");
    assert!(message.len() > prefix.len() + suffix.len(), "{message}");
    assert!(!message.contains("sk_live_secret"));
    assert!(accepted.load(Ordering::SeqCst) >= 3);
    Ok(())
}

#[tokio::test]
async fn a_provider_that_never_answers_is_reported_in_nodes_words() -> TestResult {
    // A server that takes each connection and never answers.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let mut api = HttpMailApi::new(Duration::from_millis(300));
    api.max_attempts = 1;
    let url = format!("http://{addr}/send");
    for (provider, words) in [
        // HttpMailApi.post: the wait in whole seconds, and where to look.
        (
            "Fake",
            format!(
                "Fake did not answer within 0 seconds. Check that this server can reach {addr} over HTTPS (port 443)."
            ),
        ),
        // MicrosoftGraphMailProvider.sendOnce words its own.
        (
            "Microsoft Graph",
            "Microsoft Graph request timed out after 300ms. Check network connectivity to graph.microsoft.com."
                .to_owned(),
        ),
    ] {
        let sent = tokio::time::timeout(
            Duration::from_secs(10),
            api.send(
                provider,
                "slot",
                &url,
                HeaderMap::new(),
                b"{}".to_vec(),
                &[],
                read_answer,
            ),
        )
        .await?;
        let Err(EmailError::Provider {
            message,
            is_retryable,
            status_code,
            ..
        }) = sent
        else {
            return Err(format!("expected a provider error, got {sent:?}").into());
        };
        assert_eq!(message, words);
        assert!(is_retryable);
        assert_eq!(status_code, None);
    }
    Ok(())
}

#[tokio::test]
async fn an_address_that_is_no_url_is_named_as_it_was_given() -> TestResult {
    let mut api = api(Duration::ZERO, Duration::ZERO);
    api.max_attempts = 1;
    let sent = send(&api, "no url at all", &[]).await;
    let Err(EmailError::Provider { message, .. }) = sent else {
        return Err(format!("expected a provider error, got {sent:?}").into());
    };
    assert!(
        message.starts_with("Fake could not be reached at no url at all: "),
        "{message}"
    );
    Ok(())
}
