//! Comprehensive unit, live Valkey, and HTTP integration tests for Node-parity
//! `McpClosedLoopEvent`, `McpEventBroadcaster`, and `McpEventsRouteHandler` (`#13949`).

use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::routing::post;
use axum::Router;
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt as _;
use ou_cache::{AtomicCacheBackend, CacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_db_pg::{PermissionScope, UserPermission};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_mcp::*;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect_valkey() -> Option<Arc<ValkeyCacheBackend>> {
    let url = std::env::var("OU_TEST_VALKEY_URL").ok()?;
    ValkeyCacheBackend::connect(&url).await.ok().map(Arc::new)
}

#[derive(Debug)]
struct ScriptedProjectGuard {
    blocked_project: Option<String>,
    plan_cutoff_project: Option<String>,
}

#[async_trait]
impl ProjectEventAccessGuard for ScriptedProjectGuard {
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, String> {
        Ok(self
            .blocked_project
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(project_id)))
    }

    async fn api_key_plan_cutoff_refusal(&self, project_id: &str) -> Option<String> {
        self.plan_cutoff_project
            .as_deref()
            .filter(|p| p.eq_ignore_ascii_case(project_id))
            .map(|_| "Your plan requires upgrading to use API keys.".to_string())
    }
}

#[derive(Debug)]
struct DynamicDns {
    ips: Mutex<Vec<IpAddr>>,
}

impl DynamicDns {
    fn new(ips: Vec<IpAddr>) -> Self {
        Self {
            ips: Mutex::new(ips),
        }
    }

    fn set_ips(&self, ips: Vec<IpAddr>) {
        *self.ips.lock() = ips;
    }
}

#[async_trait]
impl WebhookDnsResolver for DynamicDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        Ok(self.ips.lock().clone())
    }
}

fn make_event(
    event_id: &str,
    project_id: &str,
    event_type: McpClosedLoopEventType,
) -> McpClosedLoopEvent {
    McpClosedLoopEvent {
        event_id: event_id.to_string(),
        event_type,
        timestamp: Utc::now().to_rfc3339(),
        project_id: project_id.to_string(),
        service_id: Some("svc-checkout".to_string()),
        service_name: Some("Checkout Service".to_string()),
        code_repository_id: Some("repo-app".to_string()),
        repository_full_name: Some("acme/checkout".to_string()),
        pull_request_number: Some(42),
        pull_request_url: Some("https://github.com/acme/checkout/pull/42".to_string()),
        severity: Some(McpClosedLoopEventSeverity::High),
        summary: "Regression detected on Checkout Service".to_string(),
        details: Map::new(),
        deep_link_url: format!("https://oneuptime.test/{project_id}/ai"),
        is_private_record: false,
    }
}

#[test]
fn closed_loop_event_redaction_secret_scrubbing_filtering_and_sse_framing() -> TestResult {
    // 1. Secret scrubbing covers PEM keys, Bearer/Basic/Token, JSON/kv secrets, tokens, JWTs, URL creds
    //    while preserving non-sensitive token-count fields.
    let pem =
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA12345\n-----END RSA PRIVATE KEY-----";
    let jwt =
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let ghp = "ghp_1234567890abcdefghij1234567890";
    let aws = "AKIAIOSFODNN7EXAMPLE";
    let openai = "sk-proj-abcdefghijklmnopqrstuvwxyz1234";
    let oumcp = "oumcp_at_abcdefghijklmnopqrstuvwxyz";
    let raw = format!(
        "Key: {pem} Auth: Bearer secret_token_12345 {ghp} {aws} {openai} {oumcp} jwt={jwt} db=postgres://admin:supersecret@db.internal:5432/app password=my-pass-1"
    );
    let scrubbed = scrub_secrets_from_text(&raw);
    for leaked in [
        "MIIEowIBAAKCAQEA12345",
        "secret_token_12345",
        ghp,
        aws,
        openai,
        oumcp,
        jwt,
        "supersecret",
        "my-pass-1",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "scrubbed text leaked secret '{leaked}': {scrubbed}"
        );
    }
    assert!(scrubbed.contains(MCP_EVENT_REDACTED_PLACEHOLDER));

    // Record scrubbing redacts sensitive keys but preserves non-sensitive token counts.
    let mut details = Map::new();
    details.insert("apiKey".to_string(), json!("secret-api-key-val"));
    details.insert("tokenCount".to_string(), json!(4200));
    details.insert("totalTokens".to_string(), json!(9000));
    details.insert("hasSecret".to_string(), json!(true));
    let scrubbed_rec = scrub_secrets_from_record(&details);
    assert_eq!(
        scrubbed_rec["apiKey"],
        json!(MCP_EVENT_REDACTED_PLACEHOLDER)
    );
    assert_eq!(scrubbed_rec["tokenCount"], json!(4200));
    assert_eq!(scrubbed_rec["totalTokens"], json!(9000));
    assert_eq!(scrubbed_rec["hasSecret"], json!(true));

    // 2. Private record redaction strips non-allowlisted fields & replaces summary.
    let mut priv_ev = make_event(
        "ev-priv",
        "proj-1",
        McpClosedLoopEventType::InsightCodeFault,
    );
    priv_ev.is_private_record = true;
    priv_ev.summary = "Sensitive customer PII crash in checkout".to_string();
    priv_ev
        .details
        .insert("insightId".to_string(), json!("ins-123"));
    priv_ev
        .details
        .insert("classification".to_string(), json!("code-fault"));
    priv_ev
        .details
        .insert("stackTrace".to_string(), json!("secret customer stack"));
    let sanitized = sanitize_event_for_delivery(&priv_ev);
    assert_eq!(
        sanitized.summary,
        "A code-fault AI insight was detected. View details in OneUptime."
    );
    assert!(sanitized.service_name.is_none());
    assert!(sanitized.repository_full_name.is_none());
    assert!(sanitized.pull_request_url.is_none());
    assert_eq!(sanitized.details["redacted"], json!(true));
    assert_eq!(sanitized.details["insightId"], json!("ins-123"));
    assert!(sanitized.details.get("stackTrace").is_none());

    // 3. SSE frame injection stripping (CR/LF stripped from id/comment).
    let mut injected = make_event(
        "ev-1\nevent: forged\ndata: evil",
        "proj-1",
        McpClosedLoopEventType::FixVerified,
    );
    injected.summary = "Clean summary".to_string();
    let frame = format_sse_event(&injected);
    assert!(frame.starts_with("id: ev-1 event: forged data: evil\nevent: fix.verified\ndata: "));
    assert_eq!(format_sse_comment("hello\nworld"), ": hello world\n\n");
    assert_eq!(format_sse_retry(100), "retry: 1000\n\n");
    assert_eq!(format_sse_retry(999_999), "retry: 300000\n\n");

    // 4. Filter query parsing and matching.
    let filter = parse_mcp_event_filter_query(&McpEventFilterQueryInput {
        types: vec!["fix.regressed,pr.ci_failed".to_string()],
        service_id: vec!["svc-checkout".to_string()],
        code_repository_id: vec!["repo-app".to_string()],
        ..McpEventFilterQueryInput::default()
    })
    .map_err(|e| format!("expected valid filter: {e}"))?;
    let matching_ev = make_event("e1", "proj-1", McpClosedLoopEventType::FixRegressed);
    assert!(matches_mcp_event_filter(&matching_ev, &filter));
    let wrong_type = make_event("e2", "proj-1", McpClosedLoopEventType::FixVerified);
    assert!(!matches_mcp_event_filter(&wrong_type, &filter));

    assert!(parse_mcp_event_filter_query(&McpEventFilterQueryInput {
        types: vec!["unknown.type".to_string()],
        ..McpEventFilterQueryInput::default()
    })
    .is_err());

    // 5. Webhook subscription input validation.
    assert!(validate_webhook_subscription_input(&json!({
        "url": "https://agent.example.com/hook",
        "secret": "short"
    }))
    .is_err());
    assert!(validate_webhook_subscription_input(&json!({
        "url": "https://agent.example.com/hook",
        "secret": "valid-secret-with-\nnewline"
    }))
    .is_err());
    assert!(validate_webhook_subscription_input(&json!({
        "url": "https://agent.example.com/hook",
        "eventTypes": []
    }))
    .is_err());
    let valid_input = validate_webhook_subscription_input(&json!({
        "url": "https://agent.example.com/hook",
        "secret": "super-secret-signing-key-1234",
        "eventTypes": ["deploy.regressed"],
        "serviceIds": ["svc-1"],
        "codeRepositoryIds": ["repo-1"],
        "enabled": true
    }))?;
    assert_eq!(
        valid_input.event_types,
        vec![McpClosedLoopEventType::DeployRegressed]
    );

    Ok(())
}

