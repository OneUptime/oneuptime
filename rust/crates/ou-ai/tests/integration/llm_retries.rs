//! When a completion is tried again, and how long it waits first, pinned to Node's
//! `LLMService.buildRequestPolicy` (packages/Common/Server/Utils/LLM/LLMService.ts), the
//! retries of `API.fetch` (`isRetryableError`, `getRetryDelayInMs`, `totalTimeoutInMs`;
//! packages/Common/Utils/API.ts) and `RetryAfter.parseMs` (packages/Common/Utils/RetryAfter.ts).

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use ou_ai::*;
use ou_http_kit::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::VecDeque;
use std::future::IntoFuture as _;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FAKE_HOST: &str = "mock-llm.test";

/// A clock whose time moves only by the waits it is asked for, which it records.
#[derive(Debug)]
struct TestClock {
    start: Instant,
    random: f64,
    waits: Mutex<Vec<Duration>>,
}

impl TestClock {
    fn new(random: f64) -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            random,
            waits: Mutex::new(Vec::new()),
        })
    }

    fn waits_ms(&self) -> Vec<u128> {
        self.waits.lock().iter().map(Duration::as_millis).collect()
    }
}

#[async_trait]
impl RetryClock for TestClock {
    fn now(&self) -> Instant {
        self.start + self.waits.lock().iter().sum::<Duration>()
    }

    fn random(&self) -> f64 {
        self.random
    }

    async fn sleep(&self, delay: Duration) {
        self.waits.lock().push(delay);
    }
}

/// A reply the fake provider gives: its status and `Retry-After`, if any.
type Reply = (StatusCode, Option<&'static str>);

#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Reply>>,
    asked: Mutex<usize>,
}

async fn answer(State(script): State<Arc<Script>>) -> Response {
    *script.asked.lock() += 1;
    let reply = script.replies.lock().pop_front();
    let (status, retry_after) = reply.unwrap_or((StatusCode::SERVICE_UNAVAILABLE, None));
    if status != StatusCode::OK {
        let mut resp = (status, "overloaded").into_response();
        if let Some(value) = retry_after {
            resp.headers_mut()
                .insert("retry-after", http::HeaderValue::from_static(value));
        }
        return resp;
    }
    let body = json!({"choices": [{"message": {"content": "hello"}, "finish_reason": "stop"}]});
    (
        [("content-type", "application/json")],
        Body::from(body.to_string()),
    )
        .into_response()
}

/// A provider on 127.0.0.1 answering with `replies` in order, then `503` for ever.
async fn provider(replies: &[Reply]) -> Result<(u16, Arc<Script>), Box<dyn std::error::Error>> {
    let script = Arc::new(Script::default());
    script.replies.lock().extend(replies.iter().copied());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = Router::new()
        .fallback(answer)
        .with_state(Arc::clone(&script));
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((port, script))
}

fn client(clock: Arc<TestClock>) -> LLMClient {
    let dns = StaticDnsLookup::new();
    dns.insert(FAKE_HOST, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    LLMClient::new()
        .with_dns(Arc::new(dns))
        .with_extra_allowlist(vec![AllowlistEntry::ExactHost(FAKE_HOST.to_string())])
        .with_retry_clock(clock)
}

fn request(port: u16, retries: Option<u32>) -> LLMCompletionRequest {
    LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: retries,
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some(format!("http://{FAKE_HOST}:{port}/v1")),
            model_name: Some("m".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
    }
}

/// What a completion the provider never answered says.
fn unreached(result: Result<LLMCompletionResponse, LlmError>) -> String {
    match result {
        Err(LlmError::Transport(said)) => said,
        other => format!("{other:?}"),
    }
}

fn failed_status(result: Result<LLMCompletionResponse, LlmError>) -> Option<u16> {
    match result {
        Err(LlmError::ProviderHttp { status, .. }) => Some(status),
        _ => None,
    }
}

/// 16 Nov 2026, 10:00:00 UTC: "now" in `RetryAfter.test.ts`.
fn now() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339("2026-11-16T10:00:00Z")?.with_timezone(&Utc))
}

fn ms(delay: Duration) -> u128 {
    delay.as_millis()
}

