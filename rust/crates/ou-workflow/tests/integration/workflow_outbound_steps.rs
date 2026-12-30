//! The API, JavaScript and integration steps as the engine runs them: the
//! ports they go on from, the arguments they are given, and what of them
//! Node keeps out of a run's trace.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, State as AxumState};
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_markdown::{utf16_len, TRUNCATED_TEXT_NOTE};
use ou_notifications::slack::SlackClient;
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::{
    serialize_step_trace, ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    IntegrationBackend, LiveIntegrationBackend, RecordingIntegrationBackend, WorkflowDefinition,
    WorkflowEdge, WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowLogRecord, WorkflowNode,
    WorkflowRunAs, WorkflowStatus, WORKFLOW_LOG_REDACTED_VALUE,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use uuid::Uuid;

mod connected_chats;
mod long_messages;
mod message_settings;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every name is this machine.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// The method asked with, and whether a token came with it.
async fn echo(method: Method, headers: HeaderMap) -> Json<Value> {
    let token = headers
        .get("authorization")
        .is_some_and(|value| value == "Bearer s3cret-token");
    Json(json!({ "method": method.as_str(), "token": token }))
}

async fn item(Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "id": id }))
}

/// A local server, reached as `wf-api.test`; its address.
async fn serve() -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = Router::new()
        .route("/echo", any(echo))
        .route("/items/{id}", any(item));
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(format!("http://wf-api.test:{port}"))
}

fn node(id: &str, component_id: &str, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger: component_id == "manual",
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: Some(id.to_string()),
    }
}

fn edge(from: &str, port: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        source_node_id: from.to_string(),
        source_port_id: port.to_string(),
        target_node_id: to.to_string(),
    }
}

fn workflow(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> WorkflowDefinition {
    WorkflowDefinition {
        id: "wf-outbound".to_string(),
        project_id: "proj-1".to_string(),
        name: "Outbound steps".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph { nodes, edges },
    }
}

/// A run of the test's workflow.
fn started_by_hand() -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: "wf-outbound".to_string(),
        workflow_log_id: None,
        data: json!({}).into(),
        is_test_run: false,
        is_dry_run: false,
        call_chain: vec![],
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: None,
        caller_run_as: None,
        timeout_ms: None,
        fail_on_unresolved_references: false,
        record_trigger_chain: Vec::new(),
    }
}