#[tokio::test]
async fn valkey_persists_webhooks_across_broadcasters_and_fans_out_pubsub_without_self_echo(
) -> TestResult {
    let Some(valkey) = connect_valkey().await else {
        return Ok(());
    };
    let project_id = format!("proj-{}", Uuid::new_v4());
    let store_key = webhook_store_cache_key(&project_id);
    let _ = valkey.delete(&store_key).await;

    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "agent.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));

    let cache_be: Arc<dyn CacheBackend> = valkey.clone();
    let atomic_be: Arc<dyn AtomicCacheBackend> = valkey.clone();
    let pubsub_be: Arc<dyn PubSubBackend> = valkey.clone();

    let replica_a = Arc::new(
        McpEventBroadcaster::new()
            .with_cache_and_pubsub(
                cache_be.clone(),
                Some(atomic_be.clone()),
                Some(pubsub_be.clone()),
            )
            .with_dns_resolver(dns.clone()),
    );
    let replica_b = Arc::new(
        McpEventBroadcaster::new()
            .with_cache_and_pubsub(cache_be, Some(atomic_be), Some(pubsub_be))
            .with_dns_resolver(dns),
    );

    // 1. Register webhook on replica A -> persisted in live Valkey under `mcp-agent-event-webhooks-<projectId>`.
    let created = replica_a
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: "https://agent.example.com/events".to_string(),
            secret: Some("valkey-persisted-secret-12345".to_string()),
            event_types: Some(vec![McpClosedLoopEventType::DeployRegressed]),
            service_ids: Some(vec!["svc-checkout".to_string()]),
            code_repository_ids: None,
            enabled: Some(false), // disabled so publish below tests pub/sub without external HTTP
        })
        .await?;

    let raw_valkey = valkey.get(&store_key).await?;
    assert!(
        raw_valkey.is_some(),
        "webhook subscription must persist in Valkey under {store_key}"
    );

    // Replica B immediately sees the persisted subscription.
    let listed_on_b = replica_b.list_webhook_subscriptions(&project_id).await?;
    assert_eq!(listed_on_b.len(), 1);
    assert_eq!(listed_on_b[0].id, created.id);
    assert_eq!(listed_on_b[0].secret, "valkey-persisted-secret-12345");

    // 2. Valkey Pub/Sub fan-out from replica A to replica B, with zero self-echo on replica A.
    let handle_a = replica_a.start_pubsub_listener().await?;
    let handle_b = replica_b.start_pubsub_listener().await?;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let mut sub_a = replica_a
        .register_sse_subscriber(&project_id, McpEventFilter::default(), None)
        .map_err(|r| r.message().to_string())?;
    let mut sub_b = replica_b
        .register_sse_subscriber(&project_id, McpEventFilter::default(), None)
        .map_err(|r| r.message().to_string())?;
    let mut sub_other_tenant = replica_b
        .register_sse_subscriber("other-tenant-proj", McpEventFilter::default(), None)
        .map_err(|r| r.message().to_string())?;

    let ev_id = format!("pubsub-ev-{}", Uuid::new_v4());
    let pub_res = replica_a
        .publish_deploy_regression(DeployRegressionInput {
            project_id: project_id.clone(),
            insight_id: "ins-99".to_string(),
            change_id: Some("chg-1".to_string()),
            service_id: Some("svc-checkout".to_string()),
            service_name: Some("Checkout".to_string()),
            code_repository_id: Some("repo-app".to_string()),
            repository_full_name: Some("acme/checkout".to_string()),
            pull_request_number: None,
            pull_request_url: None,
            severity: Some("critical".to_string()),
            title: None,
            reasons: vec!["p99 latency spiked 4x".to_string()],
            commit_sha: Some("deadbeef".to_string()),
            version: Some("v2.3.1".to_string()),
            previous_version: Some("v2.3.0".to_string()),
            environment: Some("production".to_string()),
            deep_link_url: None,
            is_private_record: false,
            event_id: Some(ev_id.clone()),
        })
        .await;
    assert!(pub_res.published_to_redis);
    assert_eq!(pub_res.local_subscribers_notified, 1);

    // Replica B's subscriber receives the event over Valkey Pub/Sub!
    let got_b = tokio::time::timeout(Duration::from_secs(3), sub_b.recv())
        .await?
        .ok_or("replica B subscriber closed")?;
    assert_eq!(got_b.event_id, ev_id);
    assert_eq!(got_b.event_type, McpClosedLoopEventType::DeployRegressed);
    assert_eq!(got_b.severity, Some(McpClosedLoopEventSeverity::Critical));

    // Replica A's subscriber receives the event ONCE (own Pub/Sub echo ignored!).
    let got_a = tokio::time::timeout(Duration::from_secs(1), sub_a.recv())
        .await?
        .ok_or("replica A subscriber closed")?;
    assert_eq!(got_a.event_id, ev_id);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), sub_a.recv())
            .await
            .is_err(),
        "replica A must ignore its own Pub/Sub echo"
    );

    // Different project on replica B receives NOTHING.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), sub_other_tenant.recv())
            .await
            .is_err(),
        "cross-tenant subscriber must never receive another project's event"
    );

    // 3. Delete cleans up Valkey key when last webhook is removed.
    assert!(
        replica_b
            .delete_webhook_subscription(&project_id, &created.id)
            .await?
    );
    assert!(valkey.get(&store_key).await?.is_none());

    if let Some(h) = handle_a {
        h.abort();
    }
    if let Some(h) = handle_b {
        h.abort();
    }
    Ok(())
}

