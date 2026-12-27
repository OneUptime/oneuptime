//! How the Runner and AI agent ingress routes authenticate their callers,
//! against Node's `Runbook/Middleware/RunnerAuthorization.ts`,
//! `KubernetesAiAgentAuthorization.ts` and `ResourceAiAgentAuthorization.ts`.

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, RegisteredKubernetesAiAgent, RegisteredResourceAiAgent, RegisteredRunner,
    RunbookExecutionEngine, RunbookServerState, RunnerCapabilitySet, RunnerConnectionStatus,
    ServerSecurityConfig,
};
use ou_security::{InMemoryRateLimitStore, ManualClock, WrongComponentKeyLimit};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WRONG_AGENT_KEYS: &str = "This address has sent too many different wrong keys for this Runner, so its requests for this Runner are refused for now. Wait for the time in the Retry-After header, then send the key the Runner has in OneUptime.";
const K8S_INVALID: &str = "This Kubernetes AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";
const RESOURCE_INVALID: &str = "This resource AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";

struct Ingress {
    app: Router,
    state: Arc<RunbookServerState>,
    runner_id: Uuid,
    k8s_agent_id: Uuid,
    resource_agent_id: Uuid,
}

fn runner_with_key(id: Uuid, project_id: Uuid, key: &str) -> RegisteredRunner {
    RegisteredRunner {
        id,
        project_id: Some(project_id),
        key: key.to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet::default(),
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: None,
    }
}

impl Ingress {
    fn new() -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let state = Arc::new(RunbookServerState::with_security(
            Arc::new(engine),
            ServerSecurityConfig::default(),
        ));
        let project_id = Uuid::new_v4();
        let runner_id = Uuid::new_v4();
        state.upsert_runner(runner_with_key(runner_id, project_id, "runner-key"));
        let k8s_agent_id = Uuid::new_v4();
        state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
            id: k8s_agent_id,
            project_id,
            cluster_identifier: "eks-prod".to_string(),
            key: ou_runbook::sha256_hex("k8s-agent-key"),
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            version: None,
        });
        let resource_agent_id = Uuid::new_v4();
        state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
            id: resource_agent_id,
            project_id,
            resource_type: "Host".to_string(),
            resource_identifier: "web-01".to_string(),
            resource_name: "web-01".to_string(),
            key: ou_runbook::sha256_hex("resource-agent-key"),
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            version: None,
        });
        Self {
            app: build_router(Arc::clone(&state)),
            state,
            runner_id,
            k8s_agent_id,
            resource_agent_id,
        }
    }
}

async fn post(
    app: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    post_from(app, "203.0.113.50", uri, headers, body).await
}

/// [`post`], from the client at `address` (the address the one trusted proxy wrote).
async fn post_from(
    app: &Router,
    address: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-forwarded-for", address);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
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

fn refusal(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!(message))
}