#[tokio::test]
async fn outbound_steps_go_on_from_nodes_ports_and_keep_its_secrets_out_of_the_trace() -> TestResult
{
    let base = serve().await?;
    let echo_url = format!("{base}/echo");
    let steps = [
        ("t", "manual", json!({}), "success"),
        (
            "get",
            "api-get",
            json!({ "url": echo_url, "request-headers": { "Authorization": "Bearer s3cret-token" } }),
            "success",
        ),
        (
            "by-id",
            "api-get-by-id",
            json!({ "url": format!("{base}/items/{{id}}"), "id": "id-42" }),
            "success",
        ),
        (
            "post",
            "api-post",
            json!({ "url": echo_url, "request-body": "{\"a\": 1}" }),
            "success",
        ),
        ("put", "api-put", json!({ "url": echo_url }), "success"),
        ("patch", "api-patch", json!({ "url": echo_url }), "success"),
        (
            "delete",
            "api-delete",
            json!({ "url": echo_url }),
            "success",
        ),
        (
            "js",
            "javascript",
            json!({ "code": "return args.n * 2;", "arguments": { "n": 21 } }),
            "success",
        ),
        (
            "chk",
            "javascript-check",
            // A value on its own in a JSON argument is the value itself (the
            // number 42); in a string literal it would be the text "42", as in
            // Node's JSONValueSlots.
            json!({
                "code": "return { proceed: args.n === 42, reason: 'n is 42' };",
                "arguments": "{ \"n\": {{local.components.js.returnValues.returnValue}} }"
            }),
            "yes",
        ),
        (
            "runbook",
            "runbook-run",
            json!({ "runbookId": "rb-1", "inputs": "{\"a\": 1}" }),
            "out",
        ),
        (
            "email",
            "send-email",
            json!({ "to": "a@example.com", "smtp-password": "smtp-pass-1" }),
            "success",
        ),
        (
            "irc",
            "irc-send-message-to-channel",
            json!({ "channel-key": "key-1", "server-password": "server-pass-1", "sasl-password": "sasl-pass-1" }),
            "success",
        ),
        (
            "zabbix",
            "zabbix-update-problem",
            json!({ "event-id": "1", "api-token": "zbx-token-1" }),
            "success",
        ),
        (
            "ai",
            "ai-generate-text",
            json!({
                "system-prompt": "system-1",
                "prompt": "prompt-1",
                "context": "{\"incident\": \"inc-1\"}",
                "output-schema": "{\"type\": \"object\"}"
            }),
            "success",
        ),
        (
            "files",
            "get-attachments-from-record",
            json!({ "recordType": "Incident", "recordId": "inc-1" }),
            "success",
        ),
        (
            "other",
            "incident-from-another-tool",
            json!({ "custom-fields": "{\"team\": \"core\"}" }),
            "success",
        ),
    ];
    let nodes = steps
        .iter()
        .map(|(id, component_id, args, _)| node(id, component_id, args.clone()))
        .collect();
    let edges = steps
        .iter()
        .zip(steps.iter().skip(1))
        .map(|((from, _, _, port), (to, _, _, _))| edge(from, port, to))
        .collect();

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let backend = Arc::new(RecordingIntegrationBackend::default());
    backend.set_response(
        "runbook-run",
        json!({ "runbookExecutionId": "ex-1", "status": "Scheduled" }),
    );
    backend.set_response(
        "ai-generate-text",
        json!({ "response": "the answer", "structured-output": { "k": "v" } }),
    );
    backend.set_response(
        "get-attachments-from-record",
        json!({ "files": [{ "name": "a.txt" }], "count": 1 }),
    );
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("wf-api.test".to_string())],
        ..SsrfPolicy::default()
    };
    engine.dns_lookup = Arc::new(Loopback);
    engine.integration_backend = Arc::clone(&backend) as _;
    store.upsert_workflow(workflow(nodes, edges));

    let run = engine.execute(started_by_hand()).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);

    let ports: Vec<_> = run
        .step_trace
        .iter()
        .map(|step| (step.node_id.as_str(), step.execute_port.as_str()))
        .collect();
    let expected: Vec<_> = steps.iter().map(|(id, _, _, port)| (*id, *port)).collect();
    assert_eq!(ports, expected);

    let trace: BTreeMap<&str, (Value, Value)> = run
        .step_trace
        .iter()
        .map(|step| {
            let returned = step.return_values.clone().into();
            let given = step.arguments.clone().into();
            (step.node_id.as_str(), (given, returned))
        })
        .collect();
    let answer = |id: &str| {
        trace
            .get(id)
            .map(|(_, values)| values["response-body"].clone())
    };
    assert_eq!(
        ["get", "by-id", "post", "put", "patch", "delete"].map(answer),
        [
            Some(json!({ "method": "GET", "token": true })),
            Some(json!({ "id": "id-42" })),
            Some(json!({ "method": "POST", "token": false })),
            Some(json!({ "method": "PUT", "token": false })),
            Some(json!({ "method": "PATCH", "token": false })),
            Some(json!({ "method": "DELETE", "token": false })),
        ]
    );
    assert_eq!(
        trace.get("chk").map(|(_, values)| values.clone()),
        Some(
            json!({ "returnValue": { "proceed": true, "reason": "n is 42" }, "reason": "n is 42" })
        )
    );

    // What Node marks secret is not in the trace: arguments, and answers.
    let redacted = json!(WORKFLOW_LOG_REDACTED_VALUE);
    let hidden = [
        ("get", "arguments", "request-headers"),
        ("email", "arguments", "smtp-password"),
        ("irc", "arguments", "channel-key"),
        ("irc", "arguments", "server-password"),
        ("irc", "arguments", "sasl-password"),
        ("zabbix", "arguments", "api-token"),
        ("ai", "arguments", "system-prompt"),
        ("ai", "arguments", "prompt"),
        ("ai", "arguments", "context"),
        ("ai", "returnValues", "response"),
        ("ai", "returnValues", "structured-output"),
        ("files", "returnValues", "files"),
    ];
    let seen: Vec<_> = hidden
        .iter()
        .map(|(id, part, key)| {
            let value = trace.get(id).map(|(args, values)| {
                if *part == "arguments" {
                    args[key].clone()
                } else {
                    values[key].clone()
                }
            });
            (*id, *key, value)
        })
        .collect();
    let expected: Vec<_> = hidden
        .iter()
        .map(|(id, _, key)| (*id, *key, Some(redacted.clone())))
        .collect();
    assert_eq!(seen, expected);

    // JSON arguments reach the backend read as JSON, as Node's steps get them.
    let given: BTreeMap<String, Value> = backend
        .recorded_calls()
        .into_iter()
        .map(|(component_id, _, args)| (component_id, args))
        .collect();
    let read = [
        ("runbook-run", "inputs", json!({ "a": 1 })),
        (
            "ai-generate-text",
            "context",
            json!({ "incident": "inc-1" }),
        ),
        (
            "ai-generate-text",
            "output-schema",
            json!({ "type": "object" }),
        ),
        (
            "incident-from-another-tool",
            "custom-fields",
            json!({ "team": "core" }),
        ),
    ];
    let seen: Vec<_> = read
        .iter()
        .map(|(component_id, key, _)| {
            (
                *component_id,
                *key,
                given.get(*component_id).map(|args| args[key].clone()),
            )
        })
        .collect();
    let expected: Vec<_> = read
        .iter()
        .map(|(component_id, key, value)| (*component_id, *key, Some(value.clone())))
        .collect();
    assert_eq!(seen, expected);
    Ok(())
}

/// What a run's page shows of it: its log and its steps.
fn kept_of(run: &WorkflowLogRecord) -> String {
    format!("{}\n{}", run.logs, serialize_step_trace(run))
}

/// The run of a workflow whose step `chat` posts to a chat tool's webhook, on the live backend.
/// Its Error output goes on to the step `after`, which logs the error.
async fn run_chat_step(
    component_id: &str,
    webhook_url: &str,
) -> Result<WorkflowLogRecord, WorkflowError> {
    run_chat_step_within(None, component_id, webhook_url).await
}

