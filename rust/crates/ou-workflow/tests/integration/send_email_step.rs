//! The Send Email step against a mail server of this test's own: who gets the email, what its
//! headers say, and what the run's log says of who did not. The envelopes and headers are the
//! ones nodemailer 10 makes of the same settings
//! (`ou-notifications/tests/fixtures/node_email/address_lists.json`).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::workflow_store::workflow_graph;
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, LiveIntegrationBackend,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowLogRecord,
    WorkflowNode, WorkflowRunAs, WorkflowStatus, WorkflowVariable, WorkflowVariableType,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::templates::shipped_template;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "proj-1";
const WORKFLOW: &str = "wf-email";
const MAIL_HOST: &str = "mail.test";

/// Every name is this machine.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// An email the mail server took.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Taken {
    from: String,
    to: Vec<String>,
    headers: Vec<String>,
}

/// A mail server on this machine that takes every email, but not for an address that begins with
/// `gone`. Its port, and what it took.
async fn mail_server() -> std::io::Result<(u16, Arc<Mutex<Vec<Taken>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let taken = Arc::new(Mutex::new(Vec::new()));
    let all = Arc::clone(&taken);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let _ = write.write_all(b"220 mail.test ESMTP\r\n").await;
            let mut email = Taken::default();
            while let Ok(Some(line)) = lines.next_line().await {
                let mailbox = |command: &str| {
                    line.strip_prefix(command)
                        .and_then(|rest| rest.split_once('>'))
                        .map(|(address, _)| address.to_string())
                };
                let mut answer = "250 2.1.0 OK";
                if let Some(address) = mailbox("MAIL FROM:<") {
                    email.from = address;
                } else if let Some(address) = mailbox("RCPT TO:<") {
                    if address.starts_with("gone") {
                        answer = "550 5.1.1 No such user here";
                    } else {
                        email.to.push(address);
                    }
                } else if line.starts_with("EHLO") {
                    answer = "250-mail.test\r\n250 AUTH PLAIN";
                } else if line.starts_with("AUTH") {
                    answer = "235 2.7.0 Welcome";
                } else if line == "DATA" {
                    let _ = write.write_all(b"354 Go ahead\r\n").await;
                    let mut in_headers = true;
                    while let Ok(Some(line)) = lines.next_line().await {
                        in_headers &= !line.is_empty();
                        if line == "." {
                            break;
                        }
                        if in_headers {
                            email.headers.push(line);
                        }
                    }
                    all.lock().push(std::mem::take(&mut email));
                }
                let _ = write.write_all(format!("{answer}\r\n").as_bytes()).await;
            }
        }
    });
    Ok((port, taken))
}

fn workflow(graph: WorkflowGraph) -> WorkflowDefinition {
    WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: PROJECT.to_string(),
        name: "Email the people in charge".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph,
    }
}

/// A run of `graph`, with these local variables.
async fn run(
    graph: WorkflowGraph,
    variables: &[(&str, &str)],
) -> Result<WorkflowLogRecord, Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    for (name, content) in variables {
        store.upsert_variable(WorkflowVariable {
            id: (*name).to_string(),
            project_id: PROJECT.to_string(),
            workflow_id: Some(WORKFLOW.to_string()),
            name: (*name).to_string(),
            content: (*content).to_string(),
            is_secret: false,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        });
    }
    store.upsert_workflow(workflow(graph));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(store as _, queue as _);
    engine.integration_backend = Arc::new(
        LiveIntegrationBackend::new()
            .with_smtp_ssrf_policy(SsrfPolicy {
                allowlist: vec![AllowlistEntry::ExactHost(MAIL_HOST.to_string())],
                ..SsrfPolicy::default()
            })
            .with_dns_lookup(Arc::new(Loopback)),
    );
    Ok(engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: WORKFLOW.to_string(),
            workflow_log_id: None,
            data: json!({}).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?)
}

