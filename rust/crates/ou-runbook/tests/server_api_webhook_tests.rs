//! A runbook's public webhook (`POST /runbook/webhook/:runbookId/:secretKey`)
//! against Node's `packages/App/FeatureSet/Runbook/API/RunbookWebhook.ts`.

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, generate_webhook_secret_key, Runbook, RunbookExecutionEngine, RunbookServerState,
    RunbookStep, RunbookStepType, ServerSecurityConfig,
};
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
    }
}

struct Webhook {
    app: Router,
    engine: Arc<RunbookExecutionEngine>,
    url: String,
}

impl Webhook {
    fn new(security: ServerSecurityConfig) -> Self {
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
            steps: vec![manual_step()],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        };
        let url = format!("/runbook/webhook/{}/{key}", runbook.id);
        engine.upsert_runbook(runbook);
        let app = build_router(Arc::new(RunbookServerState::with_security(
            engine.clone(),
            security,
        )));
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
        let mut request = builder.body(Body::empty())?;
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