#[tokio::test]
async fn outbound_webhook_delivery_signs_dedups_retries_and_blocks_ssrf_rebinding() -> TestResult {
    #[derive(Clone)]
    struct ReceivedCall {
        headers: HeaderMap,
        body: String,
    }

    #[derive(Clone)]
    struct MockReceiver {
        calls: Arc<Mutex<Vec<ReceivedCall>>>,
        statuses: Arc<Mutex<Vec<StatusCode>>>,
        attempt_counter: Arc<AtomicUsize>,
    }

    let receiver = MockReceiver {
        calls: Arc::new(Mutex::new(Vec::new())),
        statuses: Arc::new(Mutex::new(vec![
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::OK,
        ])),
        attempt_counter: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route(
            "/webhook",
            post(
                |State(st): State<MockReceiver>, headers: HeaderMap, body: String| async move {
                    let idx = st.attempt_counter.fetch_add(1, Ordering::SeqCst);
                    st.calls.lock().push(ReceivedCall { headers, body });
                    let statuses = st.statuses.lock();
                    statuses.get(idx).copied().unwrap_or(StatusCode::OK)
                },
            ),
        )
        .with_state(receiver.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Strict SSRF check rejects private/loopback/metadata/CGNAT/ULA IPs by default.
    for (label, ip) in [
        ("loopback-v4", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))),
        ("rfc1918", IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))),
        ("metadata", IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))),
        ("cgnat", IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))),
        ("loopback-v6", IpAddr::V6(Ipv6Addr::LOCALHOST)),
        (
            "ula-v6",
            IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1)),
        ),
    ] {
        let bad_dns = DynamicDns::new(vec![ip]);
        let res = validate_webhook_url(
            "https://evil.example.com/hook",
            &bad_dns,
            &default_webhook_ssrf_policy(),
        )
        .await;
        assert!(res.is_err(), "SSRF policy must reject {label} ({ip})");
    }

    // Where the installation blocks private addresses, an internal name reads as one that does
    // not exist; elsewhere the person is told which it is, but never the address (#17279).
    let refused = |opaque_errors: bool, found: Vec<IpAddr>| async move {
        let policy = SsrfPolicy {
            opaque_errors,
            ..default_webhook_ssrf_policy()
        };
        let mut dns = StaticWebhookDnsResolver::new();
        if !found.is_empty() {
            dns = dns.with_host("db.example.com", found);
        }
        validate_webhook_url("https://db.example.com/hook", &dns, &policy)
            .await
            .map_err(|error| error.to_string())
            .err()
    };
    let internal = vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))];
    let not_reached = Some("Agent event webhook URL could not be reached.".to_string());
    assert_eq!(refused(true, Vec::new()).await, not_reached);
    assert_eq!(refused(true, internal.clone()).await, not_reached);
    assert_eq!(
        refused(false, Vec::new()).await.as_deref(),
        Some("Agent event webhook URL hostname could not be resolved via DNS.")
    );
    assert_eq!(
        refused(false, internal).await.as_deref(),
        Some("Agent event webhook URL resolves to a private network address and is not allowed.")
    );

    // Loopback-allowlisted broadcaster to test live HTTP signing, retries, and Valkey dedup.
    let valkey = connect_valkey().await;
    let project_id = format!("proj-wh-{}", Uuid::new_v4());
    let dynamic_dns = Arc::new(DynamicDns::new(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));
    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("receiver.test".to_string())],
        ..SsrfPolicy::default()
    };

    let mut broadcaster = McpEventBroadcaster::new()
        .with_dns_resolver(dynamic_dns.clone())
        .with_ssrf_policy(loopback_policy)
        .with_retry_delays(vec![Duration::from_millis(5), Duration::from_millis(5)])
        .with_dashboard_client_url("https://dashboard.oneuptime.test");
    if let Some(ref vk) = valkey {
        broadcaster = broadcaster.with_cache_and_pubsub(vk.clone(), Some(vk.clone()), None);
    }

    let secret = "test-webhook-signing-secret-0123456789";
    let sub = broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: format!("http://receiver.test:{port}/webhook"),
            secret: Some(secret.to_string()),
            event_types: Some(vec![
                McpClosedLoopEventType::PrCiFailed,
                McpClosedLoopEventType::InsightCodeFault,
            ]),
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await?;

    // 1. Retries 500 -> 503 -> 200 (3 attempts) and verifies HMAC-SHA256 & headers.
    let ev_id = format!("ci-ev-{}", Uuid::new_v4());
    let res1 = broadcaster
        .publish_ci_failure(CiFailureInput {
            project_id: project_id.clone(),
            pull_request_number: 88,
            pull_request_url: Some("https://github.com/acme/web/pull/88".to_string()),
            pull_request_record_id: Some("pr-rec-88".to_string()),
            ai_run_id: Some("run-88".to_string()),
            service_id: Some("svc-web".to_string()),
            service_name: Some("web".to_string()),
            code_repository_id: Some("repo-web".to_string()),
            repository_full_name: Some("acme/web".to_string()),
            failing_check_names: vec!["unit-tests".to_string(), "clippy".to_string()],
            head_sha: Some("abcdef123".to_string()),
            attempt_number: Some(3),
            max_attempts: Some(3),
            failure_summary: Some("tests failed".to_string()),
            deep_link_url: None,
            is_private_record: false,
            event_id: Some(ev_id.clone()),
        })
        .await;
    assert_eq!(res1.webhooks_dispatched, 1);
    assert_eq!(res1.webhooks_delivered, 1);
    assert_eq!(res1.webhook_results[0].attempts, 3);
    assert_eq!(res1.webhook_results[0].status_code, Some(200));

    let calls = receiver.calls.lock().clone();
    assert_eq!(calls.len(), 3);
    let last = &calls[2];
    assert_eq!(
        last.headers
            .get("x-oneuptime-event")
            .and_then(|v| v.to_str().ok()),
        Some("pr.ci_failed")
    );
    assert_eq!(
        last.headers
            .get("x-oneuptime-delivery")
            .and_then(|v| v.to_str().ok()),
        Some(ev_id.as_str())
    );
    assert_eq!(
        last.headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
        Some(AGENT_WEBHOOK_USER_AGENT)
    );
    let sig_header = last
        .headers
        .get("x-oneuptime-signature-256")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing signature header")?;
    assert_eq!(sig_header, sign_agent_webhook_payload(secret, &last.body));

    // 2. Re-publishing the same eventId is deduplicated (0 HTTP calls!).
    let res_dup = broadcaster
        .publish_ci_failure(CiFailureInput {
            project_id: project_id.clone(),
            pull_request_number: 88,
            pull_request_url: None,
            pull_request_record_id: None,
            ai_run_id: None,
            service_id: None,
            service_name: None,
            code_repository_id: None,
            repository_full_name: None,
            failing_check_names: vec![],
            head_sha: None,
            attempt_number: None,
            max_attempts: None,
            failure_summary: None,
            deep_link_url: None,
            is_private_record: false,
            event_id: Some(ev_id.clone()),
        })
        .await;
    assert_eq!(res_dup.webhooks_dispatched, 1);
    assert_eq!(res_dup.webhooks_delivered, 0);
    assert!(res_dup.webhook_results[0].deduplicated);
    assert_eq!(res_dup.webhook_results[0].attempts, 0);
    assert_eq!(receiver.calls.lock().len(), 3);

    // 3. Non-retryable 400 stops after 1 attempt (NO retry).
    receiver.calls.lock().clear();
    receiver.attempt_counter.store(0, Ordering::SeqCst);
    *receiver.statuses.lock() = vec![StatusCode::BAD_REQUEST, StatusCode::OK];

    let ev_400 = format!("cf-ev-{}", Uuid::new_v4());
    let res_400 = broadcaster
        .publish_code_fault_insight(CodeFaultInsightInput {
            project_id: project_id.clone(),
            insight_id: "ins-400".to_string(),
            insight_type: Some("Exception".to_string()),
            severity: Some("high".to_string()),
            service_id: Some("svc-api".to_string()),
            service_name: Some("api".to_string()),
            code_repository_id: None,
            repository_full_name: None,
            title: Some("Null deref".to_string()),
            summary: None,
            telemetry_exception_id: Some("ex-1".to_string()),
            trace_id: Some("trace-1".to_string()),
            occurrence_count: Some(15),
            deep_link_url: None,
            is_private_record: false,
            event_id: Some(ev_400.clone()),
        })
        .await;
    assert_eq!(res_400.webhooks_delivered, 0);
    assert_eq!(res_400.webhook_results[0].attempts, 1);
    assert_eq!(res_400.webhook_results[0].status_code, Some(400));

    // 4. DNS rebinding to metadata IP at delivery time under strict SSRF policy is refused (0 attempts!).
    let rebind_dns = Arc::new(DynamicDns::new(vec![IpAddr::V4(Ipv4Addr::new(
        93, 184, 216, 34,
    ))]));
    let strict_broadcaster = McpEventBroadcaster::new().with_dns_resolver(rebind_dns.clone());
    strict_broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: "https://rebind.example.com/webhook".to_string(),
            secret: Some(secret.to_string()),
            event_types: Some(vec![McpClosedLoopEventType::InsightCodeFault]),
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await?;
    rebind_dns.set_ips(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]);
    let ev_rebind = format!("rebind-ev-{}", Uuid::new_v4());
    let res_rebind = strict_broadcaster
        .publish_code_fault_insight(CodeFaultInsightInput {
            project_id: project_id.clone(),
            insight_id: "ins-rebind".to_string(),
            insight_type: None,
            severity: None,
            service_id: None,
            service_name: None,
            code_repository_id: None,
            repository_full_name: None,
            title: Some("Rebind test".to_string()),
            summary: None,
            telemetry_exception_id: None,
            trace_id: None,
            occurrence_count: None,
            deep_link_url: None,
            is_private_record: false,
            event_id: Some(ev_rebind.clone()),
        })
        .await;
    assert_eq!(res_rebind.webhooks_dispatched, 1);
    assert_eq!(res_rebind.webhooks_delivered, 0);
    assert_eq!(res_rebind.webhook_results[0].attempts, 0);
    assert!(res_rebind.webhook_results[0].error.is_some());

    // Cleanup Valkey keys.
    if let Some(ref vk) = valkey {
        let _ = vk.delete(&webhook_store_cache_key(&project_id)).await;
        for id in [ev_id, ev_400, ev_rebind] {
            let _ = vk
                .delete(&webhook_dedupe_cache_key(&format!("{}:{id}", sub.id)))
                .await;
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn http_routes_enforce_caps_filters_heartbeats_rbac_blocked_plan_and_tenant_isolation(
) -> TestResult {
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "secret-key");
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "owner-a",
        ApiKeyIdentity {
            project_id: Some("proj-a".to_string()),
            key_id: None,
            key_name: "Owner A".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "no-perm-a",
        ApiKeyIdentity {
            project_id: Some("proj-a".to_string()),
            key_id: None,
            key_name: "Billing Only".to_string(),
            permissions: vec![UserPermission::allow("ReadBilling")],
            can_write: true,
            is_master_admin: false,
        },
    );
    // Events and webhooks are the whole project's: a grant for some labels, one for owned
    // records and one a block takes part of away reach neither.
    let read = "ReadCodeRepository";
    let write = "EditCodeRepository";
    for (key, permissions) in [
        (
            "labelled-a",
            vec![
                UserPermission::allow(read).with_labels(["payments"]),
                UserPermission::allow(write).with_labels(["payments"]),
            ],
        ),
        (
            "owned-a",
            vec![
                UserPermission::allow(read).with_scope(PermissionScope::Owned),
                UserPermission::allow(write).with_scope(PermissionScope::Owned),
            ],
        ),
        (
            "partly-blocked-a",
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block(read).with_labels(["payments"]),
                UserPermission::block(write).with_labels(["payments"]),
            ],
        ),
    ] {
        api_keys.insert(
            key,
            ApiKeyIdentity {
                project_id: Some("proj-a".to_string()),
                key_id: None,
                key_name: key.to_string(),
                permissions,
                can_write: true,
                is_master_admin: false,
            },
        );
    }
    api_keys.insert(
        "blocked-key",
        ApiKeyIdentity {
            project_id: Some("proj-blocked".to_string()),
            key_id: None,
            key_name: "Blocked".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "cutoff-key",
        ApiKeyIdentity {
            project_id: Some("proj-cutoff".to_string()),
            key_id: None,
            key_name: "Cutoff".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );

    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "hooks.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let broadcaster = Arc::new(
        McpEventBroadcaster::new()
            .with_dns_resolver(dns)
            .with_limits(BroadcasterLimits {
                max_subscribers_per_project: 1,
                max_total_subscribers: 2,
                max_sse_queue_per_subscriber: 10,
                max_webhooks_per_project: 2,
            }),
    );

    let base = McpState::new(cfg, WritePolicy::default());
    let state = Arc::new(
        McpState::with_components(
            Arc::clone(&base.catalog),
            Arc::clone(&base.oauth),
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_event_broadcaster(Arc::clone(&broadcaster))
        .with_project_event_guard(Arc::new(ScriptedProjectGuard {
            blocked_project: Some("proj-blocked".to_string()),
            plan_cutoff_project: Some("proj-cutoff".to_string()),
        }))
        .with_sse_heartbeat_interval(Duration::from_millis(40)),
    );
    let app = build_router(Arc::clone(&state));

    // 1. Blocked project -> 403 project_blocked; Plan cutoff -> 402 payment_required; No RBAC -> 403 forbidden.
    let blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header("x-api-key", "blocked-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    let blocked_json: Value =
        serde_json::from_slice(&blocked.into_body().collect().await?.to_bytes())?;
    assert_eq!(blocked_json["error"], "project_blocked");

    let cutoff = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header("x-api-key", "cutoff-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(cutoff.status(), StatusCode::PAYMENT_REQUIRED);
    let cutoff_json: Value =
        serde_json::from_slice(&cutoff.into_body().collect().await?.to_bytes())?;
    assert_eq!(cutoff_json["error"], "payment_required");

    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header("x-api-key", "no-perm-a")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    for key in ["labelled-a", "owned-a", "partly-blocked-a"] {
        for (method, path, body, message) in [
            (
                Method::GET,
                "/mcp/events",
                "",
                "This API key does not have permission to read MCP events in this project.",
            ),
            (
                Method::POST,
                "/mcp/webhooks",
                r#"{"url":"https://hooks.example.com/a"}"#,
                "This API key does not have permission to manage MCP event webhooks in this project.",
            ),
        ] {
            let refused = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("x-api-key", key)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))?,
                )
                .await?;
            assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{key} {path}");
            let refused: Value =
                serde_json::from_slice(&refused.into_body().collect().await?.to_bytes())?;
            assert_eq!(refused["error_description"], message, "{key} {path}");
        }
    }

    // 2. Cross-tenant projectId query or body is rejected with 403 forbidden.
    let xtenant_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events?projectId=proj-other")
                .header("x-api-key", "owner-a")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(xtenant_get.status(), StatusCode::FORBIDDEN);

    let xtenant_post = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header("x-api-key", "owner-a")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"projectId":"proj-other","url":"https://hooks.example.com/a"}"#,
                ))?,
        )
        .await?;
    assert_eq!(xtenant_post.status(), StatusCode::FORBIDDEN);

    // 3. Invalid filter query -> 400 invalid_filter.
    let bad_filter = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events?types=bogus.event")
                .header("x-api-key", "owner-a")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_filter.status(), StatusCode::BAD_REQUEST);

    // 4. Per-project SSE cap (1): second concurrent stream gets 429 project_limit_reached;
    //    dropping first stream immediately frees the slot!
    let stream1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events?types=fix.regressed&serviceId=svc-checkout")
                .header("x-api-key", "owner-a")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(stream1.status(), StatusCode::OK);
    assert_eq!(broadcaster.active_subscriber_count(Some("proj-a")), 1);

    let capped = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header("x-api-key", "owner-a")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(capped.status(), StatusCode::TOO_MANY_REQUESTS);
    let capped_json: Value =
        serde_json::from_slice(&capped.into_body().collect().await?.to_bytes())?;
    assert_eq!(capped_json["error"], "project_limit_reached");

    // Read initial frame, then heartbeat, then filtered live push!
    let mut body1 = stream1.into_body();
    let f1 = body1
        .frame()
        .await
        .ok_or("missing connected frame")??
        .into_data()
        .map_err(|_| "expected data")?;
    assert!(String::from_utf8(f1.to_vec())?.contains(": connected"));

    // Non-matching event (wrong type) is skipped; matching event is delivered.
    broadcaster
        .publish(make_event(
            "skip-ev",
            "proj-a",
            McpClosedLoopEventType::FixVerified,
        ))
        .await;
    broadcaster
        .publish(make_event(
            "want-ev",
            "proj-a",
            McpClosedLoopEventType::FixRegressed,
        ))
        .await;

    let mut saw_heartbeat = false;
    let mut saw_want = false;
    for _ in 0..6 {
        let frame = tokio::time::timeout(Duration::from_secs(1), body1.frame())
            .await?
            .ok_or("stream closed")??
            .into_data()
            .map_err(|_| "expected data")?;
        let text = String::from_utf8(frame.to_vec())?;
        assert!(!text.contains("skip-ev"));
        if text.contains(": heartbeat ") {
            saw_heartbeat = true;
        }
        if text.contains("id: want-ev\n") {
            saw_want = true;
        }
        if saw_heartbeat && saw_want {
            break;
        }
    }
    assert!(
        saw_want,
        "filtered matching event must arrive on SSE stream"
    );
    assert!(saw_heartbeat, "heartbeat comment must arrive on SSE stream");

    drop(body1);
    assert_eq!(
        broadcaster.active_subscriber_count(Some("proj-a")),
        0,
        "dropping SSE response must immediately release subscriber slot"
    );

    // 5. Per-project webhook cap (2): third registration fails with 400.
    for idx in 1..=2 {
        let ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/mcp/webhooks")
                    .header("x-api-key", "owner-a")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"url":"https://hooks.example.com/{idx}"}}"#
                    )))?,
            )
            .await?;
        assert_eq!(ok.status(), StatusCode::CREATED);
        assert_eq!(
            ok.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }
    let over_cap = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header("x-api-key", "owner-a")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://hooks.example.com/3"}"#))?,
        )
        .await?;
    assert_eq!(over_cap.status(), StatusCode::BAD_REQUEST);

    Ok(())
}