#[test]
fn a_wait_doubles_from_two_seconds_up_to_eight_half_of_it_spread() -> TestResult {
    let now = now()?;
    // 2^(attempt + 1) seconds, at most 8: half fixed, half spread by Math.random (equal
    // jitter), rounded as Math.round rounds.
    for (attempt, random, expected) in [
        (0, 0.0, 1_000),
        (0, 0.5, 1_500),
        (0, 0.999_999, 2_000),
        (0, 0.000_5, 1_001),
        (1, 0.5, 3_000),
        (2, 0.0, 4_000),
        (2, 0.5, 6_000),
        (3, 0.5, 6_000),
        (9, 0.25, 5_000),
        (u32::MAX, 0.0, 4_000),
    ] {
        assert_eq!(
            ms(retry_delay(attempt, None, now, random)),
            expected,
            "{attempt} {random}"
        );
    }
    assert_eq!(
        (DEFAULT_REQUEST_ATTEMPTS, MAX_RETRY_BACKOFF),
        (10, Duration::from_secs(8))
    );
    // Five minutes for all the tries, or three full timeouts when that is more.
    assert_eq!(
        retry_deadline(Duration::from_secs(60)),
        DEFAULT_RETRY_DEADLINE
    );
    assert_eq!(DEFAULT_RETRY_DEADLINE, Duration::from_secs(300));
    assert_eq!(
        retry_deadline(Duration::from_secs(120)),
        Duration::from_secs(360)
    );
    assert_eq!(
        retry_deadline(Duration::from_secs(300)),
        Duration::from_secs(900)
    );
    Ok(())
}

#[test]
fn a_retry_after_is_waited_held_between_a_second_and_the_longest_backoff() -> TestResult {
    let now = now()?;
    let wait = |value: &str| ms(retry_delay(0, Some(value), now, 0.5));
    let backoff = 1_500;
    for (value, expected) in [
        ("7", 7_000),
        ("007", 7_000),
        (" \t3\t ", 3_000),
        // A server that keeps answering 0 is not asked again in a tight loop.
        ("0", 1_000),
        ("9", 8_000),
        ("3601", 8_000),
        ("99999999999999999999", 8_000),
        // An HTTP-date waits until then; one gone by waits a second.
        ("Mon, 16 Nov 2026 10:00:07 GMT", 7_000),
        ("Fri, 16 Nov 2026 10:00:05 GMT", 5_000),
        ("\tMon, 16 Nov 2026 10:00:02 GMT ", 2_000),
        ("Mon, 16 Nov 2026 10:00:00 GMT", 1_000),
        ("Sun, 06 Nov 1994 08:49:37 GMT", 1_000),
        ("Tue, 17 Nov 2026 10:00:00 GMT", 8_000),
        ("Sat, 06 Nov 0094 08:49:37 GMT", 1_000),
        // The obsolete shapes RFC 9110 still has a recipient read.
        ("Monday, 16-Nov-26 10:00:07 GMT", 7_000),
        ("Mon Nov 16 10:00:07 2026", 7_000),
        ("Mon Nov  6 10:00:07 2026", 1_000),
    ] {
        assert_eq!(wait(value), expected, "{value:?}");
    }
    // Anything else is no Retry-After, and the backoff applies.
    for value in [
        "-5",
        "1.5",
        "5 seconds",
        "+5",
        "1e3",
        "0x10",
        "120, 120",
        "\u{665}",
        "7\n",
        "",
        "   ",
        "2026-11-16T10:00:07Z",
        "16 Nov 2026 10:00:07 GMT",
        "Mon, 16 Nov 2026 10:00:07 +0000",
        "Mon, 16 Nov 2026 10:00:07",
        "mon, 16 nov 2026 10:00:07 gmt",
        "Mon, 6 Nov 2026 10:00:07 GMT",
        "Mon, 16 Nov 26 10:00:07 GMT",
        "Mon,16 Nov 2026 10:00:07 GMT",
        "Mon, 16 Nov, 2026 10:00:07 GMT",
        "Monday, 16 Nov 2026 10:00:07 GMT",
        "Funday, 16-Nov-26 10:00:07 GMT",
        "Mon, 16-Nov-26 10:00:07 GMT",
        "Mon Nov 6 10:00:07 2026",
        "Thu, 31 Apr 2026 10:00:00 GMT",
        "Sun, 29 Feb 2026 10:00:00 GMT",
        "Mon, 16 Nov 2026 24:00:00 GMT",
        "Mon, 16 Nov 2026 10:60:00 GMT",
        "Mon, 16 Nov 2026 10:00:61 GMT",
        "Mon, 16 Nov 2026 10:00 GMT",
        "Mon, 16 Nov 2026 1000:00 GMT",
        "Sunday, 29-Feb-26 10:00:00 GMT",
        "Sunday, 06-Nov 08:49:37 GMT",
        "Sun Feb 30 08:49:37 1994",
        "Fun Nov 16 10:00:07 2026",
        "Mon Nov 1",
        "Mon Nov 16 10:00:07 26",
    ] {
        assert_eq!(wait(value), backoff, "{value:?}");
    }

    // A two-digit year is this century's unless that is more than 50 years ahead; a leap
    // second is the next minute's first.
    let wait_at = |value: &str, at: DateTime<Utc>| ms(retry_delay(0, Some(value), at, 0.5));
    let in_2075 = DateTime::parse_from_rfc3339("2075-11-06T08:49:33Z")?.with_timezone(&Utc);
    assert_eq!(wait_at("Sunday, 06-Nov-75 08:49:37 GMT", in_2075), 4_000);
    let in_2024 = DateTime::parse_from_rfc3339("2024-11-06T08:49:33Z")?.with_timezone(&Utc);
    assert_eq!(wait_at("Wednesday, 06-Nov-74 08:49:33 GMT", in_2024), 8_000);
    assert_eq!(wait_at("Wednesday, 06-Nov-74 08:49:34 GMT", in_2024), 1_000);
    let leap_day = DateTime::parse_from_rfc3339("2028-02-29T10:00:00Z")?.with_timezone(&Utc);
    assert_eq!(wait_at("Tuesday, 29-Feb-28 10:00:03 GMT", leap_day), 3_000);
    let new_year = DateTime::parse_from_rfc3339("2016-12-31T23:59:57Z")?.with_timezone(&Utc);
    assert_eq!(wait_at("Sat, 31 Dec 2016 23:59:60 GMT", new_year), 3_000);
    let soon = now + TimeDelta::milliseconds(500);
    assert_eq!(wait_at("Mon, 16 Nov 2026 10:00:07 GMT", soon), 6_500);
    Ok(())
}

