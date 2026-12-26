//! The operator routes of `/runbook/*` (start a run, complete or skip a step,
//! cancel a run, read or reset a webhook key) against Node's
//! `packages/App/FeatureSet/Runbook/API/Runbook.ts` and `RunbookWebhook.ts`.

use crate::run_audit_tests::audit_log_of;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InMemoryPgExecutor, PgService, PgServiceConfig, UserPermission, UserTenantAccessPermission,
};
use ou_runbook::{
    build_router, ExternalMcpServerConfig, InMemoryRunbookQueue, RegisteredRunner, Runbook,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookServerState, RunbookStep,
    RunbookStepExecutionStatus, RunbookStepType, RunnerCapabilitySet, RunnerConnectionStatus,
    RunnerJob, RunnerJobOrigin, RunnerJobStatus,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a route refuses with: its text under `error`, and under `message` beside it.
pub(crate) fn refusal(message: &str) -> Value {
    json!({ "error": message, "message": message })
}

fn step(id: &str, step_type: RunbookStepType) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: format!("step-{id}"),
        step_type: step_type.into(),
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
    state: Arc<RunbookServerState>,
    engine: Arc<RunbookExecutionEngine>,
    queue: Arc<InMemoryRunbookQueue>,
    project_id: Uuid,
    user_id: String,
}

