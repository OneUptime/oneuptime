//! How the Runner and AI agent ingress routes authenticate their callers,
//! against Node's `Runbook/Middleware/RunnerAuthorization.ts`,
//! `KubernetesAiAgentAuthorization.ts` and `ResourceAiAgentAuthorization.ts`.

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use chrono::{TimeDelta, Utc};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, RegisteredKubernetesAiAgent, RegisteredResourceAiAgent, RegisteredRunner,
    RunbookExecutionEngine, RunbookServerState, RunnerCapabilitySet, RunnerConnectionStatus,
    ServerSecurityConfig, WrongComponentKeyLimit,
};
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
    runner_id: Uuid,
    k8s_agent_id: Uuid,
    resource_agent_id: Uuid,
}

impl Ingress {
    fn new() -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let state = Arc::new(RunbookServerState::with_security(
            Arc::new(engine),
            ServerSecurityConfig {
                wrong_key_max_attempts: 3,
                wrong_key_lockout_secs: 90,
                ..ServerSecurityConfig::default()
            },
        ));
        let project_id = Uuid::new_v4();
        let runner_id = Uuid::new_v4();
        state.upsert_runner(RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: "runner-key".to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet::default(),
            version: None,
            host_info: json!({}),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            diagnostic_log_lines: Vec::new(),
        });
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
            app: build_router(state),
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
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-forwarded-for", "203.0.113.50");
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

#[tokio::test]
async fn only_wrong_keys_for_a_runner_that_exists_lock_its_callers_out() -> TestResult {
    let ingress = Ingress::new();
    let app = &ingress.app;
    let invalid = refusal(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey");

    // An id no Runner has lets nothing in, and is never counted.
    let unknown = Uuid::new_v4().to_string();
    for _ in 0..5 {
        let (status, _, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": unknown, "agentKey": "guess" }),
        )
        .await?;
        assert_eq!((status, answer["message"].clone()), invalid);
    }

    // Wrong keys for a real Runner are, until its callers are refused.
    let runner = ingress.runner_id.to_string();
    for _ in 0..2 {
        let (status, _, answer) = post(
            app,
            "/runner-ingest/heartbeat",
            &[],
            json!({ "agentId": runner, "agentKey": "guess" }),
        )
        .await?;
        assert_eq!((status, answer["message"].clone()), invalid);
    }
    let (status, headers, answer) = post(
        app,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner, "agentKey": "guess-3" }),
    )
    .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        refusal(StatusCode::TOO_MANY_REQUESTS, WRONG_AGENT_KEYS)
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
    // Refused before the key is looked at, the right one included.
    let (status, headers, answer) = post(
        app,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner, "agentKey": "runner-key" }),
    )
    .await?;
    assert_eq!(
        (status, answer["message"].clone()),
        refusal(StatusCode::TOO_MANY_REQUESTS, WRONG_AGENT_KEYS)
    );
    assert!(headers.contains_key(header::RETRY_AFTER));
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

#[tokio::test]
async fn a_lockout_runs_out_and_the_count_starts_over() -> TestResult {
    let lockout = WrongComponentKeyLimit::default();
    let (bucket, t0) = ("runner:203.0.113.50:7", Utc::now());
    let at = |seconds: i64| t0 + TimeDelta::seconds(seconds);
    assert_eq!(lockout.record_failure(bucket, 2, 60, t0), None);
    assert_eq!(lockout.record_failure(bucket, 2, 60, at(1)), Some(60));
    assert_eq!(lockout.check_locked(bucket, at(31)), Some(30));
    // Run out: the caller is let in, and its wrong keys are counted afresh.
    assert_eq!(lockout.check_locked(bucket, at(62)), None);
    assert_eq!(lockout.record_failure(bucket, 2, 60, at(63)), None);
    assert_eq!(lockout.check_locked(bucket, at(63)), None);
    Ok(())
}