/// What an event says may be in any language, right after a word that starts a token too.
#[test]
fn text_in_any_language_is_kept_by_the_redaction() {
    for text in [
        "oumcp_€€€€€€€€€€€€",
        "oumcp_aé bcdefghijklmnopqrstuvwxyz",
        "oumcp_привет, это не токен",
        "Служба недоступна: sk-привет, AKIAпривет, ghp_привет, eyJпривет",
    ] {
        assert_eq!(scrub_secrets_from_text(text), text);
    }
    assert!(
        !scrub_secrets_from_text("токен oumcp_at_abcdefghijklmnopqrstuvwxyz, проверьте")
            .contains("abcdefghijklmnop")
    );
}

#[tokio::test]
async fn sse_and_webhook_deliveries_redact_truncated_pem_private_keys() -> TestResult {
    let received_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let receiver_app = Router::new()
        .route(
            "/webhook",
            post(
                |State(bodies): State<Arc<Mutex<Vec<String>>>>, body: String| async move {
                    bodies.lock().push(body);
                    StatusCode::OK
                },
            ),
        )
        .with_state(Arc::clone(&received_bodies));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, receiver_app).await;
    });

    let dynamic_dns = Arc::new(DynamicDns::new(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));
    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("receiver.test".to_string())],
        ..SsrfPolicy::default()
    };

    let broadcaster = Arc::new(
        McpEventBroadcaster::new()
            .with_dns_resolver(dynamic_dns)
            .with_ssrf_policy(loopback_policy)
            .with_retry_delays(vec![Duration::from_millis(5)])
            .with_dashboard_client_url("https://dashboard.oneuptime.test"),
    );

    let project_id = format!("proj-pem-{}", Uuid::new_v4());
    broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: format!("http://receiver.test:{port}/webhook"),
            secret: Some("pem-webhook-signing-secret-0123456789".to_string()),
            event_types: Some(vec![McpClosedLoopEventType::FixRegressed]),
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await?;

    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "secret-key");
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "owner-pem",
        ApiKeyIdentity {
            project_id: Some(project_id.clone()),
            key_id: None,
            key_name: "Owner PEM".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    let base = McpState::new(cfg, WritePolicy::default());
    let state = Arc::new(
        McpState::with_components(
            Arc::clone(&base.catalog),
            Arc::clone(&base.oauth),
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_event_broadcaster(Arc::clone(&broadcaster))
        .with_sse_heartbeat_interval(Duration::from_secs(30)),
    );
    let app = build_router(state);

    let stream = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events?types=fix.regressed")
                .header("x-api-key", "owner-pem")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(stream.status(), StatusCode::OK);
    let mut body = stream.into_body();
    let _connected = body
        .frame()
        .await
        .ok_or("missing connected frame")??
        .into_data()
        .map_err(|_| "expected connected data frame")?;

    let mut ev = make_event(
        "ev-trunc-pem",
        &project_id,
        McpClosedLoopEventType::FixRegressed,
    );
    ev.summary = "Load failure:\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAtruncRsaKeyMaterial999\nMIIEpAIBAAKCAQEAtruncRsaSecondLine888".to_string();
    ev.details.insert(
        "opensshError".to_string(),
        json!("bad key: -----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUtruncSsh777\n\nFollow-up note preserved"),
    );
    ev.details.insert(
        "ecError".to_string(),
        json!("-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIPtruncEcKeyMaterial666..."),
    );

    let delivery = broadcaster.publish(ev).await;
    assert_eq!(delivery.local_subscribers_notified, 1);
    assert_eq!(delivery.webhooks_delivered, 1);

    let sse_frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
        .await?
        .ok_or("missing sse event frame")??
        .into_data()
        .map_err(|_| "expected sse data frame")?;
    let sse_text = String::from_utf8(sse_frame.to_vec())?;

    let calls = received_bodies.lock().clone();
    assert_eq!(calls.len(), 1);
    let webhook_body = &calls[0];

    for (channel, payload) in [
        ("SSE", sse_text.as_str()),
        ("webhook", webhook_body.as_str()),
    ] {
        for leaked in [
            "truncRsaKeyMaterial999",
            "truncRsaSecondLine888",
            "truncSsh777",
            "truncEcKeyMaterial666",
            "BEGIN RSA PRIVATE KEY",
            "BEGIN OPENSSH PRIVATE KEY",
            "BEGIN EC PRIVATE KEY",
        ] {
            assert!(
                !payload.contains(leaked),
                "{channel} payload leaked truncated PEM fragment '{leaked}': {payload}"
            );
        }
        assert!(
            payload.contains(MCP_EVENT_REDACTED_PLACEHOLDER),
            "{channel} payload missing redaction placeholder: {payload}"
        );
        assert!(
            payload.contains("Follow-up note preserved"),
            "{channel} payload over-redacted non-PEM text after blank line: {payload}"
        );
    }

    drop(body);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn valkey_concurrent_webhook_mutations_preserve_updates_enforce_cap_and_refuse_corrupt_json(
) -> TestResult {
    let valkey = ou_testkit::or_skip!(connect_valkey().await);
    let project_id = format!("mcp-race-{}", Uuid::new_v4().simple());
    let cache_key = webhook_store_cache_key(&project_id);
    let lock_key = format!("{AGENT_WEBHOOK_STORE_NAMESPACE}-lock-{project_id}");

    let dns: Arc<dyn WebhookDnsResolver> = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "hooks.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let limits = BroadcasterLimits {
        max_subscribers_per_project: 25,
        max_total_subscribers: 100,
        max_sse_queue_per_subscriber: 10,
        max_webhooks_per_project: 8,
    };

    // Simulate two separate App replicas sharing one Valkey backend.
    let cache_trait: Arc<dyn CacheBackend> = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let atomic_trait: Arc<dyn AtomicCacheBackend> =
        Arc::clone(&valkey) as Arc<dyn AtomicCacheBackend>;
    let replica_a = Arc::new(
        McpEventBroadcaster::new()
            .with_dns_resolver(Arc::clone(&dns))
            .with_limits(limits)
            .with_webhook_store(Arc::new(CacheAgentEventWebhookStore::with_cache(
                Arc::clone(&cache_trait),
                Some(Arc::clone(&atomic_trait)),
            ))),
    );
    let replica_b = Arc::new(
        McpEventBroadcaster::new()
            .with_dns_resolver(Arc::clone(&dns))
            .with_limits(limits)
            .with_webhook_store(Arc::new(CacheAgentEventWebhookStore::with_cache(
                Arc::clone(&cache_trait),
                None, // exercises automatic Valkey downcast distributed lock too
            ))),
    );

    // 1. 12 concurrent registrations across both replicas with cap 8: strictly 8 succeed, 0 lost.
    let mut handles = Vec::new();
    for idx in 0..12usize {
        let b = if idx % 2 == 0 {
            Arc::clone(&replica_a)
        } else {
            Arc::clone(&replica_b)
        };
        let pid = project_id.clone();
        handles.push(tokio::spawn(async move {
            b.register_webhook_subscription(RegisterWebhookRequest {
                project_id: pid,
                url: format!("https://hooks.example.com/hook-{idx}"),
                secret: None,
                event_types: None,
                service_ids: None,
                code_repository_ids: None,
                enabled: Some(true),
            })
            .await
        }));
    }

    let mut created_ids = Vec::new();
    let mut cap_errors = 0usize;
    for handle in handles {
        match handle.await? {
            Ok(sub) => created_ids.push(sub.id),
            Err(WebhookRegistrationError::BadData(msg))
                if msg.contains("Maximum agent event webhook subscriptions (8)") =>
            {
                cap_errors += 1;
            }
            Err(other) => return Err(format!("unexpected registration error: {other}").into()),
        }
    }
    assert_eq!(
        created_ids.len(),
        8,
        "expected exactly 8 successes under cap 8"
    );
    assert_eq!(cap_errors, 4, "expected exactly 4 cap refusals");
    let listed = replica_a.list_webhook_subscriptions(&project_id).await?;
    assert_eq!(
        listed.len(),
        8,
        "0 lost updates across concurrent Valkey writes"
    );

    // 2. Concurrent deletes (4) + registrations (2) across both replicas -> exact final count 6.
    let mut mixed_handles = Vec::new();
    for id in created_ids.into_iter().take(4) {
        let b = Arc::clone(&replica_a);
        let pid = project_id.clone();
        mixed_handles.push(tokio::spawn(async move {
            let deleted = b.delete_webhook_subscription(&pid, &id).await?;
            Ok::<bool, String>(deleted)
        }));
    }
    for idx in 100..102usize {
        let b = Arc::clone(&replica_b);
        let pid = project_id.clone();
        mixed_handles.push(tokio::spawn(async move {
            b.register_webhook_subscription(RegisterWebhookRequest {
                project_id: pid,
                url: format!("https://hooks.example.com/new-{idx}"),
                secret: None,
                event_types: None,
                service_ids: None,
                code_repository_ids: None,
                enabled: Some(true),
            })
            .await
            .map(|_| true)
            .map_err(|e| e.to_string())
        }));
    }
    for handle in mixed_handles {
        assert!(handle.await??);
    }
    let after_mixed = replica_b.list_webhook_subscriptions(&project_id).await?;
    assert_eq!(after_mixed.len(), 6);

    // 3. Corrupt JSON in Valkey must return Err on list & register and NEVER silently wipe the key.
    valkey
        .set(
            &cache_key,
            "{corrupt-not-json".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let list_err = replica_a
        .list_webhook_subscriptions(&project_id)
        .await
        .err()
        .ok_or("expected corrupt JSON to fail list")?;
    assert!(
        list_err.contains("Corrupt webhook subscriptions"),
        "{list_err}"
    );

    let reg_err = replica_a
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: "https://hooks.example.com/after-corrupt".to_string(),
            secret: None,
            event_types: None,
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await
        .err()
        .ok_or("expected corrupt JSON to fail registration instead of wiping")?;
    assert!(
        matches!(reg_err, WebhookRegistrationError::Store(ref msg) if msg.contains("Corrupt webhook subscriptions")),
        "unexpected error: {reg_err:?}"
    );
    let raw_after = valkey.get(&cache_key).await?;
    assert_eq!(
        raw_after.as_deref(),
        Some("{corrupt-not-json"),
        "corrupt cache entry must not be silently overwritten"
    );

    // Cleanup our Valkey keys cleanly.
    let _ = valkey.delete(&cache_key).await;
    let _ = valkey.delete(&lock_key).await;
    Ok(())
}

#[tokio::test]
async fn slow_webhook_does_not_head_of_line_block_fast_sibling_webhook() -> TestResult {
    let fast_arrival_ms = Arc::new(Mutex::new(None::<u128>));
    let started = Arc::new(Mutex::new(Instant::now()));

    let fast_arrival_clone = Arc::clone(&fast_arrival_ms);
    let started_clone = Arc::clone(&started);
    let router = Router::new()
        .route(
            "/slow",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(1_500)).await;
                StatusCode::OK
            }),
        )
        .route(
            "/fast",
            post(move || {
                let arrival = Arc::clone(&fast_arrival_clone);
                let start = Arc::clone(&started_clone);
                async move {
                    let elapsed = start.lock().elapsed().as_millis();
                    *arrival.lock() = Some(elapsed);
                    StatusCode::OK
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let port = addr.port();
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("receiver.test".to_string())],
        ..SsrfPolicy::default()
    };
    let dns = Arc::new(DynamicDns::new(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));
    let broadcaster = McpEventBroadcaster::new()
        .with_dns_resolver(dns)
        .with_ssrf_policy(ssrf);

    let project_id = format!("proj-concurrent-{}", Uuid::new_v4().simple());
    // Register slow endpoint FIRST so serial delivery would force /fast to wait >= 1,500ms.
    broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: format!("http://receiver.test:{port}/slow"),
            secret: None,
            event_types: Some(vec![McpClosedLoopEventType::FixVerified]),
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await?;
    broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: project_id.clone(),
            url: format!("http://receiver.test:{port}/fast"),
            secret: None,
            event_types: Some(vec![McpClosedLoopEventType::FixVerified]),
            service_ids: None,
            code_repository_ids: None,
            enabled: Some(true),
        })
        .await?;

    *started.lock() = Instant::now();
    let res = broadcaster
        .publish(make_event(
            "ev-parallel-1",
            &project_id,
            McpClosedLoopEventType::FixVerified,
        ))
        .await;
    assert_eq!(res.webhooks_dispatched, 2);
    assert_eq!(res.webhooks_delivered, 2);

    let fast_ms = fast_arrival_ms
        .lock()
        .ok_or("fast webhook was not called")?;
    assert!(
        fast_ms < 800,
        "fast sibling webhook was head-of-line blocked by slow webhook (arrived after {fast_ms}ms)"
    );

    server.abort();
    Ok(())
}