/// A workflow of one Send Email step with these settings, each way out of it logged.
fn email_graph(settings: Value) -> WorkflowGraph {
    let node = |id: &str, component_id: &str, args: Value| WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger: component_id == "manual",
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: None,
    };
    let edge = |from: &str, port: &str, to: &str| WorkflowEdge {
        source_node_id: from.to_string(),
        source_port_id: port.to_string(),
        target_node_id: to.to_string(),
    };
    WorkflowGraph {
        nodes: vec![
            node("manual-1", "manual", json!({})),
            node("send-email-1", "send-email", settings),
            node("sent", "log", json!({ "value": "went on by Success" })),
            node(
                "failed",
                "log",
                json!({ "value": "went on by Error: {{local.components.send-email-1.returnValues.error}}" }),
            ),
        ],
        edges: vec![
            edge("manual-1", "success", "send-email-1"),
            edge("send-email-1", "success", "sent"),
            edge("send-email-1", "error", "failed"),
        ],
    }
}

/// The settings of a step that sends through the server on `port`, with `changed` over them.
fn settings(port: u16, changed: Value) -> Value {
    let mut settings = json!({
        "from": "alerts@example.com",
        "to": "ann@example.com",
        "subject": "Checkout is down",
        "email-body": "<p>Checkout is down</p>",
        "smtp-host": MAIL_HOST,
        "smtp-port": port,
    });
    if let (Some(settings), Some(changed)) = (settings.as_object_mut(), changed.as_object()) {
        settings.extend(changed.clone());
    }
    settings
}

/// The `key` header of an email, without its name.
fn header<'a>(email: &'a Taken, key: &str) -> Option<&'a str> {
    email
        .headers
        .iter()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(": "))
}

