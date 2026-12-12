//! The Runner ingress (`/runner-ingest/*`) against Node's
//! `packages/App/FeatureSet/Runbook/API/RunnerIngress.ts`.

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, InMemoryRunbookQueue, RegisteredRunner, RunbookExecutionEngine,
    RunbookServerState, RunnerCapabilitySet, RunnerConnectionStatus,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Ingress {
    app: Router,
    state: Arc<RunbookServerState>,
    engine: Arc<RunbookExecutionEngine>,
    #[allow(dead_code)]
    queue: Arc<InMemoryRunbookQueue>,
    project_id: Uuid,
}

impl Ingress {
    fn new() -> Self {
        let (engine, queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let state = Arc::new(RunbookServerState::new(engine.clone()));
        Self {
            app: build_router(state.clone()),
            state,
            engine,
            queue,
            project_id: Uuid::new_v4(),
        }
    }

    /// A Runner of this project (or a global one), with `capabilities`.
    fn runner(&self, key: &str, is_global: bool, capabilities: RunnerCapabilitySet) -> Uuid {
        let id = Uuid::new_v4();
        self.state.upsert_runner(RegisteredRunner {
            id,
            project_id: if is_global {
                None
            } else {
                Some(self.project_id)
            },
            key: key.to_string(),
            is_global_runner: is_global,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities,
            version: None,
            host_info: json!({}),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
            diagnostic_log_lines: Vec::new(),
        });
        id
    }

    async fn post(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }
}

fn caps(runbooks: bool, code_fixes: bool, ai_commands: bool) -> RunnerCapabilitySet {
    RunnerCapabilitySet {
        can_run_runbooks: runbooks,
        can_run_code_fix_tasks: code_fixes,
        can_run_ai_commands: ai_commands,
    }
}

#[tokio::test]
async fn a_heartbeat_records_the_version_the_runner_sends_as_agent_version() -> TestResult {
    let ingress = Ingress::new();
    let id = ingress.runner("rk", false, caps(true, false, false));
    let auth = |extra: Value| -> Value {
        let mut body = json!({ "agentId": id.to_string(), "agentKey": "rk" });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    };

    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "agentVersion": "18.8.0", "hostInfo": { "hostname": "runner-1" } })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner = ingress.state.get_runner(id).ok_or("runner gone")?;
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));
    assert_eq!(runner.host_info, json!({ "hostname": "runner-1" }));
    assert_eq!(runner.connection_status, RunnerConnectionStatus::Connected);
    assert!(runner.last_alive.is_some());
    assert_eq!(
        ingress.engine.get_runner_status(id),
        Some(RunnerConnectionStatus::Connected)
    );

    // `version` is not Node's field, an empty version is none, and host
    // information that is not an object is not kept: what was known stays.
    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "version": "1.0.0", "hostInfo": "runner-2" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = ingress
        .post(
            "/runner-ingest/heartbeat",
            auth(json!({ "agentVersion": "" })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let runner = ingress.state.get_runner(id).ok_or("runner gone")?;
    assert_eq!(runner.version.as_deref(), Some("18.8.0"));
    assert_eq!(runner.host_info, json!({ "hostname": "runner-1" }));
    Ok(())
}
