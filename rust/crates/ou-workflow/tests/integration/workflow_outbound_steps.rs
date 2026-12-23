//! The API, JavaScript and integration steps as the engine runs them: the
//! ports they go on from, the arguments they are given, and what of them
//! Node keeps out of a run's trace.

use async_trait::async_trait;
use axum::extract::{Path, State as AxumState};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{any, post};
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::slack::SlackClient;
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, IntegrationBackend,
    LiveIntegrationBackend, RecordingIntegrationBackend, WorkflowDefinition, WorkflowEdge,
    WorkflowEngine, WorkflowError, WorkflowGraph, WorkflowNode, WorkflowRunAs, WorkflowStatus,
    WorkspaceAuthLoader, WORKFLOW_LOG_REDACTED_VALUE,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::net::TcpListener;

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

#[tokio::test]
async fn outbound_steps_go_on_from_nodes_ports_and_keep_its_secrets_out_of_the_trace() -> TestResult
{
    let base = serve().await?;
    let echo_url = format!("{base}/echo");
    let steps = [
        ("t", "manual", json!({}), "out"),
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

    let run = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: "wf-outbound".to_string(),
            workflow_log_id: None,
            data: json!({}),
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
        })
        .await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);

    let ports: Vec<_> = run
        .step_trace
        .iter()
        .map(|step| (step.node_id.as_str(), step.execute_port.as_str()))
        .collect();
    let expected: Vec<_> = steps.iter().map(|(id, _, _, port)| (*id, *port)).collect();
    assert_eq!(ports, expected);

    let trace: BTreeMap<&str, (&Value, &Value)> = run
        .step_trace
        .iter()
        .map(|step| {
            (
                step.node_id.as_str(),
                (&step.arguments, &step.return_values),
            )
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
        trace.get("chk").map(|(_, values)| (*values).clone()),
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

/// Regression for `A5-T6-09`: Mattermost incoming webhook validation (`/hooks/<26 lowercase alnum>`,
/// no userinfo/query/fragment), channel/username/icon_url validation & normalization, and error
/// scrubbing so raw HTTP bodies and secret webhook URLs never leak into `WorkflowLog`.
#[tokio::test]
async fn mattermost_validates_webhook_fields_and_scrubs_raw_http_bodies_and_urls() -> TestResult {
    type CapturedBodies = Arc<Mutex<Vec<Value>>>;
    let captured: CapturedBodies = Arc::new(Mutex::new(Vec::new()));
    let valid_hook_id = "abcdefghij0123456789abcdef";
    let html_err_hook_id = "zzzzzzzzzz0123456789zzzzzz";
    let app_err_hook_id = "yyyyyyyyyy0123456789yyyyyy";

    let router = Router::new()
        .route(
            &format!("/hooks/{valid_hook_id}"),
            post(
                |AxumState(log): AxumState<CapturedBodies>, Json(body): Json<Value>| async move {
                    log.lock().push(body);
                    (StatusCode::OK, "ok")
                },
            ),
        )
        .route(
            &format!("/hooks/{html_err_hook_id}"),
            post(|| async {
                (
                    StatusCode::BAD_GATEWAY,
                    "<html>RAW_SECRET_INTERNAL_STACKTRACE_LEAK</html>",
                )
            }),
        )
        .route(
            &format!("/hooks/{app_err_hook_id}"),
            post(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({
                        "id": "web.incoming_webhook.channel.app_error",
                        "message": "Couldn't find the channel",
                        "status_code": 404
                    })),
                )
            }),
        )
        .route(
            "/discord-err",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "SENSITIVE_DISCORD_PROXY_BODY",
                )
            }),
        )
        .with_state(Arc::clone(&captured));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let srv = tokio::spawn(axum::serve(listener, router).into_future());

    let ssrf = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    let backend = LiveIntegrationBackend::new()
        .with_ssrf_policy(ssrf)
        .with_dns_lookup(Arc::new(Loopback))
        .with_enforce_provider_hosts(false);

    let map = |v: Value| v.as_object().cloned().unwrap_or_default();

    // 1. Valid Mattermost webhook with normalized channel (`~Town-Square` -> `town-square`), username, icon-url.
    let ok = backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/hooks/{valid_hook_id}"),
                "text": "Deployment succeeded",
                "channel": " ~Town-Square ",
                "username": "Release Bot",
                "icon-url": "https://cdn.example.com/logo.png"
            })),
        )
        .await?;
    assert_eq!(ok["delivered"], json!(true));
    let sent = captured.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["channel"], json!("town-square"));
    assert_eq!(sent[0]["username"], json!("Release Bot"));
    assert_eq!(
        sent[0]["icon_url"],
        json!("https://cdn.example.com/logo.png")
    );

    // 2. Reject invalid Mattermost webhook URLs, channels, and icon_url without leaking secret ID.
    let secret_id = "secretid001122334455667788";
    for bad_url in [
        format!("{base}/api/v4/posts"),
        format!("{base}/hooks/{secret_id}?x=1"),
        format!("{base}/hooks/{secret_id}#frag"),
        format!(
            "http://user:pass@127.0.0.1:{}/hooks/{secret_id}",
            addr.port()
        ),
        format!("{base}/hooks/UPPERCASE0123456789ABCDEFG"),
        format!("{base}/hooks/short"),
    ] {
        let err = backend
            .execute_integration(
                "mattermost-send-message-to-channel",
                "proj-1",
                &map(json!({ "webhook-url": bad_url, "text": "x" })),
            )
            .await
            .err()
            .ok_or("expected bad Mattermost URL rejection")?;
        assert!(
            !err.to_string().contains(secret_id),
            "error must not leak secret webhook id: {err}"
        );
    }
    assert!(backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/hooks/{valid_hook_id}"),
                "text": "x",
                "channel": "#Invalid Channel Name!"
            })),
        )
        .await
        .is_err());
    assert!(backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/hooks/{valid_hook_id}"),
                "text": "x",
                "icon-url": "javascript:alert(1)"
            })),
        )
        .await
        .is_err());

    // 3. HTTP 502 with raw HTML body MUST scrub both raw HTML body and secret webhook ID.
    let html_err = backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/hooks/{html_err_hook_id}"),
                "text": "hello"
            })),
        )
        .await
        .err()
        .ok_or("expected HTTP 502 error")?;
    let html_msg = html_err.to_string();
    assert!(html_msg.contains("HTTP 502"), "got: {html_msg}");
    assert!(!html_msg.contains("RAW_SECRET_INTERNAL_STACKTRACE_LEAK"));
    assert!(!html_msg.contains(html_err_hook_id));

    // 4. Structured Mattermost AppError surfaces clean message + channel hint without leaking URL.
    let app_err = backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/hooks/{app_err_hook_id}"),
                "text": "hello",
                "channel": "missing-chan"
            })),
        )
        .await
        .err()
        .ok_or("expected HTTP 404 AppError")?;
    let app_msg = app_err.to_string();
    assert!(app_msg.contains("Couldn't find the channel."));
    assert!(app_msg.contains("town-square"));
    assert!(!app_msg.contains(app_err_hook_id));

    // 5. Generic webhook provider (Discord) also strips raw HTTP body from error messages.
    let disc_err = backend
        .execute_integration(
            "discord-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("{base}/discord-err"),
                "text": "hello"
            })),
        )
        .await
        .err()
        .ok_or("expected Discord HTTP 500 error")?;
    let disc_msg = disc_err.to_string();
    assert!(disc_msg.contains("HTTP 500"));
    assert!(!disc_msg.contains("SENSITIVE_DISCORD_PROXY_BODY"));

    // 6. Transport failure (connection refused on closed port) must NOT leak secret webhook URL.
    let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed_listener.local_addr()?.port();
    drop(closed_listener);
    let closed_secret = "closedport0123456789abcdef";
    let transport_err = backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &map(json!({
                "webhook-url": format!("http://127.0.0.1:{closed_port}/hooks/{closed_secret}"),
                "text": "hello"
            })),
        )
        .await
        .err()
        .ok_or("expected transport error")?;
    assert!(
        !transport_err.to_string().contains(closed_secret),
        "transport error leaked secret webhook ID: {transport_err}"
    );

    srv.abort();
    Ok(())
}

