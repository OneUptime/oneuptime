//! Request Approval run by the engine, and the decisions that resume its
//! run, as Node's store records them and the resumer Node's workflow service
//! registers (`FeatureSet/Workflow/Index.ts`) queues the run.

use async_trait::async_trait;
use fred::prelude::KeysInterface;
use ou_cache::ValkeyCacheBackend;
use ou_workflow::{
    ApprovalDecision, ApprovalStatus, ApprovalStore, ExecuteWorkflowRequest, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, QueuedWorkflowJob, ValkeyApprovalStorage, WorkflowDefinition,
    WorkflowEdge, WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowNode, WorkflowQueue,
    WorkflowRunAs, WorkflowStatus,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const PROJECT: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const WORKFLOW: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const REQUESTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const FIRST: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const SECOND: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

fn node(id: &str, component_id: &str, is_trigger: bool, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger,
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

/// Asks `REQUESTER`'s request to be approved by two others, then logs
/// which way it went.
fn approval_workflow(is_enabled: bool) -> WorkflowDefinition {
    WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: PROJECT.to_string(),
        name: "Deploy".to_string(),
        is_enabled,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: serde_json::Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![
                node("t", "manual", true, json!({})),
                node(
                    "appr",
                    "request-approval",
                    false,
                    json!({
                        "title": "Deploy",
                        "summary": "Roll out 1.5",
                        "required-approvals": 2,
                        "requested-by-user-id": REQUESTER,
                    }),
                ),
                node("yes", "log", false, json!({ "value": "went ahead" })),
                node("no", "log", false, json!({ "value": "stopped" })),
            ],
            edges: vec![
                edge("t", "out", "appr"),
                edge("appr", "approved", "yes"),
                edge("appr", "rejected", "no"),
            ],
        },
    }
}

fn start(is_test_run: bool) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: WORKFLOW.to_string(),
        workflow_log_id: None,
        data: json!({ "from": "trigger" }),
        is_test_run,
        is_dry_run: false,
        call_chain: Vec::new(),
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: Some("starter".to_string()),
        caller_run_as: None,
        timeout_ms: None,
        fail_on_unresolved_references: false,
    }
}

fn decision<'a>(approval_id: &'a str, actor: &'a str, approve: bool) -> ApprovalDecision<'a> {
    ApprovalDecision {
        project_id: PROJECT,
        approval_id,
        actor_user_id: actor,
        approve,
        reason: None,
        plan_fingerprint: None,
    }
}

/// Whether `job` resumes run `log_id` at once, as Node's resumer queues it.
fn is_resume_of(job: &QueuedWorkflowJob, log_id: &str, status: &str) -> bool {
    let key = job.idempotency_key.clone().unwrap_or_default();
    let stamp = key
        .strip_prefix(&format!("{log_id}-resume-approval-{status}-"))
        .and_then(|stamp| stamp.parse::<i64>().ok());
    job.delay_ms == 0
        && job.request.workflow_id == WORKFLOW
        && job.request.workflow_log_id.as_deref() == Some(log_id)
        && job.request.data == json!({})
        && job.request.call_chain.is_empty()
        && job.request.started_by_user_id.is_none()
        && stamp.is_some()
}

#[tokio::test]
async fn an_approved_request_resumes_its_run_at_once() -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    store.upsert_workflow(approval_workflow(true));

    let waiting = engine.execute(start(false)).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    let timeout = queue.pop_front().ok_or("no job for the wait's end")?;
    assert_eq!(timeout.delay_ms, 3_600_000);

    let approval_id = format!("{}:appr", waiting.id);
    let refused = engine
        .decide_approval(decision(&approval_id, REQUESTER, true))
        .await;
    assert_eq!(
        refused,
        Err(WorkflowError::BadData(
            "You initiated this request, so someone else must approve it.".to_string()
        ))
    );
    let first = engine
        .decide_approval(decision(&approval_id, FIRST, true))
        .await?;
    assert_eq!(first.status, ApprovalStatus::AwaitingSecondApproval);
    assert!(queue.pop_front().is_none());

    let second = engine
        .decide_approval(decision(&approval_id, SECOND, true))
        .await?;
    assert_eq!(second.status, ApprovalStatus::Approved);
    let resume = queue.pop_front().ok_or("no resume job")?;
    // Not a test run, as its log says; who started it stays on the log.
    assert!(is_resume_of(&resume, &waiting.id, "approved"), "{resume:?}");
    assert!(!resume.request.is_test_run);

    let done = engine.execute(resume.request).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    assert!(done
        .logs
        .contains(&format!("Approved by {SECOND} (2/2 approvals).")));
    assert!(done.logs.contains("went ahead"));
    assert!(!done.logs.contains("stopped"));
    assert_eq!(done.started_by_user_id.as_deref(), Some("starter"));
    assert!(!done.is_test_run);
    Ok(())
}