/// The same, of a run that may take `timeout_ms`.
async fn run_chat_step_within(
    timeout_ms: Option<u64>,
    component_id: &str,
    webhook_url: &str,
) -> Result<WorkflowLogRecord, WorkflowError> {
    let args = json!({ "webhook-url": webhook_url, "text": "Deploy finished" });
    run_step_on(on_this_machine(), timeout_ms, component_id, args).await
}

/// The live backend, for chat tools of a test's own at `wf-api.test`.
fn on_this_machine() -> LiveIntegrationBackend {
    let policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("wf-api.test".to_string())],
        ..SsrfPolicy::default()
    };
    LiveIntegrationBackend::new()
        .with_ssrf_policy(policy)
        .with_dns_lookup(Arc::new(Loopback))
        .with_enforce_provider_hosts(false)
        .with_chat_first_wait(Duration::from_millis(1))
}

/// The same, of a step with the settings `args`, on `backend`.
async fn run_step_on(
    backend: LiveIntegrationBackend,
    timeout_ms: Option<u64>,
    component_id: &str,
    args: Value,
) -> Result<WorkflowLogRecord, WorkflowError> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, queue as _);
    engine.integration_backend = Arc::new(backend);
    store.upsert_workflow(workflow(
        vec![
            node("t", "manual", json!({})),
            node("chat", component_id, args),
            node(
                "after",
                "log",
                json!({ "value": "{{local.components.chat.returnValues.error}}" }),
            ),
        ],
        vec![edge("t", "success", "chat"), edge("chat", "error", "after")],
    ));
    engine
        .execute(ExecuteWorkflowRequest {
            timeout_ms,
            ..started_by_hand()
        })
        .await
}

// A chat tool's webhook URL is a credential: whoever has it can post to the channel. Whatever
// becomes of a message, the run keeps nothing of it, nor of a web page that something in between
// answered with.
#[tokio::test]
async fn nothing_a_run_keeps_holds_a_chat_webhooks_url() -> TestResult {
    let hook = "abcdefghij0123456789abcdef";
    let page = |uri: Uri| async move {
        let page = format!("<html>nginx INTERNAL-DETAIL {uri}</html>");
        (StatusCode::BAD_GATEWAY, page)
    };
    let echo = |uri: Uri| async move { (StatusCode::NOT_FOUND, format!("Cannot POST {uri}")) };
    let app = Router::new()
        .route("/hooks/{id}", post(|| async { "ok" }))
        .route("/page/hooks/{id}", post(page))
        .route("/echo/hooks/{id}", post(echo));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://wf-api.test:{}", listener.local_addr()?.port());
    tokio::spawn(axum::serve(listener, app).into_future());
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();

    let took = format!("{base}/hooks/{hook}");
    let failing = [
        format!("{base}/page/hooks/{hook}"),
        format!("{base}/echo/hooks/{hook}"),
        format!("http://wf-api.test:{closed}/hooks/{hook}"),
        format!("http://10.0.0.1/hooks/{hook}"),
    ];
    let private = "points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    let of_other = |system: &str| {
        [
            format!("{system} returned HTTP 502 and did not say why. Check the step's webhook URL and the message, then run the workflow again."),
            format!("{system} returned HTTP 404: Cannot POST [webhook URL]"),
            format!("Could not reach {system} (ECONNREFUSED)."),
            format!("{system} Webhook URL {private}"),
        ]
    };
    let steps = [
        (
            "mattermost-send-message-to-channel",
            json!({}),
            [
                "Mattermost did not take the message: the server answered HTTP 502 Bad Gateway.".to_string(),
                "Mattermost did not take the message: the server answered HTTP 404 Not Found, and not as Mattermost answers. Check that Mattermost Incoming Webhook URL is the webhook's URL, as Mattermost shows it.".to_string(),
                "The Mattermost server refused the connection. Check the server and port in Mattermost Incoming Webhook URL.".to_string(),
                format!("Mattermost Incoming Webhook URL {private}"),
            ],
        ),
        (
            "slack-send-message-to-channel",
            json!({ "delivered": true, "statusCode": 200 }),
            of_other("Slack"),
        ),
        (
            "discord-send-message-to-channel",
            json!({ "delivered": true, "statusCode": 200 }),
            of_other("Discord"),
        ),
        (
            "microsoft-teams-send-message-to-channel",
            json!({ "delivered": true, "statusCode": 200 }),
            of_other("Microsoft Teams"),
        ),
    ];
    for (component_id, answer, errors) in steps {
        let outcomes = std::iter::once((&took, "success", answer)).chain(
            failing
                .iter()
                .zip(errors)
                .map(|(url, error)| (url, "error", json!({ "error": error }))),
        );
        for (url, port, values) in outcomes {
            let run = run_chat_step(component_id, url).await?;
            let step = run
                .step_trace
                .iter()
                .find(|step| step.node_id == "chat")
                .ok_or("the chat step is not in the trace")?;
            assert_eq!(step.execute_port, port);
            assert_eq!(step.return_values, values);
            let kept = kept_of(&run);
            assert!(!kept.contains(hook), "{kept}");
            assert!(!kept.contains("INTERNAL-DETAIL"), "{kept}");
        }
    }
    Ok(())
}