#[tokio::test]
async fn an_email_goes_to_everybody_its_to_names_and_from_whom_its_from_names() -> TestResult {
    let (port, taken) = mail_server().await?;
    let to_both = &["ann@example.com", "bob@example.com"][..];
    for (field, text, header_text, addresses) in [
        (
            "to",
            "ann@example.com, bob@example.com",
            "ann@example.com, bob@example.com",
            to_both,
        ),
        (
            "to",
            "ann@example.com;bob@example.com",
            "ann@example.com, bob@example.com",
            to_both,
        ),
        (
            "to",
            "Dora <dora@example.com>",
            "Dora <dora@example.com>",
            &["dora@example.com"],
        ),
        (
            "to",
            "\"Ops, Team\" <a@example.com>",
            "\"Ops, Team\" <a@example.com>",
            &["a@example.com"],
        ),
        (
            "to",
            "Jürgen <a@example.com>",
            "=?UTF-8?Q?J=C3=BCrgen?= <a@example.com>",
            &["a@example.com"],
        ),
        (
            "to",
            "  ann@example.com ,, ; bob@example.com ,",
            "ann@example.com, bob@example.com",
            to_both,
        ),
        (
            "to",
            "ann@example.com, ann@example.com",
            "ann@example.com, ann@example.com",
            &["ann@example.com"],
        ),
        (
            "from",
            "Ops Team <ops@example.com>",
            "Ops Team <ops@example.com>",
            &["ops@example.com"],
        ),
    ] {
        let run = run(email_graph(settings(port, json!({ field: text }))), &[]).await?;
        assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
        assert!(run.logs.contains("Email sent."), "{}", run.logs);
        assert!(run.logs.contains("went on by Success"), "{}", run.logs);
        let mut emails = std::mem::take(&mut *taken.lock());
        assert_eq!(emails.len(), 1, "{text}");
        let email = emails.remove(0);
        let (name, plain) = if field == "to" {
            assert_eq!(email.to, addresses, "{text}");
            assert_eq!(email.from, "alerts@example.com");
            ("To", ("From", "alerts@example.com"))
        } else {
            assert_eq!([email.from.as_str()], addresses, "{text}");
            assert_eq!(email.to, ["ann@example.com"]);
            ("From", ("To", "ann@example.com"))
        };
        assert_eq!(header(&email, name), Some(header_text), "{text}");
        assert_eq!(header(&email, plain.0), Some(plain.1), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn an_email_the_server_refuses_for_one_person_goes_to_the_others_and_the_log_says_so(
) -> TestResult {
    let (port, taken) = mail_server().await?;
    let to = "ann@example.com, Gone Fox <gone@example.com>, nobody at all, bob@example.com";
    let one_refused = run(email_graph(settings(port, json!({ "to": to }))), &[]).await?;
    assert!(
        one_refused.logs.contains("went on by Success"),
        "{}",
        one_refused.logs
    );
    for line in [
        "\"nobody at all\" in To could not be read as an email address, so nothing was sent to it.",
        "The mail server refused gone@example.com, so nothing was sent to it: 550 5.1.1 No such user here",
    ] {
        assert!(one_refused.logs.contains(line), "{}", one_refused.logs);
    }
    let emails = std::mem::take(&mut *taken.lock());
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].to, ["ann@example.com", "bob@example.com"]);

    // Refused for everybody, it goes nowhere, and the step says so.
    let all_refused = run(
        email_graph(settings(port, json!({ "to": "gone@example.com" }))),
        &[],
    )
    .await?;
    assert!(
        all_refused.logs.contains("went on by Error: "),
        "{}",
        all_refused.logs
    );
    assert!(all_refused.logs.contains("No such user here"));
    assert!(taken.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_email_with_no_address_or_no_port_is_not_sent_and_says_why() -> TestResult {
    let (port, taken) = mail_server().await?;
    for (changed, said) in [
        (
            json!({ "to": "bob" }),
            "To names no email address: \"bob\" could not be read as one.",
        ),
        (
            json!({ "to": "bob, the whole team" }),
            "To names no email address: \"bob\", \"the whole team\" could not be read as one.",
        ),
        (
            json!({ "to": " , ; " }),
            "To names no email address: \", ;\" could not be read as one.",
        ),
        (
            json!({ "from": "Ops Team" }),
            "From names no email address: \"Ops Team\" could not be read as one.",
        ),
        (json!({ "smtp-port": null }), "SMTP Port not found"),
        (json!({ "smtp-port": "" }), "SMTP Port not found"),
        (json!({ "smtp-port": "the usual" }), "SMTP Port not found"),
        (json!({ "smtp-port": 99999 }), "Invalid smtp-port: 99999"),
    ] {
        let run = run(email_graph(settings(port, changed.clone())), &[]).await?;
        assert!(
            run.logs.contains(&format!("went on by Error: {said}")),
            "{changed}: {}",
            run.logs
        );
        assert!(!run.logs.contains("Email sent."), "{changed}");
    }
    assert!(taken.lock().is_empty());

    // A port as a template's variable gives it: text.
    let run = run(
        email_graph(settings(port, json!({ "smtp-port": format!(" {port} ") }))),
        &[],
    )
    .await?;
    assert!(run.logs.contains("Email sent."), "{}", run.logs);
    assert_eq!(taken.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_shipped_email_digest_reaches_both_people_it_is_set_up_with() -> TestResult {
    let (port, taken) = mail_server().await?;
    let port = port.to_string();
    let template = shipped_template("scheduled-email-digest")?;
    let run = run(
        workflow_graph(&template["graph"]),
        &[
            ("smtpHost", MAIL_HOST),
            ("smtpPort", &port),
            ("smtpSecure", "false"),
            ("smtpUsername", "notifications@example.com"),
            ("smtpPassword", "correct horse"),
            ("emailFrom", "OneUptime <notifications@example.com>"),
            ("emailTo", "ann@example.com, Bob Fox <bob@example.com>"),
        ],
    )
    .await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    let emails = std::mem::take(&mut *taken.lock());
    assert_eq!(emails.len(), 1, "{}", run.logs);
    assert_eq!(emails[0].from, "notifications@example.com");
    assert_eq!(emails[0].to, ["ann@example.com", "bob@example.com"]);
    assert_eq!(
        header(&emails[0], "From"),
        Some("OneUptime <notifications@example.com>")
    );
    assert_eq!(
        header(&emails[0], "To"),
        Some("ann@example.com, Bob Fox <bob@example.com>")
    );
    assert_eq!(
        header(&emails[0], "Subject"),
        Some("Your OneUptime daily digest")
    );
    Ok(())
}
