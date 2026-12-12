//! The operator routes of `/runbook/*` (start a run, complete or skip a step,
//! cancel a run, read or reset a webhook key) against Node's
//! `packages/App/FeatureSet/Runbook/API/Runbook.ts` and `RunbookWebhook.ts`.

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, InMemoryRunbookQueue, Runbook, RunbookExecutionEngine, RunbookServerState,
    RunbookStep, RunbookStepType,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn step(id: &str, step_type: RunbookStepType) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: format!("step-{id}"),
        step_type,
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

fn runbook(project_id: Uuid, steps: Vec<RunbookStep>) -> Runbook {
    Runbook {
        id: Uuid::new_v4(),
        project_id,
        name: "Restart the API".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: None,
        steps,
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    }
}

struct Operator {
    app: Router,
    engine: Arc<RunbookExecutionEngine>,
    queue: Arc<InMemoryRunbookQueue>,
    project_id: Uuid,
    user_id: String,
}

impl Operator {
    fn new() -> Self {
        let (engine, queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let app = build_router(Arc::new(RunbookServerState::new(engine.clone())));
        Self {
            app,
            engine,
            queue,
            project_id: Uuid::new_v4(),
            user_id: Uuid::new_v4().to_string(),
        }
    }

    /// A caller of this project holding `permissions`, or no `x-permissions`
    /// header at all when `None`.
    async fn post(
        &self,
        uri: &str,
        permissions: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let project = self.project_id.to_string();
        let mut headers = vec![
            ("x-user-id", self.user_id.as_str()),
            ("x-project-id", project.as_str()),
        ];
        if let Some(permissions) = permissions {
            headers.push(("x-permissions", permissions));
        }
        send(&self.app, uri, &headers, body).await
    }
}

async fn send(
    app: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, value))
}

#[tokio::test]
async fn a_caller_whose_permissions_are_not_given_may_do_nothing() -> TestResult {
    let operator = Operator::new();
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let rb_id = rb.id;
    operator.engine.upsert_runbook(rb);

    // Without an x-permissions header the caller holds no permission: no run
    // starts, and nothing else moves (Node asks RunbookExecutePermission).
    let (status, _) = operator
        .post(&format!("/runbook/run/{rb_id}"), None, json!({}))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(operator.queue.snapshot().is_empty());
    assert!(operator.engine.audit_logs().is_empty());

    let execution_id = Uuid::new_v4();
    for uri in [
        format!("/runbook/execution/{execution_id}/step/s1/complete"),
        format!("/runbook/execution/{execution_id}/step/s1/skip"),
        format!("/runbook/execution/{execution_id}/cancel"),
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ] {
        let (status, _) = operator.post(&uri, None, json!({})).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    let stored = operator.engine.get_runbook(rb_id).ok_or("runbook gone")?;
    assert_eq!(stored.webhook_secret_key, None);
    Ok(())
}
