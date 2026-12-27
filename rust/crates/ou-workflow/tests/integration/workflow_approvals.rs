//! Request Approval run by the engine, and the decisions that resume its
//! run, as Node's store records them and the resumer Node's workflow service
//! registers (`FeatureSet/Workflow/Index.ts`) queues the run.

use async_trait::async_trait;
use axum::extract::{Path, State as AxumState};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json as AxumJson, Router};
use chrono::{Duration as ChronoDuration, Utc};
use fred::prelude::KeysInterface;
use ou_cache::ValkeyCacheBackend;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::workspace_bot_posts::verify_mattermost_action_press;
use ou_notifications::{
    EmailError, EmailMessage, MailTransport, MicrosoftTeamsClient, MicrosoftTeamsCloud, SlackClient,
};
use ou_workflow::{
    verify_unified_approval_action_payload, ApprovalDecision, ApprovalMessage, ApprovalRecord,
    ApprovalStatus, ApprovalStore, ExecuteWorkflowRequest, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, IntegrationBackend, LiveIntegrationBackend, QueuedWorkflowJob,
    ValkeyApprovalStorage, WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowError,
    WorkflowGraph, WorkflowNode, WorkflowQueue, WorkflowRunAs, WorkflowStatus, WorkspaceAuthLoader,
    WorkspaceAuthRecord, UNIFIED_APPROVAL_APPROVE_ACTION_ID, UNIFIED_APPROVAL_DISMISS_ACTION_ID,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

const PROJECT: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const WORKFLOW: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const REQUESTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const FIRST: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const SECOND: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
/// The team of the Mattermost connection of [`StaticWorkspaceAuth`].
pub(crate) const MATTERMOST_TEAM: &str = "platformteam12345678901234";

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
                edge("t", "success", "appr"),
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
        data: json!({ "from": "trigger" }).into(),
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
    job.is_resume
        && job.delay_ms == 0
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

/// Two people approve one after the other, and the run sleeps before it asks the second.
#[tokio::test]
async fn an_approval_that_comes_after_a_wait_is_asked_for() -> Result<(), Box<dyn std::error::Error>>
{
    let ask = |title: &str| {
        json!({
            "title": title,
            "summary": "Roll out 1.5",
            "requested-by-user-id": REQUESTER,
        })
    };
    let mut asks_after_waits = approval_workflow(true);
    asks_after_waits.graph = WorkflowGraph {
        nodes: vec![
            node("t", "manual", true, json!({})),
            node("nap", "sleep", false, json!({ "seconds": 5 })),
            node("one", "request-approval", false, ask("Deploy")),
            node("two", "request-approval", false, ask("Tell customers")),
            node("yes", "log", false, json!({ "value": "went ahead" })),
        ],
        edges: vec![
            edge("t", "success", "nap"),
            edge("nap", "out", "one"),
            edge("one", "approved", "two"),
            edge("two", "approved", "yes"),
        ],
    };
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    store.upsert_workflow(asks_after_waits);

    engine.execute(start(false)).await?;
    for (step, approver) in [("one", FIRST), ("two", SECOND)] {
        let next = queue.pop_front().ok_or("no job that goes on")?;
        let run = engine.execute(next.request).await?;
        assert_eq!(run.workflow_status, WorkflowStatus::Waiting, "{step}");
        // The job for when the time to answer is over.
        assert!(queue.pop_front().is_some(), "{step}");
        let approval_id = format!("{}:{step}", run.id);
        let decided = engine
            .decide_approval(decision(&approval_id, approver, true))
            .await?;
        assert_eq!(decided.status, ApprovalStatus::Approved, "{step}");
    }
    let last = queue.pop_front().ok_or("no job that goes on")?;
    let done = engine.execute(last.request).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    assert!(done.logs.contains("went ahead"), "{}", done.logs);

    // One whose request is gone when the run comes back to it is over all the same.
    let slept = engine.execute(start(false)).await?;
    let asks = queue.pop_front().ok_or("no job after the sleep")?;
    engine.execute(asks.request).await?;
    let timeout = queue.pop_front().ok_or("no job for the wait's end")?;
    let elsewhere = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    let over = elsewhere.execute(timeout.request).await?;
    assert_eq!(over.id, slept.id);
    assert_eq!(over.workflow_status, WorkflowStatus::Success);
    let gone = "Approval request timed out and expired before a decision was recorded.";
    assert!(over.logs.contains(gone), "{}", over.logs);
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

#[derive(Debug)]
pub(crate) struct StaticWorkspaceAuth {
    pub(crate) base_url: String,
}

#[async_trait]
impl WorkspaceAuthLoader for StaticWorkspaceAuth {
    async fn load_auth_token(
        &self,
        _project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<String>, WorkflowError> {
        Ok(self
            .load_auth_record(_project_id, workspace_type)
            .await?
            .map(|r| r.auth_token))
    }

    async fn load_auth_record(
        &self,
        _project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthRecord>, WorkflowError> {
        Ok(match workspace_type {
            "Slack" => Some(WorkspaceAuthRecord {
                auth_token: "xoxb-test-token".to_owned(),
                workspace_project_id: None,
                misc_data: None,
            }),
            "MicrosoftTeams" => Some(WorkspaceAuthRecord {
                auth_token: "teams-test-token".to_owned(),
                workspace_project_id: None,
                misc_data: Some(json!({
                    "serviceUrl": self.base_url,
                    "teamId": "team-1",
                })),
            }),
            "Mattermost" => Some(WorkspaceAuthRecord {
                auth_token: "mm-test-token".to_owned(),
                workspace_project_id: None,
                misc_data: Some(json!({
                    "serverUrl": self.base_url,
                    "teamId": MATTERMOST_TEAM,
                })),
            }),
            _ => None,
        })
    }
}

#[derive(Debug, Default)]
struct RecordingMailTransport {
    sent: Mutex<Vec<EmailMessage>>,
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        Ok(Some("msg-approval-1".to_owned()))
    }

    fn provider_name(&self) -> &'static str {
        "recording-test"
    }
}

/// What the chats were asked, in order: a message to post as the chat's name, one to change as the
/// name and which it is.
type AskedOfChats = Arc<Mutex<Vec<(String, Value)>>>;

const SLACK_MESSAGE: &str = "1700000000.0001";
const TEAMS_CONVERSATION: &str = "19:ops-channel@thread.tacv2";
const TEAMS_MESSAGE: &str = "act-1";
const MATTERMOST_CHANNEL: &str = "mmchan12345678901234567890";
const MATTERMOST_MESSAGE: &str = "thecardthatwasposted123456";

/// Slack, Microsoft Teams and Mattermost, which take every message and every change of one.
async fn chats(asked: &AskedOfChats) -> Result<String, std::io::Error> {
    type Asked = AxumState<AskedOfChats>;
    type Said = AxumJson<Value>;
    let router = Router::new()
        .route(
            "/api/conversations.list",
            post(|| async {
                AxumJson(json!({ "ok": true, "channels": [{ "id": "C12345", "name": "ops" }] }))
            }),
        )
        .route(
            "/api/chat.postMessage",
            post(|AxumState(log): Asked, AxumJson(body): Said| async move {
                log.lock().push(("slack".to_owned(), body));
                AxumJson(json!({ "ok": true, "ts": SLACK_MESSAGE, "channel": "C12345" }))
            }),
        )
        .route(
            "/api/chat.update",
            post(|AxumState(log): Asked, AxumJson(body): Said| async move {
                let message = format!("slack {} {}", body["channel"], body["ts"]);
                log.lock().push((message.replace('"', ""), body));
                AxumJson(json!({ "ok": true }))
            }),
        )
        .route(
            "/v3/conversations/{conversation}/activities",
            post(|AxumState(log): Asked, AxumJson(body): Said| async move {
                log.lock().push(("teams".to_owned(), body));
                AxumJson(json!({ "id": TEAMS_MESSAGE }))
            }),
        )
        .route(
            "/v3/conversations/{conversation}/activities/{activity}",
            put(
                |Path((conversation, activity)): Path<(String, String)>,
                 AxumState(log): Asked,
                 AxumJson(body): Said| async move {
                    let message = format!("teams {conversation} {activity}");
                    log.lock().push((message, body));
                    AxumJson(json!({ "id": activity }))
                },
            ),
        )
        .route(
            &format!("/api/v4/teams/{MATTERMOST_TEAM}/channels/name/oncall"),
            get(|| async { AxumJson(json!({ "id": MATTERMOST_CHANNEL })) }),
        )
        .route(
            "/api/v4/posts",
            post(|AxumState(log): Asked, AxumJson(body): Said| async move {
                log.lock().push(("mattermost".to_owned(), body));
                AxumJson(json!({ "id": MATTERMOST_MESSAGE }))
            }),
        )
        .route(
            "/api/v4/posts/{post}/patch",
            put(
                |Path(post): Path<String>, AxumState(log): Asked, AxumJson(body): Said| async move {
                    log.lock().push((format!("mattermost {post}"), body));
                    AxumJson(json!({ "id": post }))
                },
            ),
        )
        .with_state(Arc::clone(asked));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(base_url)
}

/// What sends the messages to the chats at `base_url`, with their buttons signed under
/// `signing_key`.
fn live_in_chats(base_url: &str, signing_key: &str) -> LiveIntegrationBackend {
    let permissive_ssrf = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_owned())],
        ..SsrfPolicy::default()
    };
    LiveIntegrationBackend::new()
        .with_slack_client(Arc::new(SlackClient::new(format!("{base_url}/api"), false)))
        .with_teams_client(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        )))
        .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth {
            base_url: base_url.to_owned(),
        }))
        .with_dashboard_url("https://oneuptime.example")
        .with_token_signing_key(signing_key)
        .with_ssrf_policy(permissive_ssrf)
}

