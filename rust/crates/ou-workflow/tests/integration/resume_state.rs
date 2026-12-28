//! What a run that waits goes on with, as the row of the run holds it: what Node's runner saved,
//! what this server saves, and what it saved before it wrote the same as Node.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State as AxumState;
use axum::routing::post;
use axum::{Json as AxumJson, Router};
use chrono::Utc;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workflow::{
    ApprovalDecision, ApprovalStatus, ApprovalStore, ExecuteWorkflowRequest, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, LiveIntegrationBackend, OnCallPageAbout, OnCallPageBackend,
    OnCallPageRequest, OnCallPageResult, PagedPerson, RunPrincipal, WorkflowDefinition,
    WorkflowEdge, WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowJobExecutor,
    WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus, WorkflowStepTrace,
    WorkflowStore,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::workflow_engine_suite::{said, wrote};
use crate::workflow_store::{built_step, engine_on, seed_project, seed_workflow, start, RunRow};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const WORKFLOW: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const RUN: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";
const APPROVER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

/// The job that wakes run `run`, as a start of the server queues it for a run that waits and has
/// none (`requeue_waiting_workflows_on_boot`).
fn wake(workflow: &str, run: &str) -> Result<ExecuteWorkflowRequest, Box<dyn std::error::Error>> {
    Ok(WorkflowJobExecutor::parse_job_payload(&json!({
        "jobName": "Workflow:Run",
        "data": { "workflowId": workflow, "workflowLogId": run },
    }))?)
}

/// Pages whoever it is asked to, and keeps what about.
#[derive(Debug, Default)]
pub(crate) struct Pager {
    paged: Mutex<Vec<(Vec<String>, String)>>,
}

#[async_trait]
impl OnCallPageBackend for Pager {
    async fn page(
        &self,
        request: OnCallPageRequest,
        _principal: &RunPrincipal,
    ) -> Result<OnCallPageResult, WorkflowError> {
        let OnCallPageAbout::Incident { incident_id } = request.about else {
            return Err(WorkflowError::BadData("not about an incident".to_string()));
        };
        self.paged
            .lock()
            .push((request.target_ids.clone(), incident_id.clone()));
        Ok(OnCallPageResult {
            succeeded: true,
            summary: "Paged 1 person.".to_string(),
            paged_users: request
                .target_ids
                .into_iter()
                .map(|user_id| PagedPerson {
                    name: user_id.clone(),
                    user_id,
                    email: None,
                })
                .collect(),
            started_policy_ids: Vec::new(),
            alert_id: None,
            incident_id: Some(incident_id),
            error: None,
        })
    }
}

/// Every body posted to it, in order.
type Posted = Arc<Mutex<Vec<Value>>>;

/// A chat on this machine: its address, and what was posted to it.
async fn chat() -> std::io::Result<(String, Posted)> {
    let posted = Posted::default();
    let app = Router::new()
        .route(
            "/chat",
            post(
                |AxumState(posted): AxumState<Posted>, AxumJson(body): AxumJson<Value>| async move {
                    posted.lock().push(body);
                    AxumJson(json!({ "ok": true }))
                },
            ),
        )
        .with_state(Arc::clone(&posted));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://127.0.0.1:{port}/chat"), posted))
}

/// An escalation - an incident, a wait, a page about it, a word in the chat - that Node put to
/// sleep before the upgrade: the page is made about the incident, and the chat reads its title.
#[tokio::test]
async fn an_escalation_node_put_to_sleep_pages_about_its_incident() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let incident = Uuid::new_v4().to_string();
    let jane = Uuid::new_v4().to_string();
    let (chat_url, posted) = chat().await?;
    let model = "local.components.incident-on-create-1.returnValues.model";
    let mut trigger = built_step("incident-on-create-1", "incident-on-create", json!({}));
    trigger["data"]["componentType"] = json!("Trigger");
    let graph = json!({
        "nodes": [
            trigger,
            built_step("sleep-1", "sleep", json!({ "minutes": 15 })),
            built_step("page-1", "page-users", json!({
                "users": [jane],
                "about": "incident",
                "incident-id": format!("{{{{{model}._id}}}}"),
            })),
            built_step("api-post-1", "api-post", json!({
                "url": chat_url,
                "request-body": { "text": format!("Nobody has taken {{{{{model}.title}}}}") },
            })),
        ],
        "edges": [
            { "source": "incident-on-create-1", "sourceHandle": "success", "target": "sleep-1" },
            { "source": "sleep-1", "sourceHandle": "out", "target": "page-1" },
            { "source": "page-1", "sourceHandle": "success", "target": "api-post-1" },
        ],
    });
    let workflow = seed_workflow(pool, &project, json!({ "graph": graph })).await?;
    let run = Uuid::new_v4().to_string();
    let logged = "Dec 23, 2026, 13:55:38 UTC: Executing Component: incident-on-create-1";
    // As Node's runner leaves the row (`RunWorkflow.suspendRun`).
    sqlx::query(
        "INSERT INTO \"WorkflowLog\" (\"_id\", version, \"projectId\", \"workflowId\", logs, \
         \"workflowStatus\", \"startedAt\", \"resumeAt\", \"resumeData\") \
         VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, 'Waiting', now(), now(), $5)",
    )
    .bind(&run)
    .bind(&project)
    .bind(&workflow)
    .bind(logged)
    .bind(json!({
        "pendingStack": ["page-1"],
        "executedComponents": ["incident-on-create-1", "sleep-1"],
        "componentReturnValues": {
            "incident-on-create-1": {
                "returnValues": { "model": { "_id": incident, "title": "Database 2 is down" } },
            },
            "sleep-1": { "returnValues": {} },
        },
        "unhandledStepFailures": [],
    }))
    .execute(pool)
    .await?;

    let models = Arc::new(ou_workflow::InMemoryBaseModelStore::default());
    models.seed_record("ProjectMember", &project, &jane, Map::new(), false);
    models.seed_record("Incident", &project, &incident, Map::new(), false);
    let pager = Arc::new(Pager::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let backend = LiveIntegrationBackend::new().with_on_call_page_backend(Arc::clone(&pager) as _);
    let mut engine = engine_on(&store, &queue, Arc::new(backend));
    engine.model_store = models;
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    engine.execute(wake(&workflow, &run)?).await?;

    let row = RunRow::read(pool, &run).await?;
    assert_eq!(row.workflow_status, "Success", "{}", row.logs);
    assert_eq!(
        *pager.paged.lock(),
        [(vec![jane], incident)],
        "{}",
        row.logs
    );
    assert_eq!(
        *posted.lock(),
        [json!({ "text": "Nobody has taken Database 2 is down" })],
        "{}",
        row.logs
    );
    assert!(row.logs.starts_with(logged), "{}", row.logs);
    assert_eq!(row.resume_data, None);
    Ok(())
}

fn node(id: &str, component_id: &str, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger: component_id == "manual",
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: None,
    }
}