#[derive(Debug)]
struct AlwaysFailingWebhookStore;

#[async_trait]
impl AgentEventWebhookStore for AlwaysFailingWebhookStore {
    async fn list_by_project(
        &self,
        _project_id: &str,
    ) -> Result<Vec<AgentEventWebhookSubscription>, String> {
        Err("simulated webhook store outage".to_string())
    }
    async fn save_for_project(
        &self,
        _project_id: &str,
        _subscriptions: &[AgentEventWebhookSubscription],
    ) -> Result<(), String> {
        Err("simulated webhook store outage".to_string())
    }
    async fn claim_delivery_dedupe_key(
        &self,
        _dedupe_key: &str,
        _ttl: Duration,
    ) -> Result<bool, String> {
        Ok(true)
    }
}

#[tokio::test]
async fn mcp_events_and_webhooks_routes_cover_auth_limits_and_store_errors() -> TestResult {
    let oauth_cfg = McpOAuthConfig::new(
        "https",
        "oneuptime.example",
        "test-signing-key-32-bytes-ok!!",
    );
    let oauth_store = Arc::new(InMemoryMcpOAuthStore::new());
    let now = Utc::now();

    let tok_empty = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
    let tok_blocked = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
    let tok_no_perm = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
    let uid_empty = Uuid::new_v4().to_string();
    let uid_blocked = Uuid::new_v4().to_string();
    let uid_no_perm = Uuid::new_v4().to_string();
    let proj_blocked = Uuid::new_v4().to_string();
    let proj_ok = Uuid::new_v4().to_string();

    for (label, user_id, token_raw, project_id, scopes) in [
        (
            "tok-empty-proj",
            uid_empty.as_str(),
            tok_empty.as_str(),
            "",
            vec![McpOAuthScope::Read, McpOAuthScope::Write],
        ),
        (
            "tok-blocked-proj",
            uid_blocked.as_str(),
            tok_blocked.as_str(),
            proj_blocked.as_str(),
            vec![McpOAuthScope::Read, McpOAuthScope::Write],
        ),
        (
            "tok-no-perm",
            uid_no_perm.as_str(),
            tok_no_perm.as_str(),
            proj_ok.as_str(),
            vec![McpOAuthScope::Read, McpOAuthScope::Write],
        ),
    ] {
        let grant_id = Uuid::new_v4().to_string();
        let grant = OAuthGrantRecord {
            grant_id: grant_id.clone(),
            client_id: "client-1".to_string(),
            client_name: "Client 1".to_string(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            scopes,
            resource: oauth_cfg.resource(),
            revoked: false,
            sso: None,
        };
        let code_hash = McpOAuthSecret::hash(&format!("code-{label}"));
        let code_tok = StoredOAuthToken {
            token_type: McpOAuthTokenType::AuthorizationCode,
            grant_id: grant_id.clone(),
            redirect_uri: None,
            code_challenge: None,
            expires_at: now + chrono::Duration::minutes(5),
            consumed_at: None,
            revoked: false,
        };
        oauth_store
            .create_grant_with_code(&grant, &code_hash, &code_tok, now)
            .await?;
        let access_hash = McpOAuthSecret::hash(token_raw);
        let refresh_hash = McpOAuthSecret::hash(&format!("ref-{label}"));
        oauth_store
            .issue_token_pair(
                &grant_id,
                None,
                &access_hash,
                now + chrono::Duration::hours(1),
                &refresh_hash,
                now + chrono::Duration::days(1),
                now,
            )
            .await?;
    }

    let live_access = Arc::new(InMemoryLiveAccessChecker::new());
    live_access.upsert(
        "",
        LiveUserAccess {
            user_id: uid_empty,
            user_email: "a@example.com".to_string(),
            user_name: "A".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );
    live_access.upsert(
        &proj_blocked,
        LiveUserAccess {
            user_id: uid_blocked,
            user_email: "b@example.com".to_string(),
            user_name: "B".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );
    live_access.upsert(
        &proj_ok,
        LiveUserAccess {
            user_id: uid_no_perm,
            user_email: "c@example.com".to_string(),
            user_name: "C".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: Vec::new(),
        },
    );

    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "no-project-key",
        ApiKeyIdentity {
            project_id: None,
            key_id: None,
            key_name: "NoProj".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    api_keys.insert(
        "valid-ok-key",
        ApiKeyIdentity {
            project_id: Some(proj_ok.clone()),
            key_id: None,
            key_name: "ValidOk".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );

    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "hooks.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let broadcaster = Arc::new(
        McpEventBroadcaster::new()
            .with_webhook_store(Arc::new(AlwaysFailingWebhookStore))
            .with_dns_resolver(dns)
            .with_limits(BroadcasterLimits {
                max_subscribers_per_project: 5,
                max_total_subscribers: 0,
                max_sse_queue_per_subscriber: 4,
                max_webhooks_per_project: 5,
            }),
    );

    let oauth_server = Arc::new(McpOAuthServer::with_store(
        oauth_cfg,
        Arc::new(CimdResolver::new()),
        live_access,
        Arc::new(McpRateLimiter::new(Arc::new(
            ou_cache::LocalCacheBackend::new(1024),
        ))),
        oauth_store,
    ));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth_server,
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_event_broadcaster(broadcaster)
        .with_project_event_guard(Arc::new(ScriptedProjectGuard {
            blocked_project: Some(proj_blocked),
            plan_cutoff_project: None,
        })),
    );
    let app = build_router(state);

    // OAuth empty project -> 401
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header(header::AUTHORIZATION, format!("Bearer {tok_empty}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // OAuth blocked project -> 403 project_blocked
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header(header::AUTHORIZATION, format!("Bearer {tok_blocked}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // OAuth missing permissions on read & write -> 403
    for (method, path, body) in [
        (Method::GET, "/mcp/events", ""),
        (
            Method::POST,
            "/mcp/webhooks",
            r#"{"url":"https://hooks.example.com/a"}"#,
        ),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {tok_no_perm}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    // Invalid API key & API key with empty projectId -> 401
    for key in ["unknown-key", "no-project-key"] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/mcp/events")
                    .header("x-api-key", key)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }

    // SSE GlobalLimitReached -> 503
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/events")
                .header("x-api-key", "valid-ok-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Webhook create invalid JSON -> 400; Store error -> 500
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header("x-api-key", "valid-ok-key")
                .body(Body::from("{not-json"))?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header("x-api-key", "valid-ok-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://hooks.example.com/a"}"#))?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Webhook list Store error -> 500
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/mcp/webhooks")
                .header("x-api-key", "valid-ok-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Webhook delete empty id -> 400; Store error -> 500
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/mcp/webhooks/%20%20")
                .header("x-api-key", "valid-ok-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/mcp/webhooks/sub-123")
                .header("x-api-key", "valid-ok-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);

    Ok(())
}

/// Regression test for `#16413` (`R2-T5-14`): `POST /mcp/webhooks` enforces bounded body size
/// and gzip inflation limits (`OAUTH_REQUEST_BODY_LIMIT`, 64 KiB) via `read_bounded_body` +
/// `decode_bounded_body`, returning `413 Payload Too Large` on oversized plain or gzip payloads.
#[tokio::test]
async fn mcp_webhook_create_enforces_bounded_body_and_gzip_limits() -> TestResult {
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "wh-limit-key",
        ApiKeyIdentity {
            project_id: Some("proj-wh-limit".to_string()),
            key_id: None,
            key_name: "WH Limit Key".to_string(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    let dns = Arc::new(StaticWebhookDnsResolver::new().with_host(
        "hooks.example.com",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    ));
    let broadcaster = Arc::new(McpEventBroadcaster::new().with_dns_resolver(dns));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(Arc::new(
            ou_cache::LocalCacheBackend::new(1000),
        ))),
    ));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_event_broadcaster(broadcaster),
    );
    let app = build_router(state);

    // 1. Plain JSON body exceeding 64 KiB -> 413 Payload Too Large.
    let big_pad = "a".repeat(OAUTH_REQUEST_BODY_LIMIT.bytes + 1024);
    let oversized_plain = json!({
        "url": "https://hooks.example.com/cb",
        "extra": big_pad,
    })
    .to_string();
    let plain_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(HEADER_X_API_KEY, "wh-limit-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(oversized_plain.clone()))?,
        )
        .await?;
    assert_eq!(plain_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. Small compressed gzip bomb expanding past 64 KiB -> 413 Payload Too Large.
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(oversized_plain.as_bytes())?;
    let gz_bomb = enc.finish()?;
    assert!(
        gz_bomb.len() < 4096,
        "gzip bomb should be tiny on wire, got {} bytes",
        gz_bomb.len()
    );
    let bomb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(HEADER_X_API_KEY, "wh-limit-key")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(gz_bomb))?,
        )
        .await?;
    assert_eq!(bomb_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 3. Valid small gzipped webhook payload -> 201 Created.
    let mut small_enc = GzEncoder::new(Vec::new(), Compression::default());
    small_enc.write_all(br#"{"url":"https://hooks.example.com/ok"}"#)?;
    let gz_ok = small_enc.finish()?;
    let ok_resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp/webhooks")
                .header(HEADER_X_API_KEY, "wh-limit-key")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(gz_ok))?,
        )
        .await?;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    Ok(())
}

/// What looking an API key up answers.
type KeyLookup = Result<Option<ApiKeyIdentity>, ApiKeyVerificationError>;

/// An API key and its project, as a test changes them while a stream opened with the key is read.
#[derive(Debug)]
struct ScriptedKey {
    /// What looking the key up answers; while it is `None`, the look-up never ends.
    lookup: Mutex<Option<KeyLookup>>,
    is_project_blocked: Mutex<Result<bool, String>>,
}

#[async_trait]
impl ApiKeyVerifier for ScriptedKey {
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity> {
        self.verify_api_key_detailed(raw_key).await.ok().flatten()
    }

    async fn verify_api_key_detailed(&self, _raw_key: &str) -> KeyLookup {
        let lookup = self.lookup.lock().clone();
        match lookup {
            Some(found) => found,
            None => std::future::pending().await,
        }
    }
}

#[async_trait]
impl ProjectEventAccessGuard for ScriptedKey {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, String> {
        self.is_project_blocked.lock().clone()
    }

    async fn api_key_plan_cutoff_refusal(&self, _project_id: &str) -> Option<String> {
        None
    }
}

/// A server with the live events of one project, which an API key reads, and an MCP client that
/// a member signed in. A test changes what each may do while its stream is open.
struct LiveEvents {
    app: Router,
    broadcaster: Arc<McpEventBroadcaster>,
    project: String,
    key: Arc<ScriptedKey>,
    members: Arc<InMemoryLiveAccessChecker>,
    member: LiveUserAccess,
    connections: Arc<InMemoryMcpOAuthStore>,
    connection: OAuthGrantRecord,
    access_token: String,
}

/// A change of who may read the events.
type Change = fn(&LiveEvents);

impl LiveEvents {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let now = Utc::now();
        let project = Uuid::new_v4().to_string();
        let config = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
        let member = LiveUserAccess {
            user_id: Uuid::new_v4().to_string(),
            user_email: "ada@example.com".to_string(),
            user_name: "Ada".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: vec![UserPermission::allow("ProjectMember")],
        };
        let members = Arc::new(InMemoryLiveAccessChecker::new());
        members.upsert(&project, member.clone());
        let connection = OAuthGrantRecord {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "Client 1".to_string(),
            user_id: member.user_id.clone(),
            project_id: project.clone(),
            scopes: vec![McpOAuthScope::Read],
            resource: config.resource(),
            sso: None,
            revoked: false,
        };
        let code = StoredOAuthToken {
            token_type: McpOAuthTokenType::AuthorizationCode,
            grant_id: connection.grant_id.clone(),
            redirect_uri: None,
            code_challenge: None,
            expires_at: now + chrono::Duration::minutes(5),
            consumed_at: None,
            revoked: false,
        };
        let connections = Arc::new(InMemoryMcpOAuthStore::new());
        connections
            .create_grant_with_code(&connection, &McpOAuthSecret::hash("code"), &code, now)
            .await?;
        let access_token = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
        connections
            .issue_token_pair(
                &connection.grant_id,
                None,
                &McpOAuthSecret::hash(&access_token),
                now + chrono::Duration::hours(1),
                &McpOAuthSecret::hash("refresh"),
                now + chrono::Duration::days(1),
                now,
            )
            .await?;

        let oauth = McpOAuthServer::with_store(
            config,
            Arc::new(CimdResolver::new()),
            members.clone(),
            Arc::new(McpRateLimiter::new(Arc::new(
                ou_cache::LocalCacheBackend::new(1024),
            ))),
            connections.clone(),
        );
        let key = Arc::new(ScriptedKey {
            lookup: Mutex::new(None),
            is_project_blocked: Mutex::new(Ok(false)),
        });
        let broadcaster = Arc::new(McpEventBroadcaster::new());
        let state = McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            Arc::new(oauth),
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            key.clone(),
        )
        .with_event_broadcaster(broadcaster.clone())
        .with_project_event_guard(key.clone());
        let server = Self {
            app: build_router(Arc::new(state)),
            broadcaster,
            project,
            key,
            members,
            member,
            connections,
            connection,
            access_token,
        };
        server.let_key_read();
        Ok(server)
    }

    /// The key as it is at first: one that may read the project's events.
    fn let_key_read(&self) {
        self.find_key(&self.project, vec![UserPermission::allow("ProjectMember")]);
        *self.key.is_project_blocked.lock() = Ok(false);
    }

    fn find_key(&self, project_id: &str, permissions: Vec<UserPermission>) {
        *self.key.lookup.lock() = Some(Ok(Some(ApiKeyIdentity {
            project_id: Some(project_id.to_string()),
            key_id: None,
            key_name: "Reader".to_string(),
            permissions,
            can_write: false,
            is_master_admin: false,
        })));
    }

    /// The header that the key is sent in.
    fn with_key(&self) -> (&'static str, String) {
        (HEADER_X_API_KEY, "events-reader".to_string())
    }

    /// The header that the member's client sends.
    fn with_client(&self) -> (&'static str, String) {
        ("authorization", format!("Bearer {}", self.access_token))
    }

    async fn ask(
        &self,
        (header, credential): (&str, String),
    ) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
        let request = Request::builder()
            .uri("/mcp/events")
            .header(header, credential)
            .body(Body::empty())?;
        Ok(self.app.clone().oneshot(request).await?)
    }

    /// Opens a stream, on which an event is told.
    async fn open(
        &self,
        credential: (&str, String),
    ) -> Result<LiveStream, Box<dyn std::error::Error>> {
        let opened = self.ask(credential).await?;
        assert_eq!(opened.status(), StatusCode::OK);
        let mut stream = LiveStream {
            body: Some(opened.into_body()),
        };
        self.publish("ev-at-first").await;
        let told = stream.hear(1).await?;
        assert!(told.contains("ev-at-first"), "{told}");
        Ok(stream)
    }

    async fn publish(&self, event_id: &str) {
        let event = make_event(
            event_id,
            &self.project,
            McpClosedLoopEventType::FixRegressed,
        );
        self.broadcaster.publish(event).await;
    }

    /// Once its caller lost access, a stream tells nothing more from its next heartbeat on, also
    /// not what waited to be read: it ends, and frees its place.
    async fn assert_ends(&self, mut stream: LiveStream, why: &str) -> TestResult {
        self.publish("ev-afterwards").await;
        tokio::time::advance(Duration::from_secs(MCP_EVENTS_HEARTBEAT_SECS)).await;
        let told = stream.hear(120).await?;
        assert!(!told.contains("ev-afterwards"), "{why}: {told}");
        assert!(stream.body.is_none(), "{why}: {told}");
        let open = self
            .broadcaster
            .active_subscriber_count(Some(&self.project));
        assert_eq!(open, 0, "{why}");
        Ok(())
    }
}

/// A live events stream, as its caller reads it.
struct LiveStream {
    /// What is still to be read: `None` once the stream ended.
    body: Option<Body>,
}

impl LiveStream {
    /// What is told in the next `seconds`, or until the stream ends.
    async fn hear(&mut self, seconds: u64) -> Result<String, Box<dyn std::error::Error>> {
        let until = tokio::time::Instant::now() + Duration::from_secs(seconds);
        let mut told = String::new();
        while let Some(mut body) = self.body.take() {
            let next = tokio::time::timeout_at(until, body.frame()).await;
            if let Ok(None) = next {
                break;
            }
            self.body = Some(body);
            let Ok(Some(frame)) = next else {
                break;
            };
            let chunk = frame?.into_data().map_err(|_| "expected data")?;
            told.push_str(std::str::from_utf8(&chunk)?);
        }
        Ok(told)
    }
}

/// An API key that may not read the events any more hears of none on a stream that it opened
/// while it could.
#[tokio::test(start_paused = true)]
async fn a_live_events_stream_ends_once_its_key_may_not_read_the_events() -> TestResult {
    let ways: [(&str, Change); 4] = [
        ("the key lost its permissions", |server| {
            server.find_key(&server.project, Vec::new());
        }),
        ("the key was deleted", |server| {
            *server.key.lookup.lock() = Some(Ok(None));
        }),
        ("the key names another project", |server| {
            let another = Uuid::new_v4().to_string();
            server.find_key(&another, vec![UserPermission::allow("ProjectMember")]);
        }),
        ("the project was blocked", |server| {
            *server.key.is_project_blocked.lock() = Ok(true);
        }),
    ];
    for (why, change) in ways {
        let server = LiveEvents::new().await?;
        let stream = server.open(server.with_key()).await?;
        change(&server);
        server.assert_ends(stream, why).await?;
    }
    Ok(())
}

/// Nor does an MCP client whose member was removed from the project, or that was disconnected.
#[tokio::test(start_paused = true)]
async fn a_live_events_stream_ends_once_its_member_was_removed_or_its_client_disconnected(
) -> TestResult {
    let server = LiveEvents::new().await?;
    let stream = server.open(server.with_client()).await?;
    let removed = LiveUserAccess {
        is_project_member: false,
        permissions: Vec::new(),
        ..server.member.clone()
    };
    server.members.upsert(&server.project, removed);
    server
        .assert_ends(stream, "the member was removed from the project")
        .await?;

    let server = LiveEvents::new().await?;
    let stream = server.open(server.with_client()).await?;
    server
        .connections
        .revoke_grant_family(&server.connection.grant_id, Utc::now(), None)
        .await?;
    server
        .assert_ends(stream, "the client was disconnected")
        .await
}

/// A stream whose caller keeps access goes on, heartbeat after heartbeat.
#[tokio::test(start_paused = true)]
async fn a_live_events_stream_goes_on_while_its_caller_may_read_the_events() -> TestResult {
    let server = LiveEvents::new().await?;
    for credential in [server.with_key(), server.with_client()] {
        let mut stream = server.open(credential).await?;
        let told = stream.hear(20 * MCP_EVENTS_HEARTBEAT_SECS).await?;
        assert_eq!(told.matches(": heartbeat ").count(), 20, "{told}");
        server.publish("ev-later").await;
        let told = stream.hear(1).await?;
        assert!(told.contains("ev-later"), "{told}");
        assert!(stream.body.is_some(), "{told}");
    }
    Ok(())
}

/// While its caller's access cannot be checked a stream stays open and tells no event; what
/// happened meanwhile is told once the access was checked.
#[tokio::test(start_paused = true)]
async fn a_live_events_stream_waits_while_its_callers_access_cannot_be_checked() -> TestResult {
    let ways: [(&str, Change); 3] = [
        ("looking the key up fails", |server| {
            let away = ApiKeyVerificationError::Internal("the database is away".to_string());
            *server.key.lookup.lock() = Some(Err(away));
        }),
        ("looking the key up never ends", |server| {
            *server.key.lookup.lock() = None;
        }),
        ("the project cannot be read", |server| {
            *server.key.is_project_blocked.lock() = Err("the database is away".to_string());
        }),
    ];
    for (why, change) in ways {
        let server = LiveEvents::new().await?;
        let mut stream = server.open(server.with_key()).await?;
        change(&server);
        stream.hear(2 * MCP_EVENTS_HEARTBEAT_SECS).await?;
        server.publish("ev-meanwhile").await;
        let told = stream.hear(10 * MCP_EVENTS_HEARTBEAT_SECS).await?;
        assert!(!told.contains("ev-meanwhile"), "{why}: {told}");
        assert!(told.contains(": heartbeat "), "{why}: {told}");
        assert!(stream.body.is_some(), "{why}: {told}");

        server.let_key_read();
        let told = stream.hear(2 * MCP_EVENTS_HEARTBEAT_SECS).await?;
        assert!(told.contains("ev-meanwhile"), "{why}: {told}");
    }

    // Whoever asks anew is told that the project could not be read, not that it is blocked.
    let server = LiveEvents::new().await?;
    *server.key.is_project_blocked.lock() = Err("the database is away".to_string());
    let refused = server.ask(server.with_key()).await?;
    assert_eq!(refused.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let refused: Value = serde_json::from_slice(&refused.into_body().collect().await?.to_bytes())?;
    assert_eq!(refused["error"], "server_error");
    Ok(())
}