// #19373: each chat is asked at once, and has the run's time to itself.
#[tokio::test]
async fn a_chat_that_does_not_answer_keeps_nobody_else_from_being_asked(
) -> Result<(), Box<dyn std::error::Error>> {
    let base_url = chats(&AskedOfChats::default()).await?;
    let silent = Router::new().fallback(std::future::pending::<StatusCode>);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack = SlackClient::new(format!("http://{}", listener.local_addr()?), false);
    tokio::spawn(async move {
        let _ = axum::serve(listener, silent).await;
    });
    let live = live_in_chats(&base_url, "a-signing-key").with_slack_client(Arc::new(slack));

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, queue as _);
    engine.integration_backend = Arc::new(live);
    let mut asks = approval_workflow(true);
    asks.graph.nodes[1].arguments.insert(
        "notify-channels".to_owned(),
        json!("slack:C0SILENT01, slack:C0SILENT02, mattermost:#oncall"),
    );
    store.upsert_workflow(asks);

    let request = ExecuteWorkflowRequest {
        timeout_ms: Some(5_000),
        ..start(false)
    };
    let waiting = engine.execute(request).await?;
    let logs = &waiting.logs;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting, "{logs}");
    let approval_id = format!("{}:appr", waiting.id);
    let record = engine.approval_store.get(PROJECT, &approval_id).await?;
    let asked = record.and_then(|record| record.notified_channels);
    assert_eq!(asked, Some(vec!["mattermost:#oncall".to_owned()]));
    let away = "Slack did not answer before the run's time was up. The message may have been sent all the same.";
    let said = format!("Approval notifications: 1 delivered, 2 failed (slack:C0SILENT01: {away}; slack:C0SILENT02: {away}).");
    assert!(logs.contains(&said), "{logs}");
    Ok(())
}