#[test]
fn only_a_failure_asking_again_could_fix_is_tried_again() {
    for status in [408, 425, 429, 500, 501, 502, 503, 504, 599] {
        assert!(
            is_retryable_status(StatusCode::from_u16(status).unwrap_or_default()),
            "{status}"
        );
    }
    for status in [200, 301, 400, 401, 403, 404, 409, 413, 422, 424, 426, 451] {
        assert!(
            !is_retryable_status(StatusCode::from_u16(status).unwrap_or_default()),
            "{status}"
        );
    }
}

#[tokio::test]
async fn a_provider_blip_is_ridden_out_with_ten_tries_by_default() -> TestResult {
    let clock = TestClock::new(0.5);
    let (port, script) = provider(&[
        (StatusCode::SERVICE_UNAVAILABLE, None),
        (StatusCode::TOO_MANY_REQUESTS, Some("3")),
        (StatusCode::BAD_GATEWAY, None),
        (StatusCode::REQUEST_TIMEOUT, None),
        (StatusCode::from_u16(425)?, None),
        (StatusCode::INTERNAL_SERVER_ERROR, None),
        (StatusCode::OK, None),
    ])
    .await?;
    let answer = client(clock.clone()).complete(&request(port, None)).await?;
    assert_eq!(answer.content, "hello");
    assert_eq!(*script.asked.lock(), 7);
    // 1.5s, then what the 429 asked, then 6s, 6s, 6s, 6s.
    assert_eq!(clock.waits_ms(), [1_500, 3_000, 6_000, 6_000, 6_000, 6_000]);

    // Ten tries, and the last failure is the answer.
    let clock = TestClock::new(0.0);
    let (port, script) = provider(&[]).await?;
    let failed = client(clock.clone()).complete(&request(port, None)).await;
    assert_eq!(failed_status(failed), Some(503));
    assert_eq!(*script.asked.lock(), 10);
    assert_eq!(
        clock.waits_ms(),
        [1_000, 2_000, 4_000, 4_000, 4_000, 4_000, 4_000, 4_000, 4_000]
    );

    // As many as the request asks for.
    for (retries, tries) in [(0, 1), (2, 3)] {
        let clock = TestClock::new(0.0);
        let (port, script) = provider(&[]).await?;
        let failed = client(clock).complete(&request(port, Some(retries))).await;
        assert_eq!(failed_status(failed), Some(503));
        assert_eq!(*script.asked.lock(), tries);
    }
    Ok(())
}

