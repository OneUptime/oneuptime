//! The workflow a form starts and the webhook it calls once somebody sent it in (#17013), on
//! PostgreSQL, with the run carried out by a worker as a server's is.

use crate::common::stored_jobs::worker;
use crate::common::{router, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn, WAYS_AND_TARGETS};
use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::{find_table, InteractionProps};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use ou_workflow::{
    InMemoryWorkflowQueue, PgRunQueue, PgWorkflowStore, WorkflowEngine, WorkflowJobExecutor,
    WORKFLOW_QUEUE_NAME,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uuid::Uuid;

/// A server whose forms start workflows and may call this machine.
struct Server {
    project: FormProject,
    router: Router,
}

/// One run of a workflow.
#[derive(Debug)]
struct Run {
    status: String,
    trigger_returned: Value,
    logs: String,
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        let Some(project) = FormProject::start().await? else {
            return Ok(None);
        };
        PgJobQueue::new(project.pool.clone())
            .ensure_schema()
            .await?;
        let runs = PgRunQueue::new(
            project.pool.clone(),
            project.service()?,
            Arc::new(PgAuthResolver::with_signing_key(
                project.pool.clone(),
                PgAuthSettings::default(),
                String::new(),
            )),
            Arc::new(PgQueueBackend::new(project.pool.clone())),
        );
        let mut platform = project.platform()?.with_form_workflow_runs(Arc::new(runs));
        platform.form_automations.webhook_policy = SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        };
        Ok(Some(Self {
            router: router(Arc::new(platform)),
            project,
        }))
    }

    /// A workflow that is on, with a Manual trigger and a step that logs what the trigger returned.
    async fn add_workflow(&self, differently: Value) -> TestResult<Uuid> {
        let node = |id: &str, component: &str, kind: &str, arguments: Value| {
            json!({ "id": id, "data": {
                "id": id, "metadataId": component, "componentType": kind, "nodeType": "Node",
                "arguments": arguments,
            }})
        };
        let returned = "local.components.manual.returnValues";
        let line = format!("{{{{{returned}.title}}}}, says {{{{{returned}.submitterName}}}}");
        let mut workflow = json!({
            "name": "Tell the desk",
            "isEnabled": true,
            "isArchived": false,
            "graph": {
                "nodes": [
                    node("manual", "manual", "Trigger", json!({})),
                    node("line", "log", "Component", json!({ "value": line })),
                ],
                "edges": [
                    { "source": "manual", "sourceHandle": "success", "target": "line", "targetHandle": "in" }
                ],
            },
        });
        for (column, value) in differently.as_object().into_iter().flatten() {
            workflow[column] = value.clone();
        }
        self.project.add("Workflow", workflow).await
    }

    async fn add_form(&self, target: Target, on_submit: Value) -> TestResult<TestForm> {
        self.project.add_form("Desk", target, &[], on_submit).await
    }

    /// The runs of a workflow, read as the server reads them: it keeps what the trigger
    /// returned encrypted.
    async fn runs_of(&self, workflow_id: Uuid) -> TestResult<Vec<Run>> {
        let columns = |value: Value| value.as_object().cloned().unwrap_or_default();
        let select =
            columns(json!({ "workflowStatus": true, "triggerValues": true, "logs": true }));
        let found = (self.project.service()?)
            .find_by(
                find_table("WorkflowLog").ok_or("no such table")?,
                columns(json!({ "workflowId": workflow_id })),
                Some(&select),
                None,
                0,
                10,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let runs = found.rows.iter().map(|row| {
            let text = |column: &str| row.get(column).and_then(Value::as_str).unwrap_or_default();
            Ok(Run {
                status: text("workflowStatus").to_string(),
                trigger_returned: serde_json::from_str(text("triggerValues"))?,
                logs: text("logs").to_string(),
            })
        });
        runs.collect()
    }

    /// Runs what is on the workflows' queue, as a worker does.
    async fn run_workflows(&self) -> TestResult {
        let pool = &self.project.pool;
        let store = PgWorkflowStore::new(
            pool.clone(),
            self.project.service()?,
            String::from("secret"),
            None,
        );
        let engine =
            WorkflowEngine::in_memory(Arc::new(store), Arc::new(InMemoryWorkflowQueue::default()));
        let runtime = worker(pool).await?;
        Arc::new(WorkflowJobExecutor::new(Arc::new(engine))).register_on(&runtime);
        let queue = PgJobQueue::new(pool.clone());
        while let Some(job) = queue
            .claim_next(WORKFLOW_QUEUE_NAME, "worker", Duration::from_secs(30))
            .await?
        {
            runtime
                .process_claimed_job(QueueName::Workflow, job)
                .await?;
        }
        Ok(())
    }
}

/// What a visitor sends in.
fn answers(target: Target) -> Value {
    let mut answers = json!({ "title": "Printer is on fire", "name": "Jo" });
    if target == Target::ScheduledMaintenance {
        answers["startsAt"] = json!("2041-01-01T10:00:00.000Z");
        answers["endsAt"] = json!("2041-01-01T11:00:00.000Z");
    }
    answers
}