/// Regression test for #16602 (`R3-T7-05`): `LiveIntegrationBackend` must implement
/// `"request-approval-notify"` so `RequestApproval`'s `notify-channels` delivers real Slack,
/// Microsoft Teams, Mattermost, and Email approval notifications instead of returning
/// `Unsupported integration component`.
#[tokio::test]
async fn request_approval_notify_delivers_slack_teams_mattermost_and_email(
) -> Result<(), Box<dyn std::error::Error>> {
    let calls = AskedOfChats::default();
    let base_url = chats(&calls).await?;
    let mail = Arc::new(RecordingMailTransport::default());
    let signing_key = "test-workflow-approval-signing-key";
    let live = live_in_chats(&base_url, signing_key)
        .with_mail_transport(Arc::clone(&mail) as Arc<dyn MailTransport>);

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.integration_backend = Arc::new(live);

    let mut wf = approval_workflow(true);
    let arguments = &mut wf.graph.nodes[1].arguments;
    arguments.insert("title".to_owned(), json!("Deploy <EU>"));
    arguments.insert("summary".to_owned(), json!("Roll out 1.5\nto <b>both</b>"));
    arguments.insert(
        "notify-channels".to_owned(),
        json!("slack:#ops, teams:19:ops-channel@thread.tacv2, mattermost:#oncall, email:approver@example.com"),
    );
    store.upsert_workflow(wf);

    let waiting = engine.execute(start(false)).await?;

    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    assert!(
        !waiting.logs.contains("Unsupported integration component"),
        "logs must not report unsupported request-approval-notify: {}",
        waiting.logs
    );

    let approval_id = format!("{}:appr", waiting.id);
    let record = engine
        .approval_store
        .get(PROJECT, &approval_id)
        .await?
        .ok_or("approval record must exist")?;
    assert_eq!(
        record.notified_channels,
        Some(vec![
            "slack:#ops".to_owned(),
            "teams:19:ops-channel@thread.tacv2".to_owned(),
            "mattermost:#oncall".to_owned(),
            "email:approver@example.com".to_owned(),
        ])
    );

    let recorded_http = calls.lock().clone();
    // Slack: Block Kit interactive Approve + Dismiss buttons with signed `ua1` tokens + deep link.
    let slack_body = recorded_http
        .iter()
        .find(|(kind, _)| kind == "slack")
        .map(|(_, body)| body)
        .ok_or("Slack approval card must be delivered")?;
    assert_eq!(slack_body["channel"], json!("C12345"));
    let slack_actions = slack_body["blocks"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|b| b["type"] == json!("actions")))
        .and_then(|b| b["elements"].as_array())
        .ok_or("Slack approval card must contain interactive actions block")?;
    assert_eq!(slack_actions.len(), 3);
    assert_eq!(
        slack_actions[0]["action_id"],
        json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID)
    );
    let slack_approve = verify_unified_approval_action_payload(
        slack_actions[0]["value"].as_str().unwrap_or_default(),
        signing_key,
    )
    .ok_or("Slack Approve button value must carry valid signed ua1 token")?;
    assert_eq!(slack_approve.engine, "Workflow");
    assert_eq!(slack_approve.project_id, PROJECT);
    assert_eq!(slack_approve.source_record_id, approval_id);
    assert_eq!(slack_approve.action, "Approve");
    assert_eq!(
        slack_actions[1]["action_id"],
        json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID)
    );
    assert!(verify_unified_approval_action_payload(
        slack_actions[1]["value"].as_str().unwrap_or_default(),
        signing_key
    )
    .is_some());
    assert!(slack_actions[2]["url"]
        .as_str()
        .is_some_and(|u| u.starts_with("https://oneuptime.example/dashboard/")));

    // Teams: Adaptive Card 1.4 with Action.Submit Approve + Dismiss + Action.OpenUrl.
    let teams_body = recorded_http
        .iter()
        .find(|(kind, _)| kind == "teams")
        .map(|(_, body)| body)
        .ok_or("Teams approval card must be delivered")?;
    let teams_card = &teams_body["attachments"][0]["content"];
    assert_eq!(teams_card["type"], json!("AdaptiveCard"));
    assert_eq!(teams_card["version"], json!("1.4"));
    let teams_actions = teams_card["actions"]
        .as_array()
        .ok_or("Teams approval card must contain interactive actions")?;
    assert_eq!(teams_actions.len(), 3);
    assert_eq!(teams_actions[0]["type"], json!("Action.Submit"));
    assert_eq!(
        teams_actions[0]["data"]["actionId"],
        json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID)
    );
    let teams_approve = verify_unified_approval_action_payload(
        teams_actions[0]["data"]["payload"]
            .as_str()
            .unwrap_or_default(),
        signing_key,
    )
    .ok_or("Teams Approve Action.Submit must carry valid signed ua1 token")?;
    assert_eq!(teams_approve.source_record_id, approval_id);
    assert_eq!(teams_approve.action, "Approve");
    assert_eq!(teams_actions[1]["type"], json!("Action.Submit"));
    assert_eq!(
        teams_actions[1]["data"]["actionId"],
        json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID)
    );
    assert_eq!(teams_actions[2]["type"], json!("Action.OpenUrl"));

    // Mattermost: props.attachments[0].actions with interactive callback URL and signed tokens.
    let mm_body = recorded_http
        .iter()
        .find(|(kind, _)| kind == "mattermost")
        .map(|(_, body)| body)
        .ok_or("Mattermost approval card must be delivered")?;
    assert_eq!(mm_body["channel_id"], json!("mmchan12345678901234567890"));
    let mm_att = &mm_body["props"]["attachments"][0];
    assert!(mm_att["text"]
        .as_str()
        .is_some_and(|t| t.contains("Roll out 1.5")));
    let mm_actions = mm_att["actions"]
        .as_array()
        .ok_or("Mattermost approval card must contain attachment actions")?;
    assert_eq!(mm_actions.len(), 2);
    assert_eq!(
        mm_actions[0]["integration"]["url"],
        json!("https://oneuptime.example/api/mattermost/interactive")
    );
    // A press counts only with a context that is signed for the team it was posted in.
    let context = Some(&mm_actions[0]["integration"]["context"]);
    let mm_press =
        verify_mattermost_action_press(signing_key, context, Some(MATTERMOST_TEAM), None)
            .ok_or("a press of the Mattermost Approve button must be known as one")?;
    assert_eq!(mm_press.action_id, UNIFIED_APPROVAL_APPROVE_ACTION_ID);
    let mm_approve = verify_unified_approval_action_payload(&mm_press.value, signing_key)
        .ok_or("Mattermost Approve button must carry valid signed ua1 token")?;
    assert_eq!(mm_approve.source_record_id, approval_id);
    assert_eq!(mm_approve.action, "Approve");

    let sent_emails = mail.sent.lock().clone();
    assert_eq!(sent_emails.len(), 1);
    assert_eq!(sent_emails[0].to, "approver@example.com");
    assert!(sent_emails[0].subject.contains("Deploy <EU>"));
    assert!(sent_emails[0]
        .text
        .as_deref()
        .is_some_and(|b| b.contains("https://oneuptime.example/dashboard/")));
    // Names are shown as they were typed, each thing to decide by on its line.
    let html = &sent_emails[0].html;
    let begins = "A workflow is waiting for your approval: Deploy &lt;EU&gt;<br/><br/>\
         Roll out 1.5<br/>to &lt;b&gt;both&lt;/b&gt;<br/><br/>Risk Level: ";
    assert!(html.starts_with(begins), "{html}");
    assert!(html.contains("<br/>Required Approvals: 2<br/>"), "{html}");
    Ok(())
}