#[tokio::test]
async fn a_rejected_request_is_not_sent_again() -> TestResult {
    for status in [
        StatusCode::UNAUTHORIZED,
        StatusCode::NOT_FOUND,
        StatusCode::UNPROCESSABLE_ENTITY,
    ] {
        let clock = TestClock::new(0.5);
        let (port, script) = provider(&[(status, Some("1"))]).await?;
        let failed = client(clock.clone()).complete(&request(port, None)).await;
        assert_eq!(failed_status(failed), Some(status.as_u16()));
        assert_eq!((*script.asked.lock(), clock.waits_ms()), (1, Vec::new()));
    }
    Ok(())
}

#[tokio::test]
async fn no_try_starts_after_the_deadline() -> TestResult {
    // The default timeout of 120 seconds gives six minutes for all the tries. The waits go
    // 1.5s, 3s, then 6s: a wait that would end at or past six minutes is not waited.
    let clock = TestClock::new(0.5);
    let (port, script) = provider(&[]).await?;
    let failed = client(clock.clone())
        .complete(&request(port, Some(1_000)))
        .await;
    assert_eq!(failed_status(failed), Some(503));
    let waits = clock.waits_ms();
    assert_eq!(waits.len(), 61);
    assert_eq!(waits.iter().sum::<u128>(), 358_500);
    assert_eq!(*script.asked.lock(), 62);

    // A request with a timeout of its own has five minutes, or three of its timeouts.
    let clock = TestClock::new(0.0);
    let (port, script) = provider(&[]).await?;
    let mut short = request(port, Some(1_000));
    short.request_timeout_in_ms = Some(1_000);
    let failed = client(clock.clone()).complete(&short).await;
    assert_eq!(failed_status(failed), Some(503));
    // 1 + 2 + 4 * 74 = 299 seconds waited, in 76 waits: the next would end at 303.
    assert_eq!(clock.waits_ms().len(), 76);
    assert_eq!(clock.waits_ms().iter().sum::<u128>(), 299_000);
    assert_eq!(*script.asked.lock(), 77);
    Ok(())
}

#[tokio::test]
async fn no_answer_at_all_is_tried_again() -> TestResult {
    // Nothing listens on this port any more: every try is refused.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let clock = TestClock::new(0.0);
    let failed = client(clock.clone())
        .complete(&request(port, Some(3)))
        .await;
    assert_eq!(
        unreached(failed),
        "OpenAICompatible API request failed: the LLM provider refused the connection."
    );
    assert_eq!(clock.waits_ms(), [1_000, 2_000, 4_000]);
    Ok(())
}

/// An investigation that failed for this is tried again with more time, which its words tell
/// (`run_attempts`).
#[tokio::test]
async fn a_provider_that_takes_too_long_is_not_one_that_cannot_be_reached() -> TestResult {
    // Takes the connection, and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut short = request(silent.local_addr()?.port(), Some(0));
    short.request_timeout_in_ms = Some(1_000);
    let failed = client(TestClock::new(0.0)).complete(&short).await;
    assert_eq!(
        unreached(failed),
        "OpenAICompatible API request failed: the LLM provider did not respond within 1 second."
    );
    Ok(())
}

#[tokio::test]
async fn the_system_clock_waits_and_spreads() {
    let clock = SystemRetryClock;
    let before = clock.now();
    clock.sleep(Duration::from_millis(5)).await;
    assert!(clock.now() >= before + Duration::from_millis(5));
    let random = clock.random();
    assert!((0.0..1.0).contains(&random), "{random}");
}
