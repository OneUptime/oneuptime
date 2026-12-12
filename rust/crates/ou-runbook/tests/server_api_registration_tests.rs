//! The registration routes an in-cluster Runner and the AI agents call with
//! the project's telemetry ingestion key, against Node's
//! `RunnerIngress.registerKubernetesAgentRunner`,
//! `KubernetesAiAgentIngress` and `ResourceAiAgentIngress` behind
//! `Common/Server/Middleware/TelemetryIngest.ts`.

use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, RunbookExecutionEngine, RunbookServerState, RunnerCapabilitySet,
    RunnerConnectionStatus,
};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const MISSING_KEY: &str = "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.";
const INVALID_KEY: &str = "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.";
const KEY: &str = "ingest-key-1";

struct Registrar {
    app: Router,
    state: Arc<RunbookServerState>,
}

impl Registrar {
    fn new() -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let state = Arc::new(RunbookServerState::new(Arc::new(engine)));
        let project_id = Uuid::new_v4();
        state.add_telemetry_ingest_key(KEY, project_id);
        Self {
            app: build_router(state.clone()),
            state,
        }
    }

    async fn post(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
        body: Value,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error>> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = self
            .app
            .clone()
            .oneshot(builder.body(Body::from(serde_json::to_vec(&body)?))?)
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, headers, value))
    }
}

/// Each registration route with a body it accepts, one cluster or resource
/// per call so that no call is refused for an earlier one still online.
fn registrations(n: usize) -> [(&'static str, Value); 3] {
    [
        (
            "/runner-ingest/register-kubernetes-agent",
            json!({ "clusterName": format!("runner-cluster-{n}") }),
        ),
        (
            "/kubernetes-ai-agent-ingest/register",
            json!({ "clusterName": format!("agent-cluster-{n}") }),
        ),
        (
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": "Host", "resourceIdentifier": format!("web-{n}") }),
        ),
    ]
}

#[tokio::test]
async fn a_registration_presents_the_ingestion_key_in_nodes_headers() -> TestResult {
    let registrar = Registrar::new();
    let mut n = 0;
    let mut next = || {
        n += 1;
        registrations(n)
    };

    // Not presented where Node reads it: in the body, under another header,
    // or empty.
    for (headers, body_key) in [
        (vec![], false),
        (vec![], true),
        (vec![("x-telemetry-ingest-key", KEY)], false),
        (vec![("x-oneuptime-token", "")], false),
    ] {
        for (uri, mut body) in next() {
            if body_key {
                if let Some(body) = body.as_object_mut() {
                    body.insert("telemetryIngestKey".to_string(), json!(KEY));
                }
            }
            let (status, _, answer) = registrar.post(uri, &headers, body).await?;
            assert_eq!(
                (status, answer),
                (StatusCode::UNAUTHORIZED, json!({ "message": MISSING_KEY })),
                "{uri} {headers:?}"
            );
        }
    }

    // The first header present is the key, right or wrong.
    for headers in [
        vec![("x-oneuptime-token", "not-a-key")],
        vec![
            ("x-oneuptime-token", "not-a-key"),
            ("x-oneuptime-ingestion-key", KEY),
        ],
        vec![
            ("x-oneuptime-service-token", "not-a-key"),
            ("x-oneuptime-ingestion-key", KEY),
        ],
    ] {
        for (uri, body) in next() {
            let (status, _, answer) = registrar.post(uri, &headers, body).await?;
            assert_eq!(
                (status, answer),
                (StatusCode::UNAUTHORIZED, json!({ "message": INVALID_KEY })),
                "{uri} {headers:?}"
            );
        }
    }

    for headers in [
        vec![("x-oneuptime-token", KEY)],
        vec![("x-oneuptime-service-token", KEY)],
        vec![("x-oneuptime-ingestion-key", KEY)],
        vec![
            ("x-oneuptime-token", ""),
            ("x-oneuptime-ingestion-key", KEY),
        ],
    ] {
        for (uri, body) in next() {
            let (status, _, _) = registrar.post(uri, &headers, body).await?;
            assert_eq!(status, StatusCode::OK, "{uri} {headers:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_in_cluster_runner_is_answered_its_identity_in_nodes_fields() -> TestResult {
    let registrar = Registrar::new();
    let key = [("x-oneuptime-ingestion-key", KEY)];
    let uri = "/runner-ingest/register-kubernetes-agent";
    let ai_commands_only = json!({
        "canRunRunbooks": false,
        "canRunCodeFixTasks": false,
        "canRunAiCommands": true,
    });

    let (status, _, first) = registrar
        .post(
            uri,
            &key,
            json!({ "clusterName": " eks-prod ", "agentVersion": "18.8.0" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner_id = Uuid::parse_str(first["runnerId"].as_str().ok_or("no runnerId")?)?;
    let runner_key = first["runnerKey"]
        .as_str()
        .ok_or("no runnerKey")?
        .to_string();
    // The port keeps no cluster rows: the cluster is known by its name.
    assert_eq!(first["clusterId"], "eks-prod");
    assert_eq!(first["isBoundToCluster"], true);
    assert_eq!(first["bindingState"], "first_bind");
    assert_eq!(first["capabilities"], ai_commands_only);
    assert!(first.get("agentId").is_none() && first.get("agentKey").is_none());

    // It gives OneUptime AI kubectl access to its cluster, and never runs
    // runbooks or code fixes.
    let runner = registrar.state.get_runner(runner_id).ok_or("not stored")?;
    assert_eq!(
        runner.capabilities,
        RunnerCapabilitySet {
            can_run_runbooks: false,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        }
    );
    assert!(runner.is_kubernetes_agent);
    assert_eq!(runner.cluster_identifier.as_deref(), Some("eks-prod"));
    assert_eq!(runner.key, runner_key);
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));

    // Re-keyed in place by a registration that presents its key.
    let (status, _, again) = registrar
        .post(
            uri,
            &key,
            json!({ "clusterName": "eks-prod", "previousRunnerKey": runner_key }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["runnerId"], json!(runner_id));
    assert_ne!(again["runnerKey"], json!(runner_key));
    assert_eq!(again["clusterId"], "eks-prod");
    assert_eq!(again["isBoundToCluster"], true);
    assert_eq!(again["bindingState"], "already_bound");
    assert_eq!(again["capabilities"], ai_commands_only);
    let runner = registrar.state.get_runner(runner_id).ok_or("not stored")?;
    assert_eq!(runner.key, again["runnerKey"].as_str().ok_or("no key")?);
    // A registration that names no release keeps the one known.
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));
    assert_eq!(runner.connection_status, RunnerConnectionStatus::Connected);

    // One that names a release records it.
    let (status, _, _) = registrar
        .post(
            uri,
            &key,
            json!({
                "clusterName": "eks-prod",
                "previousRunnerKey": again["runnerKey"],
                "agentVersion": "18.9.0",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner = registrar.state.get_runner(runner_id).ok_or("not stored")?;
    assert_eq!(runner.version.as_deref(), Some("18.9.0"));
    Ok(())
}