/// What a chat is asked when `message` is changed, as [`chats`] keeps it.
fn change_of(message: &ApprovalMessage) -> String {
    let (channel, id) = (&message.channel, &message.message_id);
    match message.kind.as_str() {
        "slack" => format!("slack {channel} {id}"),
        // A message in a channel is changed in the conversation it began there.
        "teams" => format!("teams {channel};messageid={id} {id}"),
        _ => format!("mattermost {id}"),
    }
}

/// `messages` as their chats were last asked to show them, once each of them `says` so.
async fn each_says(
    asked: &AskedOfChats,
    messages: &[ApprovalMessage],
    says: &str,
) -> Result<Vec<Value>, String> {
    for _ in 0..200 {
        let so_far = asked.lock().clone();
        let last = |message: &ApprovalMessage| {
            let change = change_of(message);
            let (_, shown) = so_far.iter().rfind(|(what, _)| *what == change)?;
            shown.to_string().contains(says).then(|| shown.clone())
        };
        if let Some(shown) = messages.iter().map(last).collect::<Option<Vec<_>>>() {
            return Ok(shown);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let asked = asked.lock().clone();
    Err(format!("not every message says \"{says}\": {asked:?}"))
}

/// How many buttons a chat was asked to show with a message.
fn buttons_of(shown: &Value) -> usize {
    let blocks = shown["blocks"].as_array().into_iter().flatten();
    let in_slack = blocks
        .filter(|block| block["type"] == json!("actions"))
        .map(|block| &block["elements"]);
    let elsewhere = [
        shown.pointer("/attachments/0/content/actions"),
        shown.pointer("/props/attachments/0/actions"),
    ];
    in_slack
        .chain(elsewhere.into_iter().flatten())
        .filter_map(Value::as_array)
        .map(Vec::len)
        .sum()
}

/// #18296: every message that asked for a decision says how its request stands. It has its
/// buttons as long as somebody can decide, and none once it was decided or its time ran out.
#[tokio::test]
async fn the_messages_say_what_became_of_a_request() -> Result<(), Box<dyn std::error::Error>> {
    let asked = AskedOfChats::default();
    let base_url = chats(&asked).await?;
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.integration_backend = Arc::new(live_in_chats(&base_url, "signing-key"));
    let mut workflow = approval_workflow(true);
    workflow.graph.nodes[1].arguments.insert(
        "notify-channels".to_owned(),
        json!(format!(
            "slack:#ops, teams:{TEAMS_CONVERSATION}, mattermost:#oncall"
        )),
    );
    store.upsert_workflow(workflow);
    let waiting = engine.execute(start(false)).await?;
    let approval_id = format!("{}:appr", waiting.id);
    let request = engine.approval_store.get(PROJECT, &approval_id).await?;
    let request = request.ok_or("no request is kept")?;
    let sent = |kind: &str, channel: &str, message_id: &str, team_id: Option<&str>| {
        let (kind, channel) = (kind.to_owned(), channel.to_owned());
        ApprovalMessage {
            kind,
            channel,
            message_id: message_id.to_owned(),
            team_id: team_id.map(str::to_owned),
            is_direct: false,
        }
    };
    assert_eq!(
        request.messages,
        [
            sent("slack", "C12345", SLACK_MESSAGE, None),
            sent("teams", TEAMS_CONVERSATION, TEAMS_MESSAGE, None),
            sent(
                "mattermost",
                MATTERMOST_CHANNEL,
                MATTERMOST_MESSAGE,
                Some(MATTERMOST_TEAM)
            ),
        ]
    );

    engine
        .decide_approval(decision(&approval_id, FIRST, true))
        .await?;
    for shown in each_says(&asked, &request.messages, "Approved, waiting for 1 more").await? {
        assert!(buttons_of(&shown) >= 2, "{shown}");
    }
    engine
        .decide_approval(decision(&approval_id, SECOND, true))
        .await?;
    for shown in each_says(&asked, &request.messages, "✅ Approved").await? {
        assert_eq!(buttons_of(&shown), 0, "{shown}");
    }

    // Nobody decided in time, and somebody comes to the message after that.
    let mut late = ApprovalRecord {
        approval_id: "an-earlier-run:appr".to_owned(),
        created_at: Utc::now() - ChronoDuration::hours(2),
        expires_at: Utc::now() - ChronoDuration::hours(1),
        ..request
    };
    for message in &mut late.messages {
        message.message_id = "alateone12345678901234567".to_owned();
    }
    engine.approval_store.create(&late).await?;
    let found = engine.approval_asked_about(PROJECT, &late.approval_id);
    let status = found.await?.map(|request| request.status);
    assert_eq!(status, Some(ApprovalStatus::Expired));
    for shown in each_says(&asked, &late.messages, "Ran out of time").await? {
        assert_eq!(buttons_of(&shown), 0, "{shown}");
    }
    Ok(())
}

// A card is not posted again when the server may have taken it before its answer was given up on.
// What the run's log is told of it names neither the server nor the bot's token.
#[tokio::test]
async fn a_card_that_mattermost_may_have_taken_is_not_posted_again(
) -> Result<(), Box<dyn std::error::Error>> {
    let posts = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/api/v4/posts",
            post(|AxumState(posts): AxumState<Arc<AtomicUsize>>| async move {
                posts.fetch_add(1, Ordering::SeqCst);
                StatusCode::GATEWAY_TIMEOUT
            }),
        )
        .with_state(Arc::clone(&posts));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let answers = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;

    let card = json!({ "kind": "mattermost", "channel": "mmchan12345678901234567890" });
    let mut said = Vec::new();
    for base_url in [answers, format!("http://{closed}")] {
        let policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_owned())],
            ..SsrfPolicy::default()
        };
        let live = LiveIntegrationBackend::new()
            .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth { base_url }))
            .with_token_signing_key("test-workflow-approval-signing-key")
            .with_ssrf_policy(policy)
            .with_chat_first_wait(Duration::from_millis(1));
        let args = card.as_object().cloned().unwrap_or_default();
        let sent = live
            .execute_integration("request-approval-notify", PROJECT, &args)
            .await;
        said.push(sent.map_err(|err| err.to_string()));
    }
    assert_eq!(
        said,
        [
            Err("The Mattermost server could not answer just now. Check that it is running, then try again in a few minutes. Mattermost said: HTTP 504.".to_owned()),
            Err("Could not reach Mattermost (ECONNREFUSED).".to_owned()),
        ]
    );
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    Ok(())
}