#[tokio::test]
async fn a_form_that_is_sent_in_starts_its_workflow() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for (way, target) in WAYS_AND_TARGETS {
        let of = format!("{way:?}, {target:?}");
        let workflow_id = server.add_workflow(json!({})).await?;
        let form = server
            .add_form(target, json!({ "triggerWorkflowId": workflow_id }))
            .await?;
        let answers = answers(target);
        let submitted = form.submit(&server.router, way, &answers).await?;
        assert_eq!(
            submitted.status,
            StatusCode::OK,
            "{of}: {}",
            submitted.text()?
        );
        let reference = submitted.json()?["reference"].clone();
        assert!(reference.is_string(), "{of}: {reference}");

        let (record_id, _) = server.project.record_of(&form, target).await?;
        let submission_id: Uuid =
            sqlx::query_scalar(r#"SELECT "_id" FROM "FormSubmission" WHERE "formId" = $1"#)
                .bind(form.id)
                .fetch_one(&server.project.pool)
                .await?;
        let runs = server.runs_of(workflow_id).await?;
        assert_eq!(runs.len(), 1, "{of}: {runs:?}");
        assert_eq!(runs[0].status, "Scheduled", "{of}");
        assert_eq!(
            runs[0].trigger_returned,
            json!({
                "formId": form.id,
                "formName": "Desk",
                "targetType": target.table(),
                "submissionId": submission_id,
                "createdRecordId": record_id,
                "reference": reference,
                "title": "Printer is on fire",
                "submitterName": "Jo",
                "submitterEmail": "",
                "answers": answers,
            }),
            "{of}"
        );

        server.run_workflows().await?;
        let runs = server.runs_of(workflow_id).await?;
        assert_eq!(runs.len(), 1, "{of}: {runs:?}");
        assert_eq!(runs[0].status, "Success", "{of}: {}", runs[0].logs);
        assert!(
            runs[0].logs.contains("Printer is on fire, says Jo"),
            "{of}: {}",
            runs[0].logs
        );
    }
    Ok(())
}

/// The names somebody typed: their own, and the one of a file they sent. A step of the workflow may
/// post them to a chat as they are.
#[tokio::test]
async fn a_name_a_visitor_typed_mentions_nobody_in_the_workflow() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let workflow_id = server.add_workflow(json!({})).await?;
    let photos = json!({ "id": "photos", "source": "Question", "label": "Photos", "type": "Multiple files" });
    let on_submit = json!({ "triggerWorkflowId": workflow_id });
    let form = (server.project)
        .add_form("Desk", Target::Incident, &[photos], on_submit)
        .await?;
    let photo = json!({
        "name": "<@U0123ANA>.png",
        "fileType": "image/png",
        "data": STANDARD.encode(b"\x89PNG\r\n\x1a\n"),
    });
    let answers =
        json!({ "title": "Printer is on fire", "name": "Jo <!channel>", "photos": [photo] });
    let submitted = form.submit(&server.router, WayIn::Link, &answers).await?;
    assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);

    let runs = server.runs_of(workflow_id).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let returned = &runs[0].trigger_returned;
    let name = "Jo <\u{2060}!channel>";
    assert_eq!(returned["submitterName"], name);
    assert_eq!(returned["answers"]["name"], name);
    assert_eq!(
        returned["answers"]["photos"][0]["name"],
        "<\u{2060}@U0123ANA>.png"
    );
    Ok(())
}

#[tokio::test]
async fn a_workflow_that_may_not_run_is_not_started() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let refused = [
        ("off", json!({ "isEnabled": false })),
        ("archived", json!({ "isArchived": true })),
        ("deleted", json!({ "deletedAt": "2026-01-01T00:00:00Z" })),
        ("of another project", json!({ "projectId": Uuid::new_v4() })),
    ];
    let mut workflows = vec![("that is not there", Uuid::new_v4())];
    for (why, differently) in refused {
        workflows.push((why, server.add_workflow(differently).await?));
    }
    for (why, workflow_id) in workflows {
        let form = server
            .add_form(
                Target::Incident,
                json!({ "triggerWorkflowId": workflow_id }),
            )
            .await?;
        let submitted = form
            .submit(&server.router, WayIn::Link, &answers(Target::Incident))
            .await?;
        assert_eq!(submitted.status, StatusCode::OK, "a workflow {why}");
        server.project.record_of(&form, Target::Incident).await?;
        let runs = server.runs_of(workflow_id).await?;
        assert!(runs.is_empty(), "a workflow {why}: {runs:?}");
    }
    Ok(())
}

/// While the webhook has not answered yet, the workflow is started already; and a webhook that
/// cannot be reached keeps neither the workflow nor the submission back.
#[tokio::test]
async fn the_webhook_does_not_hold_the_workflow_back() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let workflow_id = server.add_workflow(json!({})).await?;
    let on_submit = json!({
        "triggerWorkflowId": workflow_id,
        "webhookUrl": format!("http://{address}/desk"),
    });
    let form = server.add_form(Target::Incident, on_submit).await?;
    let answers = answers(Target::Incident);
    let submitting = form.submit(&server.router, WayIn::Link, &answers);
    let desk = async {
        let (mut stream, _) = listener.accept().await?;
        let mut request = String::new();
        // The body is a JSON object, and the only one in the request.
        while !request.ends_with('}') {
            let mut some = [0; 4096];
            let read = stream.read(&mut some).await?;
            assert!(read > 0, "the request ended early: {request}");
            request.push_str(std::str::from_utf8(&some[..read])?);
        }
        let mut runs = Vec::new();
        for _ in 0..80 {
            runs = server.runs_of(workflow_id).await?;
            if !runs.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(
            runs.len(),
            1,
            "the workflow waits for the webhook: {runs:?}"
        );
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await?;
        let body = request.split_once("\r\n\r\n").ok_or("no body")?.1;
        let sent: Value = serde_json::from_str(body)?;
        assert_eq!(sent, runs[0].trigger_returned);
        TestResult::Ok(())
    };
    let (submitted, called) = tokio::join!(submitting, desk);
    called?;
    assert_eq!(submitted?.status, StatusCode::OK);

    // Nobody listens there any more.
    drop(listener);
    let submitted = form.submit(&server.router, WayIn::Link, &answers).await?;
    assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
    assert_eq!(server.runs_of(workflow_id).await?.len(), 2);
    Ok(())
}
