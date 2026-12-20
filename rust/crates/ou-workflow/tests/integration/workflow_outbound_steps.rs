//! The API, JavaScript and integration steps as the engine runs them: the
//! ports they go on from, the arguments they are given, and what of them
//! Node keeps out of a run's trace.

use async_trait::async_trait;
use axum::extract::Path;
use axum::http::{HeaderMap, Method};
use axum::routing::any;
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    RecordingIntegrationBackend, WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph,
    WorkflowNode, WorkflowRunAs, WorkflowStatus, WORKFLOW_LOG_REDACTED_VALUE,
};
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