fn edge(from: &str, port: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        source_node_id: from.to_string(),
        source_port_id: port.to_string(),
        target_node_id: to.to_string(),
    }
}

/// An engine that runs one workflow of these steps, on stores in memory.
fn engine_of(
    nodes: Vec<WorkflowNode>,
    edges: Vec<WorkflowEdge>,
) -> (
    WorkflowEngine,
    Arc<InMemoryWorkflowStore>,
    Arc<InMemoryWorkflowQueue>,
) {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: PROJECT.to_string(),
        name: "Roll out".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph { nodes, edges },
    });
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    (engine, store, queue)
}

/// A run that waits with `state`.
fn waiting_with(state: Value) -> WorkflowLogRecord {
    let now = Utc::now();
    WorkflowLogRecord {
        id: RUN.to_string(),
        project_id: PROJECT.to_string(),
        workflow_id: WORKFLOW.to_string(),
        workflow_status: WorkflowStatus::Waiting,
        logs: "Before the wait.".to_string(),
        step_trace: WorkflowStepTrace::default(),
        trigger_values: json!({}).into(),
        resume_data: Some(state),
        resume_at: Some(now),
        created_at: now,
        started_at: Some(now),
        updated_at: now,
        completed_at: None,
        started_by_user_id: None,
        run_as: WorkflowRunAs::Default,
        run_as_given_by_user_id: None,
        run_as_given_by_api_key_id: None,
        run_as_given_by_api_key_name: None,
        is_test_run: false,
        is_dry_run: false,
    }
}