#[derive(Debug)]
struct TeamsEmptyGraphTokenAuth {
    service_url: String,
}

#[async_trait]
impl WorkspaceAuthLoader for TeamsEmptyGraphTokenAuth {
    async fn load_auth_token(
        &self,
        _project_id: &str,
        _workspace_type: &str,
    ) -> Result<Option<String>, WorkflowError> {
        Ok(None)
    }

    async fn load_auth_record(
        &self,
        _project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthRecord>, WorkflowError> {
        if workspace_type != "MicrosoftTeams" {
            return Ok(None);
        }
        // Empty Graph authToken (simulating a Teams row with NULL/empty Graph token)
        // plus regional serviceUrl stored under installedTeams.
        Ok(Some(WorkspaceAuthRecord {
            auth_token: String::new(),
            workspace_project_id: None,
            misc_data: Some(json!({
                "teamId": "team-abc",
                "tenantId": "tenant-123",
                "installedTeams": {
                    "team-abc": { "serviceUrl": self.service_url }
                }
            })),
        }))
    }
}

/// Regression test for `A4-T6-06`: connected Microsoft Teams workflow steps must authenticate
/// with a Bot Framework OAuth2 token (`https://api.botframework.com/.default`), NOT the Graph
/// `authToken`, and must succeed even when the Teams connection's Graph `authToken` is empty.
#[tokio::test]
async fn teams_connected_workflow_step_acquires_bot_framework_token_with_empty_graph_token(
) -> Result<(), Box<dyn std::error::Error>> {
    #[derive(Default)]
    struct Captured {
        oauth_bodies: Vec<String>,
        bot_auth_headers: Vec<String>,
    }
    let captured = Arc::new(Mutex::new(Captured::default()));
    let router = Router::new()
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(
                |AxumState(state): AxumState<Arc<Mutex<Captured>>>, body: String| async move {
                    state.lock().oauth_bodies.push(body);
                    AxumJson(json!({
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "access_token": "bot-framework-bearer-token-xyz"
                    }))
                },
            ),
        )
        .route(
            "/v3/conversations/{conv_id}/activities",
            post(
                |AxumState(state): AxumState<Arc<Mutex<Captured>>>,
                 headers: HeaderMap,
                 AxumJson(_body): AxumJson<Value>| async move {
                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    state.lock().bot_auth_headers.push(auth);
                    AxumJson(json!({ "id": "act-bot-1" }))
                },
            ),
        )
        .with_state(Arc::clone(&captured));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(base_url.clone());