/// Regression for `A5-T6-10`: Connected Slack sends and `request-approval-notify` (`slack`) must
/// resolve channel names via paginated `conversations.list`, auto-join public channels via
/// `conversations.join`, skip join for private channels, and auto-join on `not_in_channel` for
/// direct channel IDs.
#[tokio::test]
async fn slack_and_request_approval_resolve_channel_names_and_auto_join() -> TestResult {
    #[derive(Debug)]
    struct StaticSlackAuth;

    #[async_trait]
    impl WorkspaceAuthLoader for StaticSlackAuth {
        async fn load_auth_token(
            &self,
            _project_id: &str,
            workspace_type: &str,
        ) -> Result<Option<String>, WorkflowError> {
            Ok((workspace_type == "Slack").then(|| "xoxb-test-slack-token".to_owned()))
        }
    }

    #[derive(Default)]
    struct SlackMockState {
        calls: Vec<(String, String)>,
        joined: Vec<String>,
        direct_first_not_in_channel: bool,
    }
    type SharedState = Arc<Mutex<SlackMockState>>;
    let state: SharedState = Arc::new(Mutex::new(SlackMockState {
        direct_first_not_in_channel: true,
        ..SlackMockState::default()
    }));

    let router = Router::new()
        .route(
            "/api/conversations.list",
            post(
                |AxumState(st): AxumState<SharedState>, body: String| async move {
                    st.lock()
                        .calls
                        .push(("conversations.list".to_owned(), body.clone()));
                    if body.contains("cursor=page2") {
                        Json(json!({
                            "ok": true,
                            "channels": [
                                { "id": "C999INC", "name": "incidents", "is_private": false },
                                { "id": "G777PRIV", "name": "sec-private", "is_private": true },
                                { "id": "C555APPR", "name": "approvals", "is_private": false }
                            ]
                        }))
                    } else {
                        Json(json!({
                            "ok": true,
                            "channels": [
                                { "id": "C111GEN", "name": "general", "is_private": false }
                            ],
                            "response_metadata": { "next_cursor": "page2" }
                        }))
                    }
                },
            ),
        )
        .route(
            "/api/conversations.join",
            post(
                |AxumState(st): AxumState<SharedState>, Json(body): Json<Value>| async move {
                    let ch = body["channel"].as_str().unwrap_or_default().to_owned();
                    st.lock()
                        .calls
                        .push(("conversations.join".to_owned(), ch.clone()));
                    st.lock().joined.push(ch.clone());
                    if ch == "C555APPR" {
                        // Simulate already_in_channel benign refusal — must fall back cleanly and post!
                        Json(json!({ "ok": false, "error": "already_in_channel" }))
                    } else {
                        Json(json!({ "ok": true }))
                    }
                },
            ),
        )
        .route(
            "/api/chat.postMessage",
            post(
                |AxumState(st): AxumState<SharedState>, Json(body): Json<Value>| async move {
                    let ch = body["channel"].as_str().unwrap_or_default().to_owned();
                    let mut g = st.lock();
                    g.calls.push(("chat.postMessage".to_owned(), ch.clone()));
                    if ch == "C888DIRECT" && g.direct_first_not_in_channel {
                        g.direct_first_not_in_channel = false;
                        return Json(json!({ "ok": false, "error": "not_in_channel" }));
                    }
                    Json(json!({ "ok": true, "ts": "1700000001.0001", "channel": ch }))
                },
            ),
        )
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(axum::serve(listener, router).into_future());

    let backend = LiveIntegrationBackend::new()
        .with_slack_client(Arc::new(SlackClient::new(
            format!("http://{addr}/api"),
            false,
        )))
        .with_workspace_auth_loader(Arc::new(StaticSlackAuth));

    let map = |v: Value| v.as_object().cloned().unwrap_or_default();

    // 1. Public channel by name (`#incidents`) -> paginated list -> join `C999INC` -> post `C999INC`.
    let pub_res = backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &map(json!({ "channel-name": "#incidents", "text": "SEV-1 outage" })),
        )
        .await?;
    assert_eq!(pub_res["channel"], json!("C999INC"));
    let calls1 = state.lock().calls.clone();
    assert_eq!(calls1[0].0, "conversations.list");
    assert_eq!(calls1[1].0, "conversations.list");
    assert_eq!(
        calls1[2],
        ("conversations.join".to_owned(), "C999INC".to_owned())
    );
    assert_eq!(
        calls1[3],
        ("chat.postMessage".to_owned(), "C999INC".to_owned())
    );

    // 2. Private channel by name (`sec-private`) -> resolves `G777PRIV`, skips join, posts directly.
    state.lock().calls.clear();
    let priv_res = backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &map(json!({ "channel-name": "sec-private", "text": "Private alert" })),
        )
        .await?;
    assert_eq!(priv_res["channel"], json!("G777PRIV"));
    let calls2 = state.lock().calls.clone();
    assert!(
        !calls2.iter().any(|(m, _)| m == "conversations.join"),
        "private channel must not call conversations.join: {calls2:?}"
    );
    assert_eq!(
        calls2.last(),
        Some(&("chat.postMessage".to_owned(), "G777PRIV".to_owned()))
    );

    // 3. Direct channel ID `C888DIRECT` receiving `not_in_channel` -> auto-joins & retries post!
    state.lock().calls.clear();
    let direct_res = backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &map(json!({ "channel-id": "C888DIRECT", "text": "Direct ID post" })),
        )
        .await?;
    assert_eq!(direct_res["channel"], json!("C888DIRECT"));
    let calls3 = state.lock().calls.clone();
    assert_eq!(
        calls3,
        vec![
            ("chat.postMessage".to_owned(), "C888DIRECT".to_owned()),
            ("conversations.join".to_owned(), "C888DIRECT".to_owned()),
            ("chat.postMessage".to_owned(), "C888DIRECT".to_owned()),
        ]
    );

    // 4. RequestApproval notify (`kind: "slack"`) with `#approvals` resolves -> joins (handling
    //    `already_in_channel` gracefully) -> posts interactive card to `C555APPR`!
    state.lock().calls.clear();
    let appr_res = backend
        .execute_integration(
            "request-approval-notify",
            "proj-1",
            &map(json!({
                "kind": "slack",
                "channel": "#approvals",
                "approvalId": "appr-1",
                "title": "Approve deploy",
                "summary": "Deploy v2"
            })),
        )
        .await?;
    assert_eq!(appr_res["channel"], json!("C555APPR"));
    let calls4 = state.lock().calls.clone();
    assert!(calls4.contains(&("conversations.join".to_owned(), "C555APPR".to_owned())));
    assert_eq!(
        calls4.last(),
        Some(&("chat.postMessage".to_owned(), "C555APPR".to_owned()))
    );

    // 5. Unknown channel name fails cleanly with descriptive BadData error.
    let missing = backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &map(json!({ "channel-name": "#does-not-exist", "text": "hi" })),
        )
        .await;
    assert!(missing.is_err());

    srv.abort();
    Ok(())
}