/// What a chat tool's webhook answers instead of taking a message: its status, how many seconds it
/// asks to be left alone for, and its words.
type NotTaken = (StatusCode, Option<&'static str>, &'static str);

/// A chat tool's webhook that takes messages once it gave its `answers`.
struct Webhook {
    answers: VecDeque<NotTaken>,
    asked_at: Vec<Instant>,
    taken: Vec<Value>,
}

impl Webhook {
    /// Its URL, and what becomes of it.
    async fn answering(answers: &[NotTaken]) -> std::io::Result<(String, Arc<Mutex<Self>>)> {
        let webhook = Arc::new(Mutex::new(Self {
            answers: answers.iter().copied().collect(),
            asked_at: Vec::new(),
            taken: Vec::new(),
        }));
        let app = Router::new()
            .route("/hook", post(Self::answer))
            .with_state(Arc::clone(&webhook));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://wf-api.test:{}/hook", listener.local_addr()?.port());
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((url, webhook))
    }

    async fn answer(
        AxumState(webhook): AxumState<Arc<Mutex<Self>>>,
        Json(message): Json<Value>,
    ) -> Response {
        let mut webhook = webhook.lock();
        webhook.asked_at.push(Instant::now());
        let Some((status, wait, words)) = webhook.answers.pop_front() else {
            webhook.taken.push(message);
            return "ok".into_response();
        };
        let mut answer = (status, words).into_response();
        if let Some(wait) = wait {
            let wait = HeaderValue::from_static(wait);
            answer.headers_mut().insert(RETRY_AFTER, wait);
        }
        answer
    }
}

const SLACK_STEP: &str = "slack-send-message-to-channel";
const BUSY: NotTaken = (StatusCode::SERVICE_UNAVAILABLE, None, "");

/// The step `chat` of a run: the output it left by, and its error.
fn chat_step_of(run: &WorkflowLogRecord) -> Option<(String, Value)> {
    let step = run.step_trace.iter().find(|step| step.node_id == "chat")?;
    let error = step.return_values.get("error").cloned();
    let error = error.map(Value::from).unwrap_or_default();
    Some((step.execute_port.clone(), error))
}

// Slack restarts, or counts too many messages in a minute: the message is sent again, up to three
// times, and no sooner than Slack asks for. What Slack refuses for good is sent once.
#[tokio::test]
async fn a_message_that_slack_cannot_take_for_the_moment_is_sent_again() -> TestResult {
    let asks_to_wait = (StatusCode::SERVICE_UNAVAILABLE, Some("1"), "");
    let (url, slack) = Webhook::answering(&[BUSY, asks_to_wait]).await?;
    let run = run_chat_step(SLACK_STEP, &url).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    {
        let slack = slack.lock();
        let text = json!({ "type": "mrkdwn", "text": "Deploy finished" });
        let message = json!({ "blocks": [{ "type": "section", "text": text }] });
        assert_eq!(slack.taken, [message]);
        let [_, second, third] = slack.asked_at[..] else {
            return Err(format!("Slack was asked {} times", slack.asked_at.len()).into());
        };
        assert!(third - second >= Duration::from_secs(1));
    }

    let too_many = (StatusCode::TOO_MANY_REQUESTS, None, "rate_limited");
    let gone = (StatusCode::NOT_FOUND, None, "no_service");
    for (answers, asked, error) in [
        (
            &[BUSY, BUSY, BUSY, too_many][..],
            4,
            "Slack returned HTTP 429: rate_limited",
        ),
        (&[gone][..], 1, "Slack returned HTTP 404: no_service"),
    ] {
        let (url, slack) = Webhook::answering(answers).await?;
        let run = run_chat_step(SLACK_STEP, &url).await?;
        let left = ("error".to_string(), json!(error));
        assert_eq!(chat_step_of(&run), Some(left));
        let slack = slack.lock();
        assert_eq!((slack.asked_at.len(), slack.taken.len()), (asked, 0));
    }
    Ok(())
}

// Discord takes five messages of a webhook in two seconds, and asks to wait before the next: in an
// alert storm none is lost.
#[tokio::test]
async fn a_message_to_discord_or_teams_waits_when_it_is_asked_to() -> TestResult {
    let port_of = |run: &WorkflowLogRecord| chat_step_of(run).map(|(port, _)| port);
    let too_many = (StatusCode::TOO_MANY_REQUESTS, Some("1"), "");
    let gone = (StatusCode::NOT_FOUND, None, "");
    for step in [
        "discord-send-message-to-channel",
        "microsoft-teams-send-message-to-channel",
    ] {
        let (url, tool) = Webhook::answering(&[too_many, BUSY]).await?;
        let run = run_chat_step(step, &url).await?;
        assert_eq!(port_of(&run).as_deref(), Some("success"), "{}", run.logs);
        {
            let tool = tool.lock();
            assert_eq!(tool.taken.len(), 1, "{step}");
            let [first, second, _] = tool.asked_at[..] else {
                return Err(format!("{step} asked {} times", tool.asked_at.len()).into());
            };
            assert!(second - first >= Duration::from_secs(1), "{step}");
        }

        let (url, tool) = Webhook::answering(&[gone]).await?;
        let run = run_chat_step(step, &url).await?;
        assert_eq!(port_of(&run).as_deref(), Some("error"), "{}", run.logs);
        let tool = tool.lock();
        assert_eq!((tool.asked_at.len(), tool.taken.len()), (1, 0), "{step}");
    }
    Ok(())
}

