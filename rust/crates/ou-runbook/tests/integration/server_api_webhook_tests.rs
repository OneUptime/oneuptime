//! A runbook's public webhook (`POST /runbook/webhook/:runbookId/:secretKey`)
//! against Node's `packages/App/FeatureSet/Runbook/API/RunbookWebhook.ts`.

use crate::server_api_operator_tests::refusal;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    middleware::{from_fn, Next},
    Router,
};
use chrono::{TimeDelta, Utc};
use flate2::{write::GzEncoder, Compression};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, generate_webhook_secret_key, Runbook, RunbookExecutionEngine, RunbookServerState,
    RunbookStep, RunbookStepType, ServerSecurityConfig, RUNBOOK_INPUTS_MAX_BYTES,
    RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
};
use ou_security::{
    DistinctRefusal, GzipRequestBody, InMemoryRateLimitStore, ManualClock, RateLimitStore,
    RateLimitStoreError, RequestBodyLimit,
};
use serde_json::{json, Value};
use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn manual_step() -> RunbookStep {
    RunbookStep {
        id: "s1".to_string(),
        name: "Look at it".to_string(),
        step_type: RunbookStepType::Manual.into(),
        script: String::new(),
        payload: json!({}),
        runner_id: None,
        claim_timeout_ms: None,
        timeout_in_ms: 30_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

struct Webhook {
    app: Router,
    engine: Arc<RunbookExecutionEngine>,
    url: String,
}

impl Webhook {
    fn new(security: ServerSecurityConfig) -> Self {
        Self::counted_by(security, vec![manual_step()], None)
    }

    /// A webhook whose calls are counted in `counter`, the counter every replica shares, when
    /// one is given.
    fn counted_by(
        security: ServerSecurityConfig,
        steps: Vec<RunbookStep>,
        counter: Option<Arc<dyn RateLimitStore>>,
    ) -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let key = generate_webhook_secret_key();
        let runbook = Runbook {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Restart the API".to_string(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: Some(key.clone()),
            steps,
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        };
        let url = format!("/runbook/webhook/{}/{key}", runbook.id);
        engine.upsert_runbook(runbook);
        let mut state = RunbookServerState::with_security(engine.clone(), security);
        if let Some(counter) = counter {
            state = state.with_rate_limit_store(counter);
        }
        let app = build_router(Arc::new(state));
        Self { app, engine, url }
    }

    /// Calls the webhook through `forwarded_for` (one header per entry),
    /// from `peer` when given.
    async fn call(
        &self,
        forwarded_for: &[&str],
        peer: Option<&str>,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(Method::POST).uri(&self.url);
        for entry in forwarded_for {
            builder = builder.header("x-forwarded-for", *entry);
        }
        self.send(builder.body(Body::empty())?, peer).await
    }

    /// Calls the webhook with `body`, from no address in particular.
    async fn call_with(
        &self,
        body: &'static [u8],
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        self.call_as(&[], body.to_vec()).await
    }

    /// Calls the webhook with `body` and these headers, from no address in particular.
    async fn call_as(
        &self,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(Method::POST).uri(&self.url);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        self.send(builder.body(Body::from(body))?, None).await
    }

    /// Changes the runbook whose webhook it is.
    fn change(&self, change: impl FnOnce(&mut Runbook)) -> TestResult {
        let id = self.url.split('/').nth(3).ok_or("no runbook in the URL")?;
        let id = Uuid::parse_str(id)?;
        let mut runbook = self.engine.get_runbook(id).ok_or("runbook not stored")?;
        change(&mut runbook);
        self.engine.upsert_runbook(runbook);
        Ok(())
    }

    /// The inputs of the run that a call with `body` starts, a body `content_type` says it is.
    async fn inputs_from(
        &self,
        content_type: &str,
        body: impl Into<Vec<u8>>,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let headers = [("content-type", content_type)];
        let (status, _, answer) = self.call_as(&headers, body.into()).await?;
        assert_eq!(status, StatusCode::OK, "{content_type}: {answer}");
        self.inputs_of(&answer)
    }

    /// The inputs of the run that `answer` says was started.
    fn inputs_of(&self, answer: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let id = Uuid::parse_str(answer["runbookExecutionId"].as_str().ok_or("no run")?)?;
        let execution = self.engine.get_execution(id).ok_or("run not stored")?;
        Ok(json!(execution.inputs))
    }

    async fn send(
        &self,
        mut request: Request<Body>,
        peer: Option<&str>,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        if let Some(peer) = peer {
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>()?));
        }
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, headers, body))
    }

    /// What the run `body` started says of its call: null where no address is known.
    fn caller_of(&self, body: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        let id = Uuid::parse_str(body["runbookExecutionId"].as_str().ok_or("no run")?)?;
        let execution = self.engine.get_execution(id).ok_or("run not stored")?;
        Ok(json!(execution.trigger_details))
    }
}