#[tokio::test]
async fn a_rejected_test_run_resumes_as_a_test_run() -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    // A test run of a workflow that is turned off.
    store.upsert_workflow(approval_workflow(false));

    let waiting = engine.execute(start(true)).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    queue.pop_front().ok_or("no job for the wait's end")?;

    let approval_id = format!("{}:appr", waiting.id);
    let rejection = ApprovalDecision {
        reason: Some(" not now "),
        ..decision(&approval_id, REQUESTER, false)
    };
    let rejected = engine.decide_approval(rejection).await?;
    assert_eq!(rejected.status, ApprovalStatus::Dismissed);
    let resume = queue.pop_front().ok_or("no resume job")?;
    assert!(
        is_resume_of(&resume, &waiting.id, "dismissed"),
        "{resume:?}"
    );
    assert!(resume.request.is_test_run);

    let done = engine.execute(resume.request).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    assert!(done
        .logs
        .contains(&format!("Rejected by {REQUESTER}: not now")));
    assert!(done.logs.contains("stopped"));
    assert!(!done.logs.contains("went ahead"));
    Ok(())
}

/// A queue that takes no jobs.
#[derive(Debug)]
struct Refusing;

#[async_trait]
impl WorkflowQueue for Refusing {
    async fn enqueue(&self, _: QueuedWorkflowJob) -> Result<(), WorkflowError> {
        Err(WorkflowError::Internal("queue is down".to_string()))
    }
}

#[tokio::test]
async fn a_decision_stands_when_its_run_cannot_be_resumed_at_once(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    store.upsert_workflow(approval_workflow(true));
    let waiting = engine.execute(start(false)).await?;
    let timeout = queue.pop_front().ok_or("no job for the wait's end")?;

    let unknown = engine
        .decide_approval(decision("nope:appr", FIRST, true))
        .await;
    assert_eq!(
        unknown,
        Err(WorkflowError::NotFound(
            "Workflow approval request not found in this project.".to_string()
        ))
    );

    engine.queue = Arc::new(Refusing);
    let approval_id = format!("{}:appr", waiting.id);
    engine
        .decide_approval(decision(&approval_id, FIRST, true))
        .await?;
    let approved = engine
        .decide_approval(decision(&approval_id, SECOND, true))
        .await?;
    assert_eq!(approved.status, ApprovalStatus::Approved);

    // The run goes on when its wait ends.
    engine.queue = queue as _;
    let done = engine.execute(timeout.request).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    assert!(done.logs.contains("went ahead"));
    Ok(())
}

/// A Valkey of this test's own connection, or `None` when there is none to test against.
async fn valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn std::error::Error>> {
    match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Ok(Some(ValkeyCacheBackend::connect(&url).await?)),
        None => Ok(None),
    }
}

// Node keeps approval requests in Valkey (WorkflowApprovalStore), which every
// replica shares and a restart keeps: a request made on one replica is decided
// on another, started after the first went away, and its run resumes there.
#[tokio::test]
async fn a_request_made_on_one_replica_is_decided_and_resumed_on_another(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(first_valkey) = valkey().await? else {
        return Ok(());
    };
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let replica = |valkey: &ValkeyCacheBackend| {
        let mut engine =
            WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
        let storage = Arc::new(ValkeyApprovalStorage::new(valkey));
        engine.approval_store = Arc::new(ApprovalStore::new(storage));
        engine
    };
    // A project of this run's own: suites share the Valkey they run against.
    let project = uuid::Uuid::new_v4().to_string();
    let mut workflow = approval_workflow(true);
    workflow.project_id = project.clone();
    store.upsert_workflow(workflow);

    let asking = replica(&first_valkey);
    let waiting = asking.execute(start(false)).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    queue.pop_front().ok_or("no job for the wait's end")?;
    drop(asking);

    // Kept where Node's replicas look for it, as Node keeps it.
    let approval_id = format!("{}:appr", waiting.id);
    let key = format!("workflow-approval-{project}:{approval_id}");
    let index = format!("workflow-approval-index-{project}");
    let raw: Option<String> = first_valkey.client().get(&key).await?;
    let kept: Value = serde_json::from_str(&raw.unwrap_or_default())?;
    assert_eq!(kept["status"], "Pending");
    assert_eq!(kept["workflowName"], "Deploy");
    assert_eq!(
        kept["deepLinkPath"],
        format!("/dashboard/{project}/workflows/{WORKFLOW}/logs")
    );
    let listed: Option<String> = first_valkey.client().get(&index).await?;
    assert_eq!(listed, Some(json!([approval_id]).to_string()));
    drop(first_valkey);

    let Some(second_valkey) = valkey().await? else {
        return Ok(());
    };
    let deciding = replica(&second_valkey);
    let decide = |actor| ApprovalDecision {
        project_id: &project,
        ..decision(&approval_id, actor, true)
    };
    deciding.decide_approval(decide(FIRST)).await?;
    let approved = deciding.decide_approval(decide(SECOND)).await?;
    assert_eq!(approved.status, ApprovalStatus::Approved);
    let resume = queue.pop_front().ok_or("no resume job")?;
    assert!(is_resume_of(&resume, &waiting.id, "approved"), "{resume:?}");

    let done = deciding.execute(resume.request).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    assert!(done
        .logs
        .contains(&format!("Approved by {SECOND} (2/2 approvals).")));
    assert!(done.logs.contains("went ahead"));
    let _: i64 = second_valkey.client().del(vec![key, index]).await?;
    Ok(())
}