// Discord takes at most 2,000 characters in a message.
#[tokio::test]
async fn a_long_message_to_discord_is_cut_to_what_discord_takes() -> TestResult {
    let (url, discord) = Webhook::answering(&[]).await?;
    let args = json!({ "webhook-url": url, "text": "word ".repeat(1_000) });
    let step = "discord-send-message-to-channel";
    let run = run_step_on(on_this_machine(), None, step, args).await?;
    let port = chat_step_of(&run).map(|(port, _)| port);
    assert_eq!(port.as_deref(), Some("success"), "{}", run.logs);
    let discord = discord.lock();
    let [message] = &discord.taken[..] else {
        return Err(format!("{} messages", discord.taken.len()).into());
    };
    let content = message["content"].as_str().unwrap_or_default();
    assert!(content.starts_with("word word "), "{content}");
    assert!(content.ends_with(TRUNCATED_TEXT_NOTE), "{content}");
    assert!((1_900..=2_000).contains(&utf16_len(content)), "{content}");
    Ok(())
}

// A run ends when its time is over, and what follows the step's Error output never runs then.
#[tokio::test]
async fn a_slack_message_is_not_sent_again_when_the_run_has_no_time_for_it() -> TestResult {
    let asks_for_a_minute = (StatusCode::SERVICE_UNAVAILABLE, Some("60"), "");
    for (timeout_ms, answer, asked) in [
        (60_000, BUSY, 4),
        (60_000, asks_for_a_minute, 1),
        (10_000, BUSY, 1),
    ] {
        let (url, slack) = Webhook::answering(&[answer; 4]).await?;
        let run = run_chat_step_within(Some(timeout_ms), SLACK_STEP, &url).await?;
        let error = "Slack returned HTTP 503 and did not say why. Check the step's webhook URL and the message, then run the workflow again.";
        let left = ("error".to_string(), json!(error));
        assert_eq!(chat_step_of(&run), Some(left));
        assert_eq!(
            slack.lock().asked_at.len(),
            asked,
            "{timeout_ms} {answer:?}"
        );
        assert!(run.step_trace.iter().any(|step| step.node_id == "after"));
    }
    Ok(())
}

// A webhook URL that is not Mattermost's can never work: it stops the run rather than taking the
// step's Error output, and the log does not quote it.
#[tokio::test]
async fn a_url_that_is_no_mattermost_webhooks_stops_the_run() -> TestResult {
    let hook = "abcdefghij0123456789abcdef";
    let url = format!("http://wf-api.test/hooks/{hook}?channel=ops");
    let run = run_chat_step("mattermost-send-message-to-channel", &url).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Error, "{}", run.logs);
    assert!(run.step_trace.iter().all(|step| step.node_id != "after"));
    assert!(run.logs.contains("Mattermost Incoming Webhook URL ends with the webhook's ID: nothing goes after it, no ? and no #."), "{}", run.logs);
    assert!(!kept_of(&run).contains(hook));
    Ok(())
}

