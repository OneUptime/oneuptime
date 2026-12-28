//! The workflow a form starts and the webhook it calls once somebody sent it in (#17013,
//! #17473), on PostgreSQL, with the run carried out by a worker as a server's is.

use crate::common::stored_jobs::worker;
use crate::common::{router, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn, WAYS_AND_TARGETS};
use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{find_table, InteractionProps, ModelEventEmitters};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_security::InMemoryRateLimitStore;
use ou_testkit::CapturedLog;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use ou_workflow::{
    InMemoryWorkflowQueue, PgRunQueue, PgWorkflowStore, WorkflowEngine, WorkflowJobExecutor,
    WORKFLOW_QUEUE_NAME,
};
use serde_json::{json, Value};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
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

    /// Sends in a form whose submissions go to `url`. Returns the form's id and what the
    /// server's log says of the webhook.
    async fn send_to(&self, url: &str) -> TestResult<(Uuid, Vec<String>)> {
        let target = Target::Incident;
        let form = self.add_form(target, json!({ "webhookUrl": url })).await?;
        let log = CapturedLog::default();
        let listening = log.listen();
        let submitted = form
            .submit(&self.router, WayIn::Link, &answers(target))
            .await?;
        drop(listening);
        assert_eq!(
            submitted.status,
            StatusCode::OK,
            "{url}: {}",
            submitted.text()?
        );
        self.project.record_of(&form, target).await?;
        let lines = log.lines().into_iter();
        let of_the_webhook = lines
            .filter(|line| line.contains("to its webhook"))
            .collect();
        Ok((form.id, of_the_webhook))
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

/// What the system behind a webhook does with a request.
#[derive(Debug, Clone, Copy)]
enum Does {
    Answers(u16),
    HangsUp,
    SaysNothing,
}

/// The body of each request, and when it came.
type Posts = Arc<Mutex<Vec<(Instant, String)>>>;

/// The system behind a form's webhook.
struct Desk {
    url: String,
    posts: Posts,
}

impl Desk {
    /// Does `first` with the first request, and `then` with each one after it.
    async fn that(first: Does, then: Does) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let desk = Self {
            url: format!("http://{}/s3cret", listener.local_addr()?),
            posts: Posts::default(),
        };
        tokio::spawn(take_posts(listener, Arc::clone(&desk.posts), first, then));
        Ok(desk)
    }

    fn posts(&self) -> Vec<(Instant, String)> {
        let posts = self.posts.lock();
        posts.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

async fn take_posts(
    listener: TcpListener,
    posts: Posts,
    mut does: Does,
    then: Does,
) -> io::Result<()> {
    let mut left_waiting = Vec::new();
    loop {
        let (mut stream, _) = listener.accept().await?;
        let post = (Instant::now(), body_sent_over(&mut stream).await?);
        posts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(post);
        match does {
            Does::Answers(status) => answer(&mut stream, status).await?,
            Does::HangsUp => drop(stream),
            Does::SaysNothing => left_waiting.push(stream),
        }
        does = then;
    }
}

/// The body of a request: a JSON object, and the only one in it.
async fn body_sent_over(stream: &mut TcpStream) -> io::Result<String> {
    let mut request = Vec::new();
    while !request.ends_with(b"}") {
        if stream.read_buf(&mut request).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    let request = String::from_utf8_lossy(&request);
    let body = request.split_once("\r\n\r\n").map(|(_, body)| body);
    Ok(body.unwrap_or_default().to_string())
}

async fn answer(stream: &mut TcpStream, status: u16) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status} So\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    stream.write_all(answer.as_bytes()).await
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
        let body = body_sent_over(&mut stream).await?;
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
        answer(&mut stream, 200).await?;
        let sent: Value = serde_json::from_str(&body)?;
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

/// #17473: a system that restarts just then has the submission a moment later.
#[tokio::test]
async fn a_webhook_that_is_away_for_a_moment_gets_the_submission_at_the_second_try() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    for away in [Does::HangsUp, Does::Answers(503)] {
        let desk = Desk::that(away, Does::Answers(200)).await?;
        let (_, warnings) = server.send_to(&desk.url).await?;
        assert!(warnings.is_empty(), "{away:?}: {warnings:?}");
        let posts = desk.posts();
        let [(_, missed), (_, taken)] = posts.as_slice() else {
            return Err(format!("{away:?}: {posts:?}").into());
        };
        assert_eq!(missed, taken, "{away:?}");
        let taken: Value = serde_json::from_str(taken)?;
        assert_eq!(taken["title"], "Printer is on fire", "{away:?}");
    }
    Ok(())
}

/// Whoever wonders why nothing arrives finds the form in the server's log. What will not change
/// is not asked again.
#[tokio::test]
async fn a_webhook_that_does_not_take_a_submission_is_in_the_log_with_its_form() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let desk = Desk::that(Does::Answers(400), Does::Answers(200)).await?;
    for url in [
        desk.url.as_str(),
        // In a private network, and a name nobody has.
        "http://10.0.0.1/s3cret",
        "http://desk.invalid/s3cret",
    ] {
        let (form_id, warnings) = server.send_to(url).await?;
        let [warning] = warnings.as_slice() else {
            return Err(format!("{url}: {warnings:?}").into());
        };
        assert!(warning.starts_with("WARN "), "{warning}");
        assert!(warning.contains(&form_id.to_string()), "{warning}");
        assert!(!warning.contains("s3cret"), "{warning}");
        if url.contains("10.0.0.1") {
            assert!(
                warning.contains("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                    && warning.contains("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"),
                "private refusal should name the webhook settings: {warning}"
            );
        }
    }
    assert_eq!(desk.posts().len(), 1);
    Ok(())
}

/// Regression (#21744): a server wired from `EnvSource` applies `ALLOW_PRIVATE_NETWORK_WEBHOOKS`
/// and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` to form On Submit webhooks, and logs how to allow
/// private targets when refused.
#[tokio::test]
async fn a_form_webhook_follows_the_installations_webhook_policy() -> TestResult {
    let Some(project) = FormProject::start().await? else {
        return Ok(());
    };
    let desk = Desk::that(Does::Answers(200), Does::Answers(200)).await?;
    let form = project
        .add_form(
            "Internal Desk",
            Target::Incident,
            &[],
            json!({ "webhookUrl": desk.url }),
        )
        .await?;

    let build_router = |env: &EnvSource| -> TestResult<(SsrfPolicy, Router)> {
        let mk_cfg = || PlatformConfig {
            is_billing_enabled: false,
            ..PlatformConfig::default()
        };
        let cfg = mk_cfg();
        let store = Arc::new(PgPlatformStore::new(project.pool.clone(), &cfg));
        let state = PlatformDomainState::for_server(
            cfg,
            store,
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::new(LocalCacheBackend::new(256)),
            ModelEventEmitters::recording(),
            env,
        )
        .with_hooked_service(project.service()?);
        let policy = state.form_automations.webhook_policy.clone();
        Ok((policy, router(Arc::new(state))))
    };

    // Without the settings, private addresses are blocked and loopback is not called.
    let (closed_policy, closed_router) = build_router(&EnvSource::new())?;
    assert!(!closed_policy.allow_private_networks);
    let submitted = form
        .submit(&closed_router, WayIn::Link, &answers(Target::Incident))
        .await?;
    assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
    assert!(
        desk.posts().is_empty(),
        "strict policy must not post to loopback"
    );

    // With the installation webhook settings enabled, private networks are allowed and the
    // allowlisted local listener receives the submission.
    let open_env = EnvSource::from_pairs([
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]);
    let (open_policy, open_router) = build_router(&open_env)?;
    assert!(open_policy.allow_private_networks);
    let submitted = form
        .submit(&open_router, WayIn::Link, &answers(Target::Incident))
        .await?;
    assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
    let posts = desk.posts();
    assert_eq!(
        posts.len(),
        1,
        "expected 1 delivered webhook post: {posts:?}"
    );
    let body: Value = serde_json::from_str(&posts[0].1)?;
    assert_eq!(body["title"], "Printer is on fire");
    Ok(())
}

#[tokio::test]
async fn a_visitor_waits_fifteen_seconds_at_most_for_a_webhook_that_never_answers() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let desk = Desk::that(Does::SaysNothing, Does::SaysNothing).await?;
    let (form_id, warnings) = server.send_to(&desk.url).await?;
    let posts = desk.posts();
    let [(first, _), _] = posts.as_slice() else {
        return Err(format!("{posts:?}").into());
    };
    let waited = first.elapsed();
    // What comes after the webhook takes a moment too.
    assert!(waited < Duration::from_secs(19), "{waited:?}");
    let [warning] = warnings.as_slice() else {
        return Err(format!("{warnings:?}").into());
    };
    assert!(warning.contains(&form_id.to_string()), "{warning}");
    Ok(())
}