/// A request Node made before the upgrade, approved, rejected and left alone after it: each way
/// on reads what the step before the request found.
#[tokio::test]
async fn an_approval_node_asked_for_goes_on_with_what_was_found_before_it() -> TestResult {
    let version = "{{local.components.js-1.returnValues.returnValue.version}}";
    let went = |how: &str| json!({ "value": format!("{how}: {version}") });
    for (approve, status, said) in [
        (Some(true), ApprovalStatus::Approved, "Approved: 1.5.0"),
        (Some(false), ApprovalStatus::Dismissed, "Rejected: 1.5.0"),
        (None, ApprovalStatus::Expired, "Nobody answered: 1.5.0"),
    ] {
        let (mut engine, store, queue) = engine_of(
            vec![
                node("t", "manual", json!({})),
                node(
                    "js-1",
                    "javascript",
                    json!({ "code": "return { version: '1.5.0' };" }),
                ),
                node(
                    "appr",
                    "request-approval",
                    json!({ "title": "Roll out", "summary": "Version 1.5.0" }),
                ),
                node("yes", "log", went("Approved")),
                node("no", "log", went("Rejected")),
                node("late", "log", went("Nobody answered")),
            ],
            vec![
                edge("t", "success", "js-1"),
                edge("js-1", "success", "appr"),
                edge("appr", "approved", "yes"),
                edge("appr", "rejected", "no"),
                edge("appr", "timed-out", "late"),
            ],
        );
        // The request itself, as both servers keep it; then the run's row, as Node leaves it.
        let mut asked = engine
            .execute(ExecuteWorkflowRequest {
                workflow_log_id: Some(RUN.to_string()),
                ..wake(WORKFLOW, RUN)?
            })
            .await?;
        assert_eq!(asked.workflow_status, WorkflowStatus::Waiting);
        queue.pop_front().ok_or("no job for the wait's end")?;
        let approval_id = format!("{RUN}:appr");
        asked.resume_data = Some(json!({
            "pendingStack": ["appr"],
            "executedComponents": ["t", "js-1"],
            "componentReturnValues": {
                "t": { "returnValues": {} },
                "js-1": { "returnValues": { "returnValue": { "version": "1.5.0" } } },
                "appr": { "returnValues": { "approval-id": approval_id, "status": "Pending" } },
            },
            "unhandledStepFailures": [],
        }));
        store.save_log(asked).await?;

        let resume = if let Some(approve) = approve {
            let decided = engine
                .decide_approval(ApprovalDecision {
                    project_id: PROJECT,
                    approval_id: &approval_id,
                    actor_user_id: APPROVER,
                    approve,
                    reason: None,
                    plan_fingerprint: None,
                })
                .await?;
            assert_eq!(decided.status, status);
            queue.pop_front().ok_or("no resume job")?.request
        } else {
            // A request nobody answered is gone by the time its run wakes.
            engine.approval_store = Arc::new(ApprovalStore::default());
            wake(WORKFLOW, RUN)?
        };
        let done = engine.execute(resume).await?;
        assert_eq!(
            done.workflow_status,
            WorkflowStatus::Success,
            "{}",
            done.logs
        );
        assert!(done.logs.contains(said), "{said}: {}", done.logs);
    }
    Ok(())
}

/// The workflow the runs below wait in: `t-1` may have failed before the wait, `l` runs after it.
fn after_a_wait() -> (WorkflowEngine, Arc<InMemoryWorkflowStore>) {
    let (engine, store, _) = engine_of(
        vec![
            node("t", "manual", json!({})),
            node("t-1", "text-to-json", json!({ "text": "{not json" })),
            node("sleep-1", "sleep", json!({ "seconds": 5 })),
            node(
                "l",
                "log",
                json!({ "value": "Paged {{local.components.t.returnValues.who}}" }),
            ),
        ],
        vec![
            edge("t", "success", "t-1"),
            edge("t", "success", "sleep-1"),
            edge("sleep-1", "out", "l"),
        ],
    );
    (engine, store)
}