/// A Slack that holds to its rules: it finds a channel by its id only, its bot sees the private
/// channels it is in, joins public ones, and posts where it is.
#[derive(Default)]
struct FakeSlack {
    /// A channel's id, its name, its workspace, and whether it is private.
    channels: Vec<(&'static str, &'static str, &'static str, bool)>,
    /// The channels the bot is in.
    is_in: BTreeSet<String>,
    /// What a workspace answers instead of its channels.
    refuses: Option<(&'static str, &'static str)>,
    /// Each page of channels asked for, by its workspace.
    listed: Vec<String>,
    /// The messages posted.
    posted: Vec<Value>,
    /// What it answers instead of taking a picture.
    refuses_pictures: Option<&'static str>,
    /// Whether it refuses a message that shows one.
    shows_no_pictures: bool,
    /// The pictures it was given, by the file of each.
    pictures: BTreeMap<String, Bytes>,
}

type SharedSlack = Arc<Mutex<FakeSlack>>;

const SLACK_TOKEN: &str = "xoxb-0123456789-saved";

async fn slack_api(
    AxumState(slack): AxumState<SharedSlack>,
    Path(method): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Json<Value> {
    let refusal = |code: &str| Json(json!({ "ok": false, "error": code }));
    let token = headers.get("authorization").map(|value| value.as_bytes());
    if token != Some(format!("Bearer {SLACK_TOKEN}").as_bytes()) {
        return refusal("invalid_auth");
    }
    let mut slack = slack.lock();
    if method == "conversations.list" {
        let form: BTreeMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        let workspace = form.get("team_id").cloned().unwrap_or_default();
        slack.listed.push(workspace.clone());
        if let Some((_, code)) = slack.refuses.filter(|(refuses, _)| *refuses == workspace) {
            return refusal(code);
        }
        let at: usize = form
            .get("cursor")
            .and_then(|cursor| cursor.parse().ok())
            .unwrap_or_default();
        let seen: Vec<Value> = slack
            .channels
            .iter()
            .filter(|(id, _, team, is_private)| {
                (workspace.is_empty() || *team == workspace)
                    && (!is_private || slack.is_in.contains(*id))
            })
            .map(|(id, name, _, is_private)| {
                json!({ "id": id, "name": name, "is_private": is_private })
            })
            .collect();
        let next = if at + 2 < seen.len() {
            (at + 2).to_string()
        } else {
            String::new()
        };
        let page: Vec<Value> = seen.into_iter().skip(at).take(2).collect();
        return Json(json!({
            "ok": true, "channels": page, "response_metadata": { "next_cursor": next }
        }));
    }
    if method.starts_with("files.") {
        if let Some(code) = slack.refuses_pictures {
            return refusal(code);
        }
        let host = headers.get("host").and_then(|host| host.to_str().ok());
        return Json(json!({
            "ok": true,
            "file_id": "F0LOGIN001",
            "upload_url": format!("http://{}/upload/F0LOGIN001", host.unwrap_or_default()),
        }));
    }
    let body: Value = serde_json::from_str(&body).unwrap_or_default();
    let id = body["channel"].as_str().unwrap_or_default().to_string();
    let is_in = slack.is_in.contains(&id);
    let channel = slack.channels.iter().find(|channel| channel.0 == id);
    match (method.as_str(), channel.map(|channel| channel.3)) {
        (_, None) => refusal("channel_not_found"),
        (_, Some(true)) if !is_in => refusal("channel_not_found"),
        ("conversations.join", _) => {
            slack.is_in.insert(id);
            Json(json!({ "ok": true }))
        }
        ("chat.postMessage", _) if !is_in => refusal("not_in_channel"),
        ("chat.postMessage", _)
            if slack.shows_no_pictures && body["blocks"].to_string().contains("slack_file") =>
        {
            refusal("invalid_blocks")
        }
        ("chat.postMessage", _) => {
            slack.posted.push(body);
            let ts = format!("1700000001.{:04}", slack.posted.len());
            Json(json!({ "ok": true, "ts": ts, "channel": id }))
        }
        _ => refusal("unknown_method"),
    }
}

/// Where Slack takes the data of a picture.
async fn slack_upload(
    AxumState(slack): AxumState<SharedSlack>,
    Path(file): Path<String>,
    picture: Bytes,
) {
    slack.lock().pictures.insert(file, picture);
}

/// A project connected to `slack`, with what its connection keeps, and the live backend.
async fn connected_to(
    slack: &SharedSlack,
    pool: &PgPool,
    misc_data: &Value,
) -> Result<(String, LiveIntegrationBackend), Box<dyn std::error::Error>> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', $1::text)"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
             (_id, version, "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES (gen_random_uuid(), 1, $1, 'Slack', 'T1', $2, $3)"#,
    )
    .bind(project)
    .bind(SLACK_TOKEN)
    .bind(misc_data)
    .execute(pool)
    .await?;
    let app = Router::new()
        .route("/api/{method}", post(slack_api))
        .route("/upload/{file}", post(slack_upload))
        .with_state(Arc::clone(slack));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let api = format!("http://{}/api", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    let backend = LiveIntegrationBackend::new()
        .with_slack_client(Arc::new(SlackClient::new(api, false)))
        .with_pg_workspace_auth(pool.clone());
    Ok((project.to_string(), backend))
}

/// Posts "Deploy finished" with the Slack step: the channel it was posted in, or the error.
async fn post_to(backend: &LiveIntegrationBackend, project: &str, channel: &str) -> String {
    post_text_to(backend, project, channel, "Deploy finished").await
}

async fn post_text_to(
    backend: &LiveIntegrationBackend,
    project: &str,
    channel: &str,
    text: &str,
) -> String {
    let args = json!({ "channel-name": channel, "text": text });
    let args = args.as_object().cloned().unwrap_or_default();
    match backend
        .execute_integration("slack-send-message-to-channel", project, &args)
        .await
    {
        Ok(posted) => posted["channel"].as_str().unwrap_or_default().to_string(),
        Err(error) => error.to_string(),
    }
}

/// The channels the project's connection keeps: each one's id and workspace, by its name.
async fn kept_channels(
    pool: &PgPool,
    project: &str,
) -> Result<BTreeMap<String, (String, String)>, Box<dyn std::error::Error>> {
    let kept: Value = sqlx::query_scalar(
        r#"SELECT "miscData" -> 'channelCache' FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1::uuid"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let text = |channel: &Value, key: &str| channel[key].as_str().unwrap_or_default().to_string();
    Ok(kept
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, channel)| {
            let kept = (text(channel, "id"), text(channel, "teamId"));
            (name.clone(), kept)
        })
        .collect())
}

fn kept_as(channels: &[(&str, &str, &str)]) -> BTreeMap<String, (String, String)> {
    channels
        .iter()
        .map(|(name, id, team)| (name.to_string(), (id.to_string(), team.to_string())))
        .collect()
}

// Slack finds a channel by its id only, and takes no message from a bot that is not in it. A
// name - in any case, with or without its "#", and one that could be an id if it were in
// capitals - is looked for in Slack's list once, and the channel is joined when it is public.
#[tokio::test]
async fn a_slack_message_goes_to_the_channel_its_step_names() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
        channels: vec![
            ("C0GENERAL1", "general", "T1", false),
            ("C0RANDOM01", "random", "T1", false),
            ("C0DEPLOYS1", "deployments", "T1", false),
            ("G0SECURE01", "security", "T1", true),
            ("G0BOARD001", "board", "T1", true),
        ],
        is_in: BTreeSet::from(["G0SECURE01".to_string()]),
        ..FakeSlack::default()
    }));
    let misc_data = json!({ "botUserId": "U0BOT", "teamName": "Acme" });
    let (project, backend) = connected_to(&slack, &pool, &misc_data).await?;

    let not_found = "The Slack channel #board was not found. If it is a private channel, invite OneUptime's bot to it in Slack.";
    let no_such_id = "The Slack channel was not found. If it is private, invite OneUptime's bot to it in Slack. If it was deleted, pick another channel. Slack said: channel_not_found.";
    // The channel as it is typed, where the message went, and the pages of channels read for it.
    for (typed, went_to, pages) in [
        ("#Deployments", "C0DEPLOYS1", 2),
        ("deployments", "C0DEPLOYS1", 0),
        ("#random", "C0RANDOM01", 0),
        ("security", "G0SECURE01", 2),
        ("C0GENERAL1", "C0GENERAL1", 0),
        ("#C0GENERAL1", "C0GENERAL1", 0),
        ("board", not_found, 2),
        ("C0GONE0001", no_such_id, 0),
        ("##", "Connected Slack Channel cannot be empty.", 0),
    ] {
        slack.lock().listed.clear();
        assert_eq!(post_to(&backend, &project, typed).await, went_to, "{typed}");
        assert_eq!(slack.lock().listed.len(), pages, "{typed}");
    }
    let posted: Vec<Value> = slack
        .lock()
        .posted
        .iter()
        .map(|it| it["text"].clone())
        .collect();
    assert_eq!(posted, vec![json!("Deploy finished"); 6]);
    assert!(!slack.lock().is_in.contains("G0BOARD001"));

    assert_eq!(
        kept_channels(&pool, &project).await?,
        kept_as(&[
            ("deployments", "C0DEPLOYS1", ""),
            ("general", "C0GENERAL1", ""),
            ("random", "C0RANDOM01", ""),
            ("security", "G0SECURE01", ""),
        ])
    );
    let bot: String = sqlx::query_scalar(
        r#"SELECT "miscData" ->> 'botUserId' FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(bot, "U0BOT");
    Ok(())
}