#[tokio::test]
async fn a_runner_is_refused_with_400_and_what_was_wrong() -> TestResult {
    let ingress = Ingress::new();
    let app = &ingress.app;
    let runner = ingress.runner_id.to_string();
    let missing = refusal(StatusCode::BAD_REQUEST, "agentId or agentKey is missing");

    for body in [
        json!({}),
        json!({ "agentId": runner }),
        json!({ "agentId": runner, "agentKey": "" }),
        json!({ "agentKey": "runner-key" }),
    ] {
        let (status, _, answer) = post(app, "/runner-ingest/heartbeat", &[], body).await?;
        assert_eq!((status, answer["message"].clone()), missing);
    }
    // The body's id, when it names one, is the id: a number is no id, and
    // the header is not read in its place.
    let (status, _, answer) = post(
        app,
        "/runner-ingest/heartbeat",
        &[
            ("x-agent-id", runner.as_str()),
            ("x-agent-key", "runner-key"),
        ],
        json!({ "agentId": 42 }),
    )
    .await?;
    assert_eq!((status, answer["message"].clone()), missing);

    let (status, _, answer) = post(
        app,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": "runner-7", "agentKey": "runner-key" }),
    )
    .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        refusal(StatusCode::BAD_REQUEST, "agentId is not a valid identifier")
    );

    // The headers carry the pair as well as the body does.
    let (status, _, _) = post(
        app,
        "/runner-ingest/heartbeat",
        &[
            ("x-agent-id", runner.as_str()),
            ("x-agent-key", "runner-key"),
        ],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// Node's `WrongComponentKeyLimit` for a Runner's key: ten different wrong keys from one
/// address are answered as wrong keys, the eleventh is refused, and from then on every request
/// that address sends for that Runner is refused, its right key too, until the window ends.
#[tokio::test]
async fn the_eleventh_different_wrong_key_for_a_runner_is_refused_and_so_is_its_right_key(
) -> TestResult {
    let ingress = Ingress::new();
    let app = &ingress.app;
    let invalid = refusal(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey");
    let over = refusal(StatusCode::TOO_MANY_REQUESTS, WRONG_AGENT_KEYS);

    // An id no Runner has lets nothing in, and is never counted.
    let unknown = Uuid::new_v4().to_string();
    for n in 0..15 {
        let key = format!("guess-{n}");
        let (status, _, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": unknown, "agentKey": key }),
        )
        .await?;
        assert_eq!((status, answer["message"].clone()), invalid);
    }

    // Ten different wrong keys for a real Runner are answered as wrong keys...
    let runner = ingress.runner_id.to_string();
    for n in 0..10 {
        let key = format!("guess-{n}");
        let (status, _, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": runner, "agentKey": key }),
        )
        .await?;
        assert_eq!((status, answer["message"].clone()), invalid, "key {n}");
    }
    // ...and the eleventh is refused.
    let (status, headers, answer) = post(
        app,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner, "agentKey": "guess-10" }),
    )
    .await?;
    assert_eq!((status, answer["message"].clone()), over);
    assert!(headers.contains_key(header::RETRY_AFTER));
    // Refused before the key is looked at, the right one included, in any spelling of the id.
    for id in [runner.clone(), runner.to_uppercase()] {
        let (status, headers, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[("x-agent-id", id.as_str()), ("x-agent-key", "runner-key")],
            json!({}),
        )
        .await?;
        assert_eq!((status, answer["message"].clone()), over);
        assert!(headers.contains_key(header::RETRY_AFTER));
    }
    // Another address is not: the Runner itself goes on.
    let (status, _, _) = post_from(
        app,
        "198.51.100.20",
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner, "agentKey": "runner-key" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// A Runner that still polls with the key it had before a reset sends that one key however
/// often it calls: it is answered as a wrong key every time, and let in the moment it has the
/// right one, never locked out of it.
#[tokio::test]
async fn a_runner_that_kept_its_old_key_is_let_in_the_moment_it_has_the_right_one() -> TestResult {
    let ingress = Ingress::new();
    let app = &ingress.app;
    let runner = ingress.runner_id.to_string();
    for _ in 0..30 {
        let (status, _, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": runner, "agentKey": "the-key-before-the-reset" }),
        )
        .await?;
        assert_eq!(
            (status, answer["message"].clone()),
            refusal(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey")
        );
    }
    let (status, _, _) = post(
        app,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner, "agentKey": "runner-key" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// A key this repository ships is public. A row written before such keys were refused may still
/// hold one: it lets nobody in.
#[tokio::test]
async fn a_key_the_repository_ships_proves_nobody_a_runner() -> TestResult {
    let ingress = Ingress::new();
    for shipped in ["secret", "please-change-this-to-random-value"] {
        let runner = Uuid::new_v4();
        let row = runner_with_key(runner, Uuid::new_v4(), shipped);
        ingress.state.upsert_runner(row);
        let sent = json!({ "agentId": runner.to_string(), "agentKey": shipped });
        let (status, _, answer) = post(&ingress.app, "/runner-ingest/heartbeat", &[], sent).await?;
        assert_eq!(
            (status, answer["message"].clone()),
            refusal(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey"),
            "{shipped}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_ai_agent_is_refused_with_401_and_never_locked_out() -> TestResult {
    let ingress = Ingress::new();
    let app = &ingress.app;
    let required = refusal(
        StatusCode::UNAUTHORIZED,
        "agentId and agentKey are required.",
    );

    for (prefix, id, key, invalid) in [
        (
            "/kubernetes-ai-agent-ingest",
            ingress.k8s_agent_id,
            "k8s-agent-key",
            K8S_INVALID,
        ),
        (
            "/resource-ai-agent-ingest",
            ingress.resource_agent_id,
            "resource-agent-key",
            RESOURCE_INVALID,
        ),
    ] {
        let uri = format!("{prefix}/heartbeat");
        let id = id.to_string();
        for body in [
            json!({}),
            json!({ "agentId": id }),
            json!({ "agentId": id, "agentKey": "" }),
        ] {
            let (status, _, answer) = post(app, &uri, &[], body).await?;
            assert_eq!((status, answer["message"].clone()), required, "{uri}");
        }
        // A bad id, an unknown id and a wrong key are one answer, however
        // often: the agent registers again on it.
        for body in [
            json!({ "agentId": "agent-7", "agentKey": key }),
            json!({ "agentId": Uuid::new_v4().to_string(), "agentKey": key }),
            json!({ "agentId": id, "agentKey": "guess-1" }),
            json!({ "agentId": id, "agentKey": "guess-2" }),
            json!({ "agentId": id, "agentKey": "guess-3" }),
            json!({ "agentId": id, "agentKey": "guess-4" }),
            // The key's stored hash is no key.
            json!({ "agentId": id, "agentKey": ou_runbook::sha256_hex(key) }),
        ] {
            let (status, _, answer) = post(app, &uri, &[], body).await?;
            assert_eq!(
                (status, answer["message"].clone()),
                refusal(StatusCode::UNAUTHORIZED, invalid),
                "{uri}"
            );
        }
        let (status, _, _) = post(
            app,
            &uri,
            &[("x-agent-id", id.as_str()), ("x-agent-key", key)],
            json!({}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    Ok(())
}

/// A refusal lasts until the end of the quarter of an hour the wrong keys were counted in;
/// then the address is let in again with the right key.
#[tokio::test]
async fn a_refusal_ends_with_its_window() -> TestResult {
    let ingress = Ingress::new();
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    ingress
        .state
        .set_wrong_component_keys(Arc::new(WrongComponentKeyLimit::new(
            Arc::new(InMemoryRateLimitStore::with_clock(clock.clone())),
            "test-signing-key",
        )));
    let app = &ingress.app;
    let runner = ingress.runner_id.to_string();
    for n in 0..11 {
        let key = format!("guess-{n}");
        post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": runner, "agentKey": key }),
        )
        .await?;
    }
    let right = json!({ "agentId": runner, "agentKey": "runner-key" });
    let (status, headers, _) = post(app, "/runner-ingest/heartbeat", &[], right.clone()).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = headers
        .get(header::RETRY_AFTER)
        .ok_or("no Retry-After")?
        .to_str()?
        .parse()?;
    assert!((1..=15 * 60).contains(&retry_after));

    clock.advance_ms(retry_after * 1000);
    let (status, _, _) = post(app, "/runner-ingest/heartbeat", &[], right).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}
