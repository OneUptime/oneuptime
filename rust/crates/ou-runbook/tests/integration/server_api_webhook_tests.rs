//! A runbook's public webhook (`POST /runbook/webhook/:runbookId/:secretKey`)
//! against Node's `packages/App/FeatureSet/Runbook/API/RunbookWebhook.ts`.

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use chrono::{TimeDelta, Utc};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, generate_webhook_secret_key, Runbook, RunbookExecutionEngine, RunbookServerState,
    RunbookStep, RunbookStepType, ServerSecurityConfig,
    RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
};
use ou_security::{DistinctRefusal, InMemoryRateLimitStore, RateLimitStore, RateLimitStoreError};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn manual_step() -> RunbookStep {
    RunbookStep {
        id: "s1".to_string(),
        name: "Look at it".to_string(),
        step_type: RunbookStepType::Manual,
        script: String::new(),
        payload: json!({}),
        runner_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        external_mcp_server_id: None,
        secret_variable_names: Vec::new(),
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
        Self::with_steps(security, vec![manual_step()])
    }

    fn with_steps(security: ServerSecurityConfig, steps: Vec<RunbookStep>) -> Self {
        Self::counted_by(security, steps, None)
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
        let request = Request::builder()
            .method(Method::POST)
            .uri(&self.url)
            .body(Body::from(body))?;
        self.send(request, None).await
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

    /// Where the run `body` started says it was called from.
    fn caller_of(&self, body: &Value) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let id = Uuid::parse_str(body["runbookExecutionId"].as_str().ok_or("no run")?)?;
        let execution = self.engine.get_execution(id).ok_or("run not stored")?;
        Ok(execution.trigger_details)
    }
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
        webhook.caller_of(&body)?.as_deref(),
        Some("webhook:203.0.113.9")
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
        webhook.caller_of(&body)?.as_deref(),
        Some("webhook:2001:db8::7")
    );

    // Fewer entries than proxies: the request did not come through them, so
    // the connection's own peer is the caller.
    let (status, _, body) = webhook
        .call(&["9.9.9.9"], Some("[::ffff:192.0.2.5]:51234"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        webhook.caller_of(&body)?.as_deref(),
        Some("webhook:192.0.2.5")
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
    assert_eq!(webhook.caller_of(&body)?, None);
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
        webhook.caller_of(&body)?.as_deref(),
        Some("webhook:198.51.100.20")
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
        ("1.1.1.1, [2001:db8::8]", Some("webhook:2001:db8::8")),
        ("1.1.1.1, 203.0.113.7:51234", Some("webhook:203.0.113.7")),
        // An empty entry, and one longer than any address, are no address.
        ("203.0.113.9,", None),
        (too_long.as_str(), None),
    ] {
        let (status, _, body) = webhook.call(&[forwarded_for], None).await?;
        assert_eq!(status, StatusCode::OK, "{forwarded_for}");
        assert_eq!(
            webhook.caller_of(&body)?.as_deref(),
            caller,
            "{forwarded_for}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_webhook_call_the_runbook_cannot_take_is_refused() -> TestResult {
    let webhook = Webhook::new(roomy());
    let (status, _, body) = webhook.call_with(b"{\"host\": ").await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "message": "Send a JSON object as the request body, or no body." })
        )
    );

    let empty = Webhook::with_steps(roomy(), Vec::new());
    let (status, _, body) = empty.call_with(b"{}").await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "message": "Runbook has no steps to run" })
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_call_leaves_the_rate_window_a_minute_after_it_came() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = RunbookServerState::new(Arc::new(engine));
    let limiter = &state.webhook_limiter;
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
        assert_eq!(
            body,
            json!({ "message": RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE })
        );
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
    assert!(counted.caller_of(&body)?.is_some());
    let (status, headers, body) = counted.call(&["203.0.113.9"], None).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body["message"],
        "Too many calls to runbook webhooks from your network. Try again in a minute."
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
    Ok(())
}