// A channel that was deleted and made again is found again; one that is gone is said not to be there.
#[tokio::test]
async fn a_slack_channel_that_was_made_again_is_found_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
        channels: vec![("C0DEPLOYS1", "deployments", "T1", false)],
        ..FakeSlack::default()
    }));
    let (project, backend) = connected_to(&slack, &pool, &json!({})).await?;
    assert_eq!(
        post_to(&backend, &project, "deployments").await,
        "C0DEPLOYS1"
    );

    slack.lock().channels = vec![("C0DEPLOYS2", "deployments", "T1", false)];
    assert_eq!(
        post_to(&backend, &project, "deployments").await,
        "C0DEPLOYS2"
    );
    assert_eq!(slack.lock().listed.len(), 2);
    assert_eq!(
        kept_channels(&pool, &project).await?,
        kept_as(&[("deployments", "C0DEPLOYS2", "")])
    );

    slack.lock().channels.clear();
    assert_eq!(
        post_to(&backend, &project, "deployments").await,
        "The Slack channel #deployments was not found. If it is a private channel, invite OneUptime's bot to it in Slack."
    );
    assert!(kept_channels(&pool, &project).await?.is_empty());
    Ok(())
}

// An approver who is told nowhere cannot approve: an approval's card finds its channel, and joins
// it, as a message does.
#[tokio::test]
async fn an_approvals_card_goes_to_the_slack_channel_its_step_names() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
        channels: vec![("C0APPROVE1", "critical", "T1", false)],
        ..FakeSlack::default()
    }));
    let (project, backend) = connected_to(&slack, &pool, &json!({ "botUserId": "U0BOT" })).await?;
    let mut answers = Vec::new();
    for channel in ["#critical", "#elsewhere"] {
        let args = json!({
            "kind": "slack", "channel": channel, "approvalId": "appr-1", "title": "Deploy v2"
        });
        let args = args.as_object().cloned().unwrap_or_default();
        let answer = backend
            .execute_integration("request-approval-notify", &project, &args)
            .await;
        answers.push(match answer {
            Ok(posted) => posted["channel"].as_str().unwrap_or_default().to_string(),
            Err(error) => error.to_string(),
        });
    }
    assert_eq!(answers, ["C0APPROVE1", "The Slack channel #elsewhere was not found. If it is a private channel, invite OneUptime's bot to it in Slack."]);
    let posted = slack.lock().posted.clone();
    assert_eq!(posted.len(), 1);
    assert!(posted[0]["blocks"].to_string().contains("Deploy v2"));
    Ok(())
}