impl Operator {
    fn new() -> Self {
        let (engine, queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let state = Arc::new(RunbookServerState::new(engine.clone()));
        let app = build_router(Arc::clone(&state));
        Self {
            app,
            state,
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

const EXECUTE: &str = "runbook:execute";

impl Operator {
    /// A run of a runbook of `steps`, started by this operator and taken as
    /// far as it goes on its own (to its first manual step).
    async fn started_run(
        &self,
        steps: Vec<RunbookStep>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let rb = runbook(self.project_id, steps);
        let rb_id = rb.id;
        self.engine.upsert_runbook(rb);
        let (status, body) = self
            .post(&format!("/runbook/run/{rb_id}"), Some(EXECUTE), json!({}))
            .await?;
        if status != StatusCode::OK {
            return Err(format!("run answered {status}: {body}").into());
        }
        let id = Uuid::parse_str(body["runbookExecutionId"].as_str().ok_or("no run id")?)?;
        self.engine.run_execution(id, Utc::now()).await?;
        Ok(id)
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
    let audit = audit_log_of(&operator.engine);

    // Without an x-permissions header the caller holds no permission: no run
    // starts, and nothing else moves (Node asks RunbookExecutePermission).
    let (status, _) = operator
        .post(&format!("/runbook/run/{rb_id}"), None, json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(operator.queue.snapshot().is_empty());
    assert!(audit.events().is_empty());

    let execution_id = Uuid::new_v4();
    for uri in [
        format!("/runbook/execution/{execution_id}/step/s1/complete"),
        format!("/runbook/execution/{execution_id}/step/s1/skip"),
        format!("/runbook/execution/{execution_id}/cancel"),
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ] {
        let (status, _) = operator.post(&uri, None, json!({})).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
    let stored = operator.engine.get_runbook(rb_id).ok_or("runbook gone")?;
    assert_eq!(stored.webhook_secret_key, None);
    Ok(())
}

const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";
const ADVANCE_REFUSED: &str =
    "You do not have permission to change runbook executions in this project.";
const WEBHOOK_URL_REFUSED: &str = "You do not have permission to see or reset this runbook's webhook URL. It starts runs of the runbook, so it is shown only to people who may edit the runbook and run it.";
const OTHER_PROJECT: &str = "You are not authorized to access this project's data.";

#[tokio::test]
async fn an_operator_is_refused_in_nodes_words() -> TestResult {
    let operator = Operator::new();
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let rb_id = rb.id;
    operator.engine.upsert_runbook(rb);
    let all = Some("runbook:execute,runbook:manage-webhook");

    // Who are you, before may you: 401, then a project, then the grant.
    let project = operator.project_id.to_string();
    let (status, body) = send(
        &operator.app,
        &format!("/runbook/run/{rb_id}"),
        &[("x-project-id", project.as_str())],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body["message"],
        "Authentication required. Please sign in to access this resource."
    );
    let (status, body) = send(
        &operator.app,
        &format!("/runbook/run/{rb_id}"),
        &[("x-user-id", operator.user_id.as_str())],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Project ID is required");

    // A grant the route does not take is refused with 422 and what it needs.
    let (status, body) = operator
        .post(
            &format!("/runbook/run/{rb_id}"),
            Some("runbook:manage-webhook"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body["message"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!(RUN_REFUSED))
    );
    let execution_id = Uuid::new_v4();
    for uri in [
        format!("/runbook/execution/{execution_id}/step/s1/complete"),
        format!("/runbook/execution/{execution_id}/step/s1/skip"),
        format!("/runbook/execution/{execution_id}/cancel"),
    ] {
        let (status, body) = operator
            .post(&uri, Some("runbook:manage-webhook"), json!({}))
            .await?;
        assert_eq!(
            (status, body["message"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(ADVANCE_REFUSED)),
            "{uri}"
        );
    }

    // Another project's runbook and run: 422, as Node's
    // assertResourceBelongsToProject answers.
    let foreign = runbook(Uuid::new_v4(), vec![step("s1", RunbookStepType::Manual)]);
    let foreign_id = foreign.id;
    operator.engine.upsert_runbook(foreign.clone());
    let (status, body) = operator
        .post(&format!("/runbook/run/{foreign_id}"), all, json!({}))
        .await?;
    assert_eq!(
        (status, body["message"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!(OTHER_PROJECT))
    );
    let foreign_run = operator
        .engine
        .start_execution(
            ou_runbook::StartRunbookRequest {
                runbook_id: foreign_id,
                project_id: foreign.project_id,
                trigger_type: ou_runbook::RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            chrono::Utc::now(),
        )
        .await?;
    for uri in [
        format!("/runbook/execution/{}/cancel", foreign_run.id),
        format!("/runbook/execution/{}/step/s1/complete", foreign_run.id),
    ] {
        let (status, body) = operator.post(&uri, all, json!({})).await?;
        assert_eq!(
            (status, body["message"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(OTHER_PROJECT)),
            "{uri}"
        );
    }

    // The webhook key routes say nothing of runbooks the caller cannot
    // reach: a bad id, a missing runbook and another project's are one 404,
    // and only then is the grant asked.
    for id in [
        "not-a-uuid".to_string(),
        Uuid::new_v4().to_string(),
        foreign_id.to_string(),
    ] {
        for uri in [
            format!("/runbook/webhook-secret/{id}"),
            format!("/runbook/webhook-secret/{id}/reset"),
        ] {
            let (status, body) = operator.post(&uri, Some("none"), json!({})).await?;
            assert_eq!(
                (status, body["message"].clone()),
                (StatusCode::NOT_FOUND, json!("Runbook not found.")),
                "{uri}"
            );
        }
    }
    for uri in [
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ] {
        let (status, body) = operator
            .post(&uri, Some("runbook:execute"), json!({}))
            .await?;
        assert_eq!(
            (status, body["message"].clone()),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(WEBHOOK_URL_REFUSED)),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_webhook_key_routes_answer_as_node_does() -> TestResult {
    let operator = Operator::new();
    let manage = Some("runbook:manage-webhook");

    // A webhook that is on always has a URL to show: the key is made on the
    // first read, and the next read shows the same one.
    let on = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let on_id = on.id;
    operator.engine.upsert_runbook(on);
    let (status, first) = operator
        .post(
            &format!("/runbook/webhook-secret/{on_id}"),
            manage,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let key = first["secretKey"].as_str().ok_or("no key")?.to_string();
    assert!(ou_runbook::is_webhook_secret_key_shape(&key), "{key}");
    assert_eq!(first, json!({ "secretKey": key, "isWebhookEnabled": true }));
    let stored = operator.engine.get_runbook(on_id).ok_or("gone")?;
    assert_eq!(stored.webhook_secret_key.as_deref(), Some(key.as_str()));
    let (_, again) = operator
        .post(
            &format!("/runbook/webhook-secret/{on_id}"),
            manage,
            json!({}),
        )
        .await?;
    assert_eq!(again["secretKey"], json!(key));

    // A webhook that is off shows no key, makes none, and never shows one
    // the server could not have made.
    let mut off = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    off.is_webhook_enabled = false;
    off.webhook_secret_key = Some("not-a-key".to_string());
    let off_id = off.id;
    operator.engine.upsert_runbook(off);
    let (status, body) = operator
        .post(
            &format!("/runbook/webhook-secret/{off_id}"),
            manage,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "secretKey": null, "isWebhookEnabled": false })
    );
    let stored = operator.engine.get_runbook(off_id).ok_or("gone")?;
    assert_eq!(stored.webhook_secret_key.as_deref(), Some("not-a-key"));

    // A reset answers the new key alone, and the old one stops working.
    let (status, reset) = operator
        .post(
            &format!("/runbook/webhook-secret/{on_id}/reset"),
            manage,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let fresh = reset["secretKey"].as_str().ok_or("no key")?.to_string();
    assert_ne!(fresh, key);
    assert_eq!(reset, json!({ "secretKey": fresh }));
    let stored = operator.engine.get_runbook(on_id).ok_or("gone")?;
    assert_eq!(stored.webhook_secret_key.as_deref(), Some(fresh.as_str()));
    Ok(())
}

#[tokio::test]
async fn cancelling_a_run_answers_the_status_it_is_left_in() -> TestResult {
    let operator = Operator::new();
    let mut on_runner = step("bash", RunbookStepType::Bash);
    on_runner.runner_id = Some(Uuid::new_v4());
    let run = operator
        .started_run(vec![step("look", RunbookStepType::Manual), on_runner])
        .await?;
    let cancel = format!("/runbook/execution/{run}/cancel");

    let (status, body) = operator.post(&cancel, Some(EXECUTE), json!({})).await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "status": "Cancelled" }))
    );
    let cancelled = operator.engine.get_execution(run).ok_or("run gone")?;
    assert_eq!(cancelled.status, RunbookExecutionStatus::Cancelled);

    // A run that already ended is left as it is, and says so.
    let (status, body) = operator.post(&cancel, Some(EXECUTE), json!({})).await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "status": "Cancelled" }))
    );
    let finished = operator
        .started_run(vec![step("js", RunbookStepType::HttpRequest)])
        .await?;
    let ended = operator.engine.get_execution(finished).ok_or("run gone")?;
    assert!(ended.status.is_terminal());
    let (status, body) = operator
        .post(
            &format!("/runbook/execution/{finished}/cancel"),
            Some(EXECUTE),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "status": ended.status }))
    );
    assert_eq!(
        operator
            .engine
            .get_execution(finished)
            .map(|e| (e.status, e.version)),
        Some((ended.status, ended.version))
    );

    let (status, body) = operator
        .post(
            &format!("/runbook/execution/{}/cancel", Uuid::new_v4()),
            Some(EXECUTE),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::NOT_FOUND,
            refusal("OneUptime could not find this runbook run. It may have been deleted.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_step_is_completed_or_skipped_as_node_does() -> TestResult {
    let operator = Operator::new();
    let run = operator
        .started_run(vec![
            step("check", RunbookStepType::Manual),
            step("approve", RunbookStepType::Manual),
        ])
        .await?;
    let action =
        |step_id: &str, action: &str| format!("/runbook/execution/{run}/step/{step_id}/{action}");
    let ok = (StatusCode::OK, json!({ "status": "ok" }));

    // Complete reads `notes`; no version is asked of the client.
    let (status, body) = operator
        .post(
            &action("check", "complete"),
            Some(EXECUTE),
            json!({ "notes": "dashboards are green", "note": "not read", "version": 999 }),
        )
        .await?;
    assert_eq!((status, body), ok);
    let resumed = operator.engine.get_execution(run).ok_or("run gone")?;
    // Handed back to the queue, as a run waiting to be picked up.
    assert_eq!(resumed.status, RunbookExecutionStatus::Scheduled);
    assert_eq!(
        resumed.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    assert_eq!(
        resumed.step_executions[0].note.as_deref(),
        Some("dashboards are green")
    );

    // Skip reads `reason`.
    operator.engine.run_execution(run, Utc::now()).await?;
    let (status, body) = operator
        .post(
            &action("approve", "skip"),
            Some(EXECUTE),
            json!({ "reason": "not needed tonight", "notes": "not read" }),
        )
        .await?;
    assert_eq!((status, body), ok);
    let skipped = operator.engine.get_execution(run).ok_or("run gone")?;
    assert_eq!(
        skipped.step_executions[1].status,
        RunbookStepExecutionStatus::Skipped
    );
    assert_eq!(
        skipped.step_executions[1].note.as_deref(),
        Some("not needed tonight")
    );

    // Somebody else was faster, the run is not there yet, or it is over: the reason names the
    // step by its title.
    let run_ahead = operator
        .started_run(vec![
            step("first", RunbookStepType::Manual),
            step("second", RunbookStepType::Manual),
        ])
        .await?;
    let act = |step_id: &str, action: &str| {
        let uri = format!("/runbook/execution/{run_ahead}/step/{step_id}/{action}");
        let operator = &operator;
        async move { operator.post(&uri, Some(EXECUTE), json!({})).await }
    };
    let ahead = "Step \"step-second\" has not been reached yet. Only the step the execution is waiting on can be completed. This execution is waiting on \"step-first\".";
    let gate = "Step \"step-second\" is a manual step, so it can only be completed or skipped once the execution reaches it. This execution is waiting on \"step-first\".";
    let late = "Step \"step-first\" is already Completed.";
    assert_eq!(
        act("second", "complete").await?,
        (StatusCode::BAD_REQUEST, refusal(ahead))
    );
    assert_eq!(
        act("second", "skip").await?,
        (StatusCode::BAD_REQUEST, refusal(gate))
    );
    assert_eq!(act("first", "complete").await?, ok);
    for action in ["complete", "skip"] {
        assert_eq!(
            act("first", action).await?,
            (StatusCode::BAD_REQUEST, refusal(late))
        );
    }
    operator.engine.run_execution(run_ahead, Utc::now()).await?;
    assert_eq!(act("second", "skip").await?, ok);
    operator.engine.run_execution(run_ahead, Utc::now()).await?;
    let over = "Cannot update step on a Completed execution";
    assert_eq!(
        act("second", "complete").await?,
        (StatusCode::BAD_REQUEST, refusal(over))
    );

    // Only text is a note, and no body at all is no note.
    let quiet = operator
        .started_run(vec![
            step("a", RunbookStepType::Manual),
            step("b", RunbookStepType::Manual),
        ])
        .await?;
    let (status, body) = operator
        .post(
            &format!("/runbook/execution/{quiet}/step/a/complete"),
            Some(EXECUTE),
            json!({ "notes": 42 }),
        )
        .await?;
    assert_eq!((status, body), ok);
    operator.engine.run_execution(quiet, Utc::now()).await?;
    let project = operator.project_id.to_string();
    let response = operator
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/runbook/execution/{quiet}/step/b/skip"))
                .header("x-user-id", operator.user_id.as_str())
                .header("x-project-id", project.as_str())
                .header("x-permissions", EXECUTE)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let notes = operator
        .engine
        .get_execution(quiet)
        .ok_or("run gone")?
        .step_executions
        .iter()
        .map(|s| s.note.clone())
        .collect::<Vec<_>>();
    assert_eq!(notes, vec![None, None]);

    // A step or a run that is not there.
    for uri in [
        action("nope", "complete"),
        format!("/runbook/execution/{}/step/check/skip", Uuid::new_v4()),
    ] {
        let (status, body) = operator.post(&uri, Some(EXECUTE), json!({})).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::NOT_FOUND,
                refusal("Step or execution not found")
            ),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_run_is_started_or_refused_in_nodes_words() -> TestResult {
    let operator = Operator::new();
    let refused = |status: StatusCode, message: &str| (status, refusal(message));

    let (status, body) = operator
        .post(
            &format!("/runbook/run/{}", Uuid::new_v4()),
            Some(EXECUTE),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, body),
        refused(StatusCode::NOT_FOUND, "Runbook not found")
    );

    let mut disabled = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    disabled.is_enabled = false;
    let empty = runbook(operator.project_id, Vec::new());
    for (rb, message) in [
        (disabled, "Runbook is disabled"),
        (empty, "Runbook has no steps to run"),
    ] {
        let rb_id = rb.id;
        operator.engine.upsert_runbook(rb);
        let (status, body) = operator
            .post(&format!("/runbook/run/{rb_id}"), Some(EXECUTE), json!({}))
            .await?;
        assert_eq!((status, body), refused(StatusCode::BAD_REQUEST, message));
    }

    // Started: the run and its status, linked to the records it names.
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let rb_id = rb.id;
    operator.engine.upsert_runbook(rb);
    let (alert, maintenance) = (Uuid::new_v4(), Uuid::new_v4());
    operator
        .engine
        .register_linked_record(alert, operator.project_id);
    operator
        .engine
        .register_linked_record(maintenance, operator.project_id);
    let (status, body) = operator
        .post(
            &format!("/runbook/run/{rb_id}"),
            Some(EXECUTE),
            json!({
                "alertId": alert.to_string(),
                "scheduledMaintenanceId": maintenance.to_string(),
                "inputs": { "host": "web-01" },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let fields = body.as_object().ok_or("no object")?;
    assert_eq!(fields.len(), 2, "{body}");
    let run = Uuid::parse_str(body["runbookExecutionId"].as_str().ok_or("no run id")?)?;
    let execution = operator.engine.get_execution(run).ok_or("run not stored")?;
    assert_eq!(body["status"], json!(execution.status));
    assert_eq!(
        (execution.alert_id, execution.scheduled_maintenance_id),
        (Some(alert), Some(maintenance))
    );

    // No body is no inputs; a body that is not JSON is refused.
    let project = operator.project_id.to_string();
    for (raw, expected) in [
        (Vec::new(), StatusCode::OK),
        (b"{not json".to_vec(), StatusCode::BAD_REQUEST),
        (vec![b' '; 70 * 1024], StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let response = operator
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/runbook/run/{rb_id}"))
                    .header("x-user-id", operator.user_id.as_str())
                    .header("x-project-id", project.as_str())
                    .header("x-permissions", EXECUTE)
                    .body(Body::from(raw))?,
            )
            .await?;
        assert_eq!(response.status(), expected);
    }
    let answer = operator
        .post("/runbook/run/not-a-runbook", Some(EXECUTE), json!({}))
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::BAD_REQUEST,
            no_id("runbookId", "\"not-a-runbook\"")
        )
    );
    Ok(())
}

/// What is said of `given`, which stands where the ID `name` belongs.
fn no_id(name: &str, given: &str) -> Value {
    refusal(&format!(
        "Invalid ID for \"{name}\" in the query: {given}. An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\"."
    ))
}

/// A run about an incident, an alert or a maintenance event starts with the one it names, or not
/// at all.
#[tokio::test]
async fn a_run_does_not_start_when_the_record_it_names_is_not_its_projects() -> TestResult {
    let operator = Operator::new();
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let uri = format!("/runbook/run/{}", rb.id);
    operator.engine.upsert_runbook(rb);
    let another_projects = Uuid::new_v4();
    operator
        .engine
        .register_linked_record(another_projects, Uuid::new_v4());
    for (field, kind) in [
        ("incidentId", "Incident"),
        ("alertId", "Alert"),
        ("scheduledMaintenanceId", "Scheduled Maintenance"),
    ] {
        let not_ours = refusal(&format!("{kind} does not belong to this project"));
        for (sent, expected) in [
            (json!("nope"), no_id(field, "\"nope\"")),
            // The number of an incident is not its ID.
            (json!(42), no_id(field, "the value 42")),
            (json!(another_projects), not_ours.clone()),
            (json!(Uuid::new_v4()), not_ours),
        ] {
            let answer = operator
                .post(&uri, Some(EXECUTE), json!({ field: sent }))
                .await?;
            assert_eq!(
                answer,
                (StatusCode::BAD_REQUEST, expected),
                "{field}: {sent}"
            );
        }
    }
    assert!(operator.queue.snapshot().is_empty());

    // A field that is empty names nothing.
    let names_none = json!({ "incidentId": "", "alertId": null });
    let (status, _) = operator.post(&uri, Some(EXECUTE), names_none).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// Clients read why a request was refused under `error`, on these routes as on all others.
#[tokio::test]
async fn every_runbook_route_says_under_error_why_it_refused() -> TestResult {
    let operator = Operator::new();
    let run = Uuid::new_v4();
    for (uri, status, why) in [
        (
            format!("/runbook/run/{run}"),
            StatusCode::NOT_FOUND,
            "Runbook not found",
        ),
        (
            format!("/runbook/execution/{run}/step/s1/complete"),
            StatusCode::NOT_FOUND,
            "Step or execution not found",
        ),
        (
            format!("/runbook/execution/{run}/step/s1/skip"),
            StatusCode::NOT_FOUND,
            "Step or execution not found",
        ),
        (
            format!("/runbook/execution/{run}/cancel"),
            StatusCode::NOT_FOUND,
            "OneUptime could not find this runbook run. It may have been deleted.",
        ),
        (
            format!("/runbook/webhook/{run}/no-key"),
            StatusCode::NOT_FOUND,
            "No runbook webhook answers at this URL. Copy the URL again from the runbook's Triggers page: it changes when someone resets it.",
        ),
        (
            format!("/runbook/webhook-secret/{run}"),
            StatusCode::NOT_FOUND,
            "Runbook not found.",
        ),
        (
            format!("/runbook/webhook-secret/{run}/reset"),
            StatusCode::NOT_FOUND,
            "Runbook not found.",
        ),
    ] {
        let answer = operator.post(&uri, Some(EXECUTE), json!({})).await?;
        assert_eq!(answer, (status, refusal(why)), "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn a_step_action_or_a_cancel_needs_a_signed_in_caller_and_a_run_id() -> TestResult {
    let operator = Operator::new();
    let project = operator.project_id.to_string();
    let run = Uuid::new_v4();
    for uri in [
        format!("/runbook/execution/{run}/step/s1/complete"),
        format!("/runbook/execution/{run}/cancel"),
    ] {
        let (status, body) = send(
            &operator.app,
            &uri,
            &[
                ("x-project-id", project.as_str()),
                ("x-permissions", EXECUTE),
            ],
            json!({}),
        )
        .await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::UNAUTHORIZED,
                refusal("Authentication required. Please sign in to access this resource.")
            ),
            "{uri}"
        );
    }
    for uri in [
        "/runbook/execution/run-7/step/s1/skip",
        "/runbook/execution/run-7/cancel",
    ] {
        let answer = operator.post(uri, Some(EXECUTE), json!({})).await?;
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, no_id("executionId", "\"run-7\"")),
            "{uri}"
        );
    }

    // Inputs the runbook may not take are refused in their own words.
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let rb_id = rb.id;
    operator.engine.upsert_runbook(rb);
    let (status, body) = operator
        .post(
            &format!("/runbook/run/{rb_id}"),
            Some(EXECUTE),
            json!({ "inputs": { "host": "web\u{0}01" } }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            refusal("A value in the request body contains a NUL character, which a step cannot receive, so the runbook was not started.")
        )
    );
    Ok(())
}

/// A call to an External MCP Server, as OneUptime AI sends it through a Runner.
fn mcp_proxy_call(project_id: Uuid, runner_id: Uuid, server_id: Option<Uuid>) -> RunnerJob {
    RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "mcp-proxy-listtools-1".to_string(),
        step_type: RunbookStepType::McpProxy,
        status: RunnerJobStatus::Pending,
        script: String::new(),
        payload: match server_id {
            Some(id) => json!({ "serverId": id.to_string() }),
            None => json!({}),
        },
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    }
}

/// A Runner proxying an External MCP Server call is handed the server's
/// endpoint and headers only for a server of the job's own project, and
/// told to hide every header value it was handed.
#[tokio::test]
async fn an_mcp_proxy_call_is_handed_its_own_projects_server_only() -> TestResult {
    let operator = Operator::new();
    let state = Arc::new(RunbookServerState::new(operator.engine.clone()));
    let app = build_router(state.clone());
    let runner_id = Uuid::new_v4();
    state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(operator.project_id),
        key: "rk".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet::default(),
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: None,
        diagnostic_log_lines: Vec::new(),
    });
    let server = |project_id: Uuid| ExternalMcpServerConfig {
        id: Uuid::new_v4(),
        project_id,
        endpoint: "https://mcp.internal/sse".to_string(),
        transport: "sse".to_string(),
        headers: HashMap::from([
            ("Authorization".to_string(), "Bearer t-1".to_string()),
            ("X-Unset".to_string(), String::new()),
        ]),
        oauth: None,
        secret_values: vec!["t-1".to_string()],
        is_enabled: true,
    };
    let own = server(operator.project_id);
    let foreign = server(Uuid::new_v4());
    let (own_id, foreign_id) = (own.id, foreign.id);
    state.upsert_external_mcp_server(own);
    state.upsert_external_mcp_server(foreign);

    for (server_id, handed) in [
        (Some(own_id), true),
        (Some(foreign_id), false),
        (Some(Uuid::new_v4()), false),
        (None, false),
    ] {
        let call = mcp_proxy_call(operator.project_id, runner_id, server_id);
        operator.engine.upsert_job(call, None);
        let (status, body) = send(
            &app,
            "/runner-ingest/claim-next-job",
            &[],
            json!({ "agentId": runner_id.to_string(), "agentKey": "rk", "features": ["mcp-proxy"] }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let job = &body["job"];
        if handed {
            assert_eq!(job["stepType"], "McpProxy", "{server_id:?}");
            // Node's credential: the headers to sign in with, never the server's address.
            assert_eq!(
                job["credential"],
                json!({
                    "credentialType": "McpProxyHeaders",
                    "headers": { "Authorization": "Bearer t-1" },
                })
            );
            assert_eq!(job["secretValues"], json!(["t-1"]));
        } else {
            // Another project's server, an unknown one, or none: the job is failed, never
            // handed to the Runner (`prepareMcpProxyClaim`).
            assert_eq!(job, &Value::Null, "{server_id:?}");
        }
    }
    Ok(())
}

/// Regression test for CRITICAL #2: when `state.auth_resolver` is configured,
/// forged `x-user-id`, `x-project-id`, and `x-permissions` headers MUST be
/// ignored and never bypass authentication or RBAC.
#[tokio::test]
async fn auth_resolver_rejects_forged_operator_headers() -> TestResult {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let project_id = Uuid::new_v4();
    let project_id_str = project_id.to_string();
    let rb = runbook(project_id, vec![step("manual", RunbookStepType::Manual)]);
    let rb_id = rb.id;
    engine.upsert_runbook(rb);

    let resolver = Arc::new(InMemoryAuthResolver::new("runbook-test-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id_str.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let viewer_key = Uuid::new_v4();
    resolver.add_project_api_key(
        viewer_key,
        project_id_str.clone(),
        Uuid::new_v4().to_string(),
        "viewer-key",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ReadRunbook")],
        },
        false,
    );
    let admin_key = Uuid::new_v4();
    resolver.add_project_api_key(
        admin_key,
        project_id_str.clone(),
        Uuid::new_v4().to_string(),
        "admin-key",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("RunbookAdmin")],
        },
        false,
    );

    let state = Arc::new(
        RunbookServerState::new(engine)
            .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>),
    );
    let app = build_router(state);

    let forged_user = Uuid::new_v4().to_string();
    let forged_headers = [
        ("x-user-id", forged_user.as_str()),
        ("x-project-id", project_id_str.as_str()),
        ("x-permissions", "runbook:execute,runbook:manage-webhook"),
    ];

    // 1. Unauthenticated caller forging x-user-id/x-project-id/x-permissions -> 401 Unauthorized.
    for uri in [
        format!("/runbook/run/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ] {
        let (status, _) = send(&app, &uri, &forged_headers, json!({})).await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "forged headers must be rejected on {uri}"
        );
    }

    // 2. Authenticated viewer forging x-permissions cannot escalate to execute/manage-webhook.
    let viewer_key_str = viewer_key.to_string();
    let viewer_forged_headers = [
        ("apikey", viewer_key_str.as_str()),
        ("x-user-id", forged_user.as_str()),
        ("x-project-id", project_id_str.as_str()),
        ("x-permissions", "runbook:execute,runbook:manage-webhook"),
    ];
    let (status, _) = send(
        &app,
        &format!("/runbook/run/{rb_id}"),
        &viewer_forged_headers,
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(
        &app,
        &format!("/runbook/webhook-secret/{rb_id}"),
        &viewer_forged_headers,
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Legitimate RunbookAdmin API key still succeeds.
    let admin_key_str = admin_key.to_string();
    let (status, _) = send(
        &app,
        &format!("/runbook/run/{rb_id}"),
        &[
            ("apikey", admin_key_str.as_str()),
            ("projectid", project_id_str.as_str()),
        ],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn operator_routes_refuse_while_runbooks_product_is_switched_off_while_runner_ingest_stays_open(
) -> TestResult {
    let operator = Operator::new();
    let rb = runbook(
        operator.project_id,
        vec![step("s1", RunbookStepType::Manual)],
    );
    let rb_id = rb.id;
    operator.engine.upsert_runbook(rb);
    let run_id = operator
        .started_run(vec![step("s1", RunbookStepType::Manual)])
        .await?;

    let runner_id = Uuid::new_v4();
    let runner_key = "runner-secret-key-for-product-switch-test";
    operator.state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(operator.project_id),
        key: runner_key.to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet::default(),
        version: Some("18.8.0".to_string()),
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        diagnostic_log_lines: Vec::new(),
    });

    // Switch ProductKey::Runbooks OFF (only monitors & incidents enabled).
    let svc = Arc::new(PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    ));
    let products_off = ServerProducts::new(Arc::clone(&svc), "monitors,incidents", false);
    operator.state.set_server_products(products_off);
    assert!(operator.state.has_server_products());

    let operator_routes = [
        format!("/runbook/run/{rb_id}"),
        format!("/runbook/execution/{run_id}/step/s1/complete"),
        format!("/runbook/execution/{run_id}/step/s1/skip"),
        format!("/runbook/execution/{run_id}/cancel"),
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ];
    for uri in &operator_routes {
        let (status, body) = operator
            .post(
                uri,
                Some("runbook:execute,runbook:manage-webhook"),
                json!({}),
            )
            .await?;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "operator route {uri} must return 403 while Runbooks is off, got {body}"
        );
        let err_text = body["error"].as_str().unwrap_or_default();
        assert!(
            err_text.to_ascii_lowercase().contains("runbooks"),
            "product-off refusal on {uri} should mention Runbooks, got {body}"
        );
    }

    // Runner ingest routes remain unaffected while ProductKey::Runbooks is off.
    let (hb_status, hb_body) = send(
        &operator.app,
        "/runner-ingest/heartbeat",
        &[],
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": runner_key,
            "agentVersion": "18.8.0",
        }),
    )
    .await?;
    assert_eq!(
        hb_status,
        StatusCode::OK,
        "runner ingest heartbeat must stay open while ProductKey::Runbooks is off, got {hb_body}"
    );

    // Switching ProductKey::Runbooks back ON restores operator routes.
    let products_on = ServerProducts::new(svc, "monitors,runbooks", false);
    operator.state.set_server_products(products_on);
    let (status, _) = operator
        .post(
            &format!("/runbook/webhook-secret/{rb_id}"),
            Some("runbook:execute,runbook:manage-webhook"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);

    Ok(())
}