/// A step that failed before the wait fails the run at its end, after the steps that were left -
/// from Node's row, from this server's own, and from one it wrote before it wrote as Node does.
#[tokio::test]
async fn a_failure_before_the_wait_still_ends_the_run_as_failed() -> TestResult {
    let title = "Text to JSON";
    for state in [
        json!({
            "pendingStack": ["l"],
            "executedComponents": ["t", "t-1", "sleep-1"],
            "componentReturnValues": {
                "t": { "returnValues": { "who": "Ada" } },
                "t-1": { "returnValues": { "error": "no JSON" } },
                "sleep-1": { "returnValues": {} },
            },
            // Node leaves out of these what is no step and title.
            "unhandledStepFailures": [{ "componentId": "t-1", "title": title }, { "title": title }, null],
        }),
        json!({
            "pendingStack": ["l"],
            "executedComponents": ["t", "t-1", "sleep-1"],
            "componentReturnValues": {
                "t": { "who": "Ada" },
                "t-1": { "error": "no JSON" },
                "sleep-1": {},
            },
            "unhandledStepFailures": [
                { "nodeId": "t-1", "componentId": "text-to-json", "title": title },
            ],
            "reenterNodeId": null,
        }),
    ] {
        let (engine, store) = after_a_wait();
        store.save_log(waiting_with(state.clone())).await?;
        let ended = engine.execute(wake(WORKFLOW, RUN)?).await?;
        assert_eq!(ended.workflow_status, WorkflowStatus::Error, "{state}");
        let lines = said(&ended);
        assert_eq!(lines.first(), Some(&"Before the wait."), "{state}");
        assert_eq!(wrote(&ended, "l"), ["Value: ", "Paged Ada"], "{state}");
        assert_eq!(
            lines.last(),
            Some(&"The run failed: step t-1 (Text to JSON) failed, and nothing is connected to its Error output. Its entry in Steps says why."),
            "{state}"
        );
    }

    // What this server saves is what Node saved.
    let (engine, _) = after_a_wait();
    let mut run = wake(WORKFLOW, RUN)?;
    run.data = json!({ "who": "Ada" }).into();
    let waiting = engine.execute(run).await?;
    let mut saved = waiting.resume_data.ok_or("nothing to go on with")?;
    let mut executed: Vec<String> = serde_json::from_value(saved["executedComponents"].take())?;
    executed.sort();
    assert_eq!(executed, ["sleep-1", "t", "t-1"]);
    assert_eq!(
        saved,
        json!({
            "pendingStack": ["l"],
            "executedComponents": null,
            "componentReturnValues": {
                "t": { "returnValues": { "who": "Ada" } },
                "t-1": { "returnValues": {} },
                "sleep-1": saved["componentReturnValues"]["sleep-1"],
            },
            "unhandledStepFailures": [{ "componentId": "t-1", "title": title }],
        })
    );
    Ok(())
}

/// A state nobody can read: the run ends as failed and says so. It never ends as a success that
/// passed over its steps.
#[tokio::test]
async fn a_run_whose_state_cannot_be_read_ends_as_failed_and_says_so() -> TestResult {
    for state in [
        json!({ "step": "sleep" }),
        json!(["l"]),
        json!([["l"], ["t"], {}, []]),
        json!({ "pendingStack": { "0": "l" } }),
        json!({ "pendingStack": [1] }),
        json!({ "pendingStack": ["l"], "componentReturnValues": [{ "returnValues": {} }] }),
        json!({ "pendingStack": ["l"], "executedComponents": "t" }),
    ] {
        let (engine, store) = after_a_wait();
        store.save_log(waiting_with(state.clone())).await?;
        let ended = engine.execute(wake(WORKFLOW, RUN)?).await?;
        assert_eq!(
            (ended.workflow_status, said(&ended)),
            (
                WorkflowStatus::Error,
                vec![
                    "Before the wait.",
                    "Cannot resume workflow run: what its steps found before the wait could not be read, so the steps after the wait did not run.",
                ]
            ),
            "{state}"
        );
        let row = store.get_log(RUN).await?.ok_or("no run")?;
        assert_eq!(row.workflow_status, WorkflowStatus::Error, "{state}");
        assert!(row.completed_at.is_some() && row.resume_data.is_none());
    }
    // One that had come to its end goes on to nothing.
    let (engine, store) = after_a_wait();
    store
        .save_log(waiting_with(json!({ "pendingStack": [] })))
        .await?;
    let ended = engine.execute(wake(WORKFLOW, RUN)?).await?;
    assert_eq!(ended.workflow_status, WorkflowStatus::Success);
    Ok(())
}