// OneUptime installed for a whole Slack organization looks in its default workspace, then in the
// others it was added to, past one that does not answer. Two workspaces can each have a channel
// of one name: the default workspace's stays the one kept.
#[tokio::test]
async fn a_slack_organizations_channel_is_looked_for_in_each_of_its_workspaces() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
        channels: vec![
            ("C0GENERAL1", "general", "T1", false),
            ("C0GENERAL2", "general", "T2", false),
            ("C0ONCALL02", "on-call", "T2", false),
        ],
        refuses: Some(("T1", "team_access_not_granted")),
        ..FakeSlack::default()
    }));
    let misc_data = json!({
        "isEnterpriseInstall": true,
        "workspaces": [{ "id": "T2", "name": "Alpha" }, { "id": "T1", "name": "Main" }],
        "defaultWorkspaceId": "T1",
        "workspacesReadAt": Utc::now(),
        "channelCache": { "general": { "id": "C0GENERAL1", "name": "general", "teamId": "T1" } },
    });
    let (project, backend) = connected_to(&slack, &pool, &misc_data).await?;
    let went_to = (
        post_to(&backend, &project, "#on-call").await,
        post_to(&backend, &project, "#general").await,
    );
    assert_eq!(
        went_to,
        ("C0ONCALL02".to_string(), "C0GENERAL1".to_string())
    );
    assert_eq!(slack.lock().listed, ["T1", "T2"]);
    assert_eq!(
        kept_channels(&pool, &project).await?,
        kept_as(&[
            ("general", "C0GENERAL1", "T1"),
            ("on-call", "C0ONCALL02", "T2"),
        ])
    );
    Ok(())
}

// What Slack refuses is said in OneUptime's words with Slack's code, and never with the token.
#[tokio::test]
async fn a_slack_that_refuses_is_quoted_by_its_code_alone() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
        refuses: Some(("", "token_revoked")),
        ..FakeSlack::default()
    }));
    let (project, backend) = connected_to(&slack, &pool, &json!({})).await?;
    assert_eq!(
        post_to(&backend, &project, "#ops").await,
        "OneUptime's connection to Slack no longer works. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack. Slack said: token_revoked."
    );
    let elsewhere = Uuid::new_v4().to_string();
    assert_eq!(
        post_to(&backend, &elsewhere, "#ops").await,
        "Slack is not connected for this project. Connect Slack in Project Settings, or provide a Slack Incoming Webhook URL."
    );
    Ok(())
}

// A step that sends an incident's description to Slack shows the screenshot in it, where it is in
// the description. When Slack does not take the screenshot or does not show it, its name is there.
#[tokio::test]
async fn a_screenshot_in_a_slack_message_is_shown_in_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let screenshot = b"\x89PNG\r\n\x1a\nthe login page";
    let text = format!(
        "Nobody can log in.\n\n![Login page](data:image/png;base64,{})\n\nSince 14:02.",
        STANDARD.encode(screenshot)
    );
    let section =
        |text: &str| json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } });
    let shown = json!({
        "type": "image",
        "slack_file": { "id": "F0LOGIN001" },
        "alt_text": "Login page",
        "title": { "type": "plain_text", "text": "Login page" }
    });
    for (refuses_pictures, shows_no_pictures, expected) in [
        (None, false, shown),
        (Some("missing_scope"), false, section("Login page")),
        (None, true, section("Login page")),
    ] {
        let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
            channels: vec![("C0DEPLOYS1", "deployments", "T1", false)],
            refuses_pictures,
            shows_no_pictures,
            ..FakeSlack::default()
        }));
        let (project, backend) = connected_to(&slack, &pool, &json!({})).await?;
        let sent_to = post_text_to(&backend, &project, "#deployments", &text).await;
        assert_eq!(sent_to, "C0DEPLOYS1");
        let slack = slack.lock();
        let [posted] = &slack.posted[..] else {
            return Err(format!("{} messages were posted", slack.posted.len()).into());
        };
        assert_eq!(
            posted["blocks"],
            json!([
                section("Nobody can log in."),
                expected,
                section("Since 14:02.")
            ])
        );
        assert_eq!(
            posted["text"],
            "Nobody can log in.\n\nLogin page\n\nSince 14:02."
        );
        let pictures: Vec<&[u8]> = slack
            .pictures
            .values()
            .map(|picture| &picture[..])
            .collect();
        let given = refuses_pictures.is_none().then_some(&screenshot[..]);
        assert_eq!(pictures, Vec::from_iter(given));
    }

    // Nothing is given to Slack for a channel that is not there.
    let slack: SharedSlack = Arc::default();
    let (project, backend) = connected_to(&slack, &pool, &json!({})).await?;
    let error = post_text_to(&backend, &project, "#deployments", &text).await;
    assert!(error.contains("#deployments was not found"), "{error}");
    assert!(slack.lock().pictures.is_empty());
    Ok(())
}