/// A counter whose minute does not end.
fn one_minute() -> Arc<dyn RateLimitStore> {
    let clock = ManualClock::new(1_798_200_000_000);
    Arc::new(InMemoryRateLimitStore::with_clock(Arc::new(clock)))
}

fn one_call_per_address(trusted_proxy_hops: usize) -> ServerSecurityConfig {
    ServerSecurityConfig {
        webhook_ip_per_minute: 1,
        trusted_proxy_hops,
        ..ServerSecurityConfig::default()
    }
}

#[tokio::test]
async fn the_caller_is_the_address_the_proxy_appended() -> TestResult {
    let webhook = Webhook::new(one_call_per_address(1));

    // The left entries are whatever the caller sent; only the right-hand end
    // is the address Nginx saw (Node's resolveClientIp).
    let (status, _, body) = webhook.call(&["6.6.6.6, 203.0.113.9"], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webhook.caller_of(&body)?,
        json!({ "callerIp": "203.0.113.9" })
    );

    // A new left entry is the same caller, held to the same budget.
    let (status, headers, _) = webhook.call(&["7.7.7.7", "203.0.113.9"], None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key(header::RETRY_AFTER));

    // Another address the proxy appended is another caller.
    let (status, _, _) = webhook.call(&["203.0.113.9, 198.51.100.4"], None).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn each_trusted_proxy_moves_the_caller_one_entry_left() -> TestResult {
    let webhook = Webhook::new(one_call_per_address(2));
    let (status, _, body) = webhook
        .call(&["1.1.1.1, [2001:db8::7]:443, 10.0.0.2"], None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webhook.caller_of(&body)?,
        json!({ "callerIp": "2001:db8::7" })
    );

    // Fewer entries than proxies: the request did not come through them, so
    // the connection's own peer is the caller.
    let (status, _, body) = webhook
        .call(&["9.9.9.9"], Some("[::ffff:192.0.2.5]:51234"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webhook.caller_of(&body)?,
        json!({ "callerIp": "192.0.2.5" })
    );
    Ok(())
}

#[tokio::test]
async fn a_caller_that_cannot_be_placed_shares_one_budget() -> TestResult {
    let webhook = Webhook::new(one_call_per_address(1));

    // The entry at the trusted position is not an address: Node fails closed
    // rather than reading further left, and counts the call as "unknown".
    let (status, _, body) = webhook.call(&["203.0.113.9, unknown"], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(webhook.caller_of(&body)?, Value::Null);
    let (status, _, _) = webhook.call(&["\"_hidden\""], None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // No header and no peer is that caller too.
    let (status, _, _) = webhook.call(&[], None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn with_no_trusted_proxy_the_header_is_not_read() -> TestResult {
    let webhook = Webhook::new(one_call_per_address(0));
    let (status, _, body) = webhook
        .call(&["203.0.113.9"], Some("198.51.100.20:4000"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webhook.caller_of(&body)?,
        json!({ "callerIp": "198.51.100.20" })
    );
    let (status, _, _) = webhook
        .call(&["203.0.113.10"], Some("198.51.100.20:4001"))
        .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

fn roomy() -> ServerSecurityConfig {
    ServerSecurityConfig {
        webhook_ip_per_minute: 50,
        webhook_runbook_per_minute: 50,
        webhook_max_active_runs: 50,
        ..ServerSecurityConfig::default()
    }
}

#[tokio::test]
async fn every_spelling_of_an_address_is_read_as_node_reads_it() -> TestResult {
    let webhook = Webhook::new(roomy());
    let too_long = format!("1.1.1.1, {}", "1".repeat(65));
    for (forwarded_for, caller) in [
        (
            "1.1.1.1, [2001:db8::8]",
            json!({ "callerIp": "2001:db8::8" }),
        ),
        (
            "1.1.1.1, 203.0.113.7:51234",
            json!({ "callerIp": "203.0.113.7" }),
        ),
        // An empty entry, and one longer than any address, are no address.
        ("203.0.113.9,", Value::Null),
        (too_long.as_str(), Value::Null),
    ] {
        let (status, _, body) = webhook.call(&[forwarded_for], None).await?;
        assert_eq!(status, StatusCode::OK, "{forwarded_for}");
        assert_eq!(webhook.caller_of(&body)?, caller, "{forwarded_for}");
    }
    Ok(())
}

#[tokio::test]
async fn a_webhook_call_the_runbook_cannot_take_is_refused() -> TestResult {
    let webhook = Webhook::new(roomy());
    let as_json = [("content-type", "application/json")];
    let (status, _, body) = webhook.call_as(&as_json, b"{\"host\": ".to_vec()).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again." })
        )
    );
    let (status, _, body) = webhook.call_as(&as_json, b"[1, 2]".to_vec()).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            refusal("Send a JSON object as the request body, or no body: its top-level values become the run's inputs.")
        )
    );
    Ok(())
}

/// What a call is told that starts no run, whole: the log of the tool that called may be the only
/// place where it is read. The limits are those that the documentation gives.
#[tokio::test]
async fn a_refused_call_is_told_what_to_do_about_it() -> TestResult {
    type Change = fn(&mut Runbook);
    let as_it_is: Change = |_| {};
    let limits = ServerSecurityConfig::default;
    let mut nested = json!("web-1");
    for _ in 0..34 {
        nested = json!({ "host": nested });
    }
    let log = "a".repeat(RUNBOOK_INPUTS_MAX_BYTES);
    let cases: [(ServerSecurityConfig, Change, usize, Value, StatusCode, &str); 9] = [
        (
            limits(),
            |runbook| runbook.is_enabled = false,
            0,
            json!({}),
            StatusCode::FORBIDDEN,
            "This runbook is turned off, so it was not started. Turn it on with Run this runbook, under the runbook's Settings.",
        ),
        (
            limits(),
            |runbook| runbook.is_webhook_enabled = false,
            0,
            json!({}),
            StatusCode::FORBIDDEN,
            "This runbook's webhook is turned off, so the runbook was not started. Turn it on under the runbook's Triggers.",
        ),
        (
            limits(),
            |runbook| runbook.webhook_secret_key = Some(generate_webhook_secret_key()),
            0,
            json!({}),
            StatusCode::NOT_FOUND,
            "No runbook webhook answers at this URL. Copy the URL again from the runbook's Triggers page: it changes when someone resets it.",
        ),
        (
            limits(),
            |runbook| runbook.steps.clear(),
            0,
            json!({}),
            StatusCode::BAD_REQUEST,
            "This runbook has no steps to run, so it was not started. Add steps under the runbook's Steps.",
        ),
        (
            limits(),
            as_it_is,
            10,
            json!({}),
            StatusCode::TOO_MANY_REQUESTS,
            "This runbook already has 10 runs started by its webhook that are queued, running or waiting for someone, so this call did not start another. Wait for one to end, or cancel one.",
        ),
        (
            ServerSecurityConfig {
                webhook_max_active_runs: 50,
                ..limits()
            },
            as_it_is,
            30,
            json!({}),
            StatusCode::TOO_MANY_REQUESTS,
            "This runbook's webhook started 30 runs in the last minute, so this call did not start another. Try again in a minute.",
        ),
        (
            limits(),
            as_it_is,
            0,
            nested,
            StatusCode::BAD_REQUEST,
            "The request body is nested too deeply, so the runbook was not started. Send at most 32 levels of objects and lists.",
        ),
        (
            limits(),
            as_it_is,
            0,
            json!({ "log": log }),
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request body is larger than 64 KB, so the runbook was not started. Send only the values the runbook needs.",
        ),
        (
            limits(),
            as_it_is,
            0,
            json!({ "host": "web\u{0}1" }),
            StatusCode::BAD_REQUEST,
            "A value in the request body contains a NUL character, which a step cannot receive, so the runbook was not started.",
        ),
    ];
    for (security, change, starts_before, body, refused_with, why) in cases {
        let webhook = Webhook::counted_by(security, vec![manual_step()], Some(one_minute()));
        for _ in 0..starts_before {
            let (status, _, answer) = webhook.call_with(b"{}").await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        webhook.change(change)?;
        let (status, _, answer) = webhook.call_as(&[], body.to_string().into_bytes()).await?;
        assert_eq!((status, answer), (refused_with, refusal(why)));
    }

    let webhook = Webhook::new(limits());
    let get = Request::get(&webhook.url).body(Body::empty())?;
    let (status, headers, answer) = webhook.send(get, None).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::METHOD_NOT_ALLOWED,
            refusal("Send a POST request to start this runbook. A GET request never starts it, so a link preview cannot run it by accident.")
        )
    );
    assert_eq!(headers[header::ALLOW], "POST");
    Ok(())
}

/// Every address of an IPv6 network has its own allowance, and the network has one for ten
/// addresses: the page says 120 calls a minute from one address and 1200 from one /64.
#[tokio::test]
async fn the_addresses_of_one_ipv6_network_share_the_networks_allowance() -> TestResult {
    let two_an_address = ServerSecurityConfig {
        webhook_ip_per_minute: 2,
        ..roomy()
    };
    let webhook = Webhook::counted_by(two_an_address, vec![manual_step()], Some(one_minute()));
    for call in 0..20 {
        let address = format!("2001:db8:0:1::{:x}", call % 10 + 1);
        let (status, _, answer) = webhook.call(&[address.as_str()], None).await?;
        assert_eq!(status, StatusCode::OK, "{address}: {answer}");
    }
    let (status, headers, answer) = webhook.call(&["2001:db8:0:1:ffff::"], None).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::TOO_MANY_REQUESTS,
            refusal("Too many calls to runbook webhooks from your network. Try again in a minute.")
        )
    );
    assert!(headers.contains_key(header::RETRY_AFTER));

    // Another network has an allowance of its own.
    let (status, _, answer) = webhook.call(&["2001:db8:0:2::1"], None).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

const FORM: &str = "application/x-www-form-urlencoded";

#[tokio::test]
async fn a_forms_fields_are_the_runs_inputs() -> TestResult {
    let webhook = Webhook::new(roomy());
    for (form, inputs) in [
        ("host=web-1&n=1", json!({ "host": "web-1", "n": "1" })),
        (
            "payload=%7B%22a%22%3A1%7D",
            json!({ "payload": "{\"a\":1}" }),
        ),
        (
            "alert[name]=CPU&list[]=1&list[]=2",
            json!({ "alert": { "name": "CPU" }, "list": ["1", "2"] }),
        ),
        ("", json!({})),
        // What `curl -d` says of any body.
        (r#"{"host":"web-1"}"#, json!({ "host": "web-1" })),
    ] {
        assert_eq!(webhook.inputs_from(FORM, form).await?, inputs, "{form}");
    }

    // A form is held to what inputs may be, as JSON is.
    let log = format!("log={}", "a".repeat(RUNBOOK_INPUTS_MAX_BYTES));
    for (form, status) in [
        (log, StatusCode::PAYLOAD_TOO_LARGE),
        ("log=a%00b".to_owned(), StatusCode::BAD_REQUEST),
    ] {
        let (answered, _, _) = webhook
            .call_as(&[("content-type", FORM)], form.into_bytes())
            .await?;
        assert_eq!(answered, status);
    }
    Ok(())
}

#[tokio::test]
async fn a_body_that_is_neither_json_nor_a_form_starts_the_run_without_inputs() -> TestResult {
    let webhook = Webhook::new(roomy());
    let file = "--part\r\nContent-Disposition: form-data; name=\"host\"\r\n\r\nweb-1\r\n--part--";
    for (content_type, body) in [
        ("text/plain", b"CPU is high on web-1".to_vec()),
        ("text/plain", b"[1, 2]".to_vec()),
        ("text/plain", b"{\"host\": ".to_vec()),
        ("text/plain", vec![b'{'; RUNBOOK_INPUTS_MAX_BYTES + 1]),
        (
            "application/xml",
            b"<alert><host>web-1</host></alert>".to_vec(),
        ),
        ("application/octet-stream", vec![0, 159, 146, 150]),
        (
            "multipart/form-data; boundary=part",
            file.as_bytes().to_vec(),
        ),
        (
            "multipart/form-data; boundary=part",
            file.repeat(1_000).into_bytes(),
        ),
        ("", b"CPU is high on web-1".to_vec()),
    ] {
        let inputs = webhook.inputs_from(content_type, body).await?;
        assert_eq!(inputs, json!({}), "{content_type}");
    }
    let (status, _, answer) = webhook.call_with(b"CPU is high on web-1").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(webhook.inputs_of(&answer)?, json!({}));
    Ok(())
}

#[tokio::test]
async fn a_json_object_is_read_whatever_its_type_says() -> TestResult {
    let mut webhook = Webhook::new(roomy());
    let inputs = json!({ "host": "web-1", "id": 9_007_199_254_740_993_i64 });
    let object = inputs.to_string();
    let marked = format!("\u{feff}{object}");
    for (content_type, body) in [
        ("application/json", &object),
        ("application/json; charset=utf-8", &marked),
        ("application/cloudevents+json", &object),
        ("application/vnd.api+json", &marked),
        ("text/plain", &object),
        ("application/xml", &object),
        (FORM, &marked),
    ] {
        let read = webhook.inputs_from(content_type, body.as_str()).await?;
        assert_eq!(read, inputs, "{content_type}");
    }
    let too_large = json!({ "log": "a".repeat(RUNBOOK_INPUTS_MAX_BYTES) }).to_string();
    let (status, _, _) = webhook
        .call_as(
            &[("content-type", "text/plain")],
            format!("\u{feff}{too_large}").into_bytes(),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // The App unpacks a gzip body before the webhook reads it.
    let unpacks = GzipRequestBody::new(RequestBodyLimit::large());
    webhook.app = webhook
        .app
        .layer(from_fn(move |request: Request<Body>, next: Next| {
            unpacks.handle(request, next)
        }));
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(object.as_bytes())?;
    let packed = packed.finish()?;
    for content_type in ["application/json", "text/plain"] {
        let headers = [("content-type", content_type), ("content-encoding", "gzip")];
        let (status, _, answer) = webhook.call_as(&headers, packed.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{content_type}: {answer}");
        assert_eq!(webhook.inputs_of(&answer)?, inputs, "{content_type}");
    }
    Ok(())
}

#[tokio::test]
async fn a_call_leaves_the_rate_window_a_minute_after_it_came() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = RunbookServerState::new(Arc::new(engine));
    let limiter = &state.registration_limiter;
    let (key, t0) = ("ip:203.0.113.9", Utc::now());
    let at = |seconds: i64| t0 + TimeDelta::seconds(seconds);
    assert_eq!(limiter.try_consume(key, 2, t0), Ok(()));
    assert_eq!(limiter.try_consume(key, 2, at(20)), Ok(()));
    // Full until the first call is a minute old.
    assert_eq!(limiter.try_consume(key, 2, at(30)), Err(30));
    assert_eq!(limiter.try_consume(key, 2, at(61)), Ok(()));
    assert_eq!(limiter.try_consume(key, 2, at(62)), Err(18));
    // Another key is counted apart.
    assert_eq!(limiter.try_consume("ip:198.51.100.4", 2, at(62)), Ok(()));
    Ok(())
}

/// A shared counter that cannot be reached: Valkey is away.
#[derive(Debug)]
struct AwayCounter;

#[async_trait::async_trait]
impl RateLimitStore for AwayCounter {
    fn now_ms(&self) -> u64 {
        u64::try_from(Utc::now().timestamp_millis()).unwrap_or_default()
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(away())
    }

    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(away())
    }

    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(away())
    }

    async fn check_and_add_distinct(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(away())
    }

    async fn claim_once(&self, _: &str, _: &str, _: u64) -> Result<bool, RateLimitStoreError> {
        Err(away())
    }
}

fn away() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("connection refused".to_string())
}

/// While the counter every replica shares cannot be reached, a call is refused with 503 in
/// Node's words and starts nothing, rather than counted by one process alone, which would let a
/// caller past the limit once per replica (`RunbookWebhookRateLimitOutcome.CounterUnavailable`).
/// With the counter there, the limits are counted in it.
#[tokio::test]
async fn while_the_shared_counter_is_away_a_call_starts_nothing() -> TestResult {
    let away = Webhook::counted_by(
        ServerSecurityConfig::default(),
        vec![manual_step()],
        Some(Arc::new(AwayCounter)),
    );
    for _ in 0..2 {
        let (status, headers, body) = away.call(&["203.0.113.9"], None).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, refusal(RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE));
        assert!(!headers.contains_key(header::RETRY_AFTER));
    }
    assert_eq!(
        RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
        "Runbook webhooks cannot start runs right now. Try again in a minute."
    );

    let shared: Arc<dyn RateLimitStore> = Arc::new(InMemoryRateLimitStore::new());
    let counted = Webhook::counted_by(
        one_call_per_address(1),
        vec![manual_step()],
        Some(Arc::clone(&shared)),
    );
    let (status, _, body) = counted.call(&["203.0.113.9"], None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(counted.caller_of(&body)?.is_object());
    let (status, headers, body) = counted.call(&["203.0.113.9"], None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body["message"],
        "Too many calls to runbook webhooks from your network. Try again in a minute."
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
    Ok(())
}