    let live = LiveIntegrationBackend::new()
        .with_teams_client(Arc::new(teams_client))
        .with_teams_app_credentials(
            "teams-app-id",
            "teams-app-secret",
            Some("bot-tenant-99".to_owned()),
        )
        .with_workspace_auth_loader(Arc::new(TeamsEmptyGraphTokenAuth {
            service_url: base_url.clone(),
        }));

    let mut args = serde_json::Map::new();
    args.insert(
        "channel-id".to_owned(),
        json!("19:ops-channel@thread.tacv2"),
    );
    args.insert("text".to_owned(), json!("Deploy finished cleanly."));

    let result = live
        .execute_integration("microsoft-teams-send-message-to-channel", PROJECT, &args)
        .await?;
    server_handle.abort();

    assert_eq!(result["delivered"], json!(true));
    assert_eq!(result["activityId"], json!("act-bot-1"));

    let guard = captured.lock();
    assert_eq!(
        guard.oauth_bodies.len(),
        1,
        "must exchange Bot Framework token via Entra ID"
    );
    assert!(
        guard.oauth_bodies[0].contains("scope=https%3A%2F%2Fapi.botframework.com%2F.default"),
        "OAuth token exchange must request Bot Framework scope, got: {}",
        guard.oauth_bodies[0]
    );
    assert_eq!(
        guard.bot_auth_headers,
        vec!["Bearer bot-framework-bearer-token-xyz".to_owned()],
        "Bot Connector request must use acquired Bot Framework bearer token"
    );
    Ok(())
}
