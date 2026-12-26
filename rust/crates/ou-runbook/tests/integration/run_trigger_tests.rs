//! What started a run (#16982): its scripts are told it in Node's words (`RunbookTriggerType`), and
//! its row says it as whoever started it wrote it, until the run is over and after.

use crate::run_access_pg_tests::row;
use crate::runs_at_work_tests::{database, runner, runner_key, Server, TestResult};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_config::EnvSource;
use ou_db_pg::InteractionProps;
use ou_runbook::{
    generate_webhook_secret_key, read_runbook_steps, run_claimed_job_lifecycle, ManualStepAction,
    Runbook, RunbookExecutionStatus, RunbookStepType, RunnerConfig, RunnerIngestClient,
    RunnerJobOrigin, RunnerStepExecutor,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Every way Node starts a run, one of a version to come, and the runs of before it was kept.
const STARTED_BY: [Option<&str>; 10] = [
    Some("Manual"),
    Some("Rule"),
    Some("AutoRemediation"),
    Some("AI"),
    Some("Schedule"),
    Some("Webhook"),
    Some("SecurityPlaybook"),
    Some("Workflow"),
    Some("StatusPage"),
    None,
];

#[tokio::test]
async fn a_script_is_told_what_started_its_run() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    let runner = runner(&server, project).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let routes = server.state.router();
    tokio::spawn(async move {
        let _ = axum::serve(listener, routes).await;
    });
    let client = RunnerIngestClient::new(&address, runner, runner_key(runner))?;
    let config = RunnerConfig::from_env(&EnvSource::new())?;
    let scripts = RunnerStepExecutor::new(config, runner_key(runner));

    let runbook = json!({ "projectId": project, "name": "Restart the API", "slug": "restart" });
    let runbook = row(&pool, "Runbook", runbook).await?;
    let shell = json!({ "script": "echo ${ONEUPTIME_TRIGGER-nothing}", "agentId": runner });
    let script = json!({ "script": "return String(args.trigger);", "agentId": runner });
    let steps = json!([
        { "status": "Pending", "step": {
            "id": "shell", "title": "Shell", "type": "Bash", "config": shell,
        } },
        { "status": "Pending", "step": {
            "id": "script", "title": "Script", "type": "JavaScript", "config": script,
        } },
    ]);
    for started_by in STARTED_BY {
        let run = json!({
            "projectId": project, "runbookId": runbook, "runbookNameSnapshot": "Restart the API",
            "status": "Scheduled", "triggerType": started_by, "stepExecutions": steps,
        });
        let run = row(&pool, "RunbookExecution", run).await?;
        let engine = server.state.engine();
        while engine.run_execution(run, Utc::now()).await?.status
            == RunbookExecutionStatus::WaitingOnRunner
        {
            let types = [RunbookStepType::Bash, RunbookStepType::JavaScript];
            let job = client
                .claim_next_job(&[RunnerJobOrigin::Runbook], &types)
                .await?
                .ok_or("the Runner has no job")?;
            assert_eq!(job.trigger.as_deref(), started_by);
            let beat = Duration::from_secs(5);
            assert!(run_claimed_job_lifecycle(&client, &scripts, job, beat).await?);
        }
        let ended = server.row(run).await?;
        assert_eq!(ended["status"], "Completed", "{ended}");
        let printed = |step: usize| {
            let output = &ended["stepExecutions"][step]["output"];
            output.as_str().unwrap_or_default().trim_end()
        };
        let shell = format!("[stdout]\n{}", started_by.unwrap_or("nothing"));
        let script = format!("Return: {}", started_by.unwrap_or("null"));
        assert_eq!((printed(0), printed(1)), (shell.as_str(), script.as_str()));
        assert_eq!(ended["triggerType"], json!(started_by), "{ended}");
    }
    Ok(())
}

/// A run Node started, which waited for a person when the server became the Rust one.
#[tokio::test]
async fn what_node_wrote_about_a_start_is_there_after_the_run_goes_on() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    let runbook = json!({ "projectId": project, "name": "Back up", "slug": "back-up" });
    let runbook = row(&pool, "Runbook", runbook).await?;
    let manual = |id: &str, status: &str| {
        json!({
            "status": status, "step": { "id": id, "title": id, "type": "Manual", "order": 1 },
        })
    };
    let details = json!({ "scheduledFor": "2026-12-23T14:00:00.000Z", "isCatchUp": true });
    let run = json!({
        "projectId": project, "runbookId": runbook, "runbookNameSnapshot": "Back up",
        "status": "WaitingForManualStep", "triggerType": "Schedule", "triggerDetails": details,
        "stepExecutions": [manual("check", "WaitingForUser"), manual("confirm", "Pending")],
    });
    let run = row(&pool, "RunbookExecution", run).await?;

    let engine = server.state.engine();
    let nobody = InteractionProps::root();
    for (step, then) in [("check", "WaitingForManualStep"), ("confirm", "Completed")] {
        engine
            .complete_or_skip_manual_step(
                run,
                project,
                step,
                ManualStepAction::Complete,
                None,
                &nobody,
                None,
                Utc::now(),
            )
            .await?;
        engine.run_execution(run, Utc::now()).await?;
        let row = server.row(run).await?;
        assert_eq!(row["status"], then, "{row}");
        assert_eq!(row["triggerType"], "Schedule", "{row}");
        assert_eq!(row["triggerDetails"], details, "{row}");
    }
    Ok(())
}

/// A person's run names the person and says no more; a webhook's says the address that called.
#[tokio::test]
async fn a_run_says_who_or_what_address_asked_for_it() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    let someone = json!({ "name": "Someone", "email": "someone@example.com", "slug": "someone" });
    let someone = row(&pool, "User", someone).await?;
    let key = generate_webhook_secret_key();
    let step = json!({ "id": "check", "title": "Check", "type": "Manual" });
    let runbook = Runbook {
        id: Uuid::new_v4(),
        project_id: project,
        name: "Restart the API".to_owned(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: Some(key.clone()),
        steps: read_runbook_steps(Some(&json!([step]))),
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    server.state.store().upsert_runbook(&runbook).await?;
    let person = Request::post(format!("/runbook/run/{}", runbook.id))
        .header("x-user-id", someone.to_string())
        .header("x-project-id", project.to_string())
        .header("x-permissions", "runbook:execute");
    let webhook = || Request::post(format!("/runbook/webhook/{}/{key}", runbook.id));
    let from_an_address = webhook().header("x-forwarded-for", "203.0.113.7");

    for (request, trigger, details, by) in [
        (person, "Manual", Value::Null, json!(someone)),
        (
            from_an_address,
            "Webhook",
            json!({ "callerIp": "203.0.113.7" }),
            Value::Null,
        ),
        (webhook(), "Webhook", Value::Null, Value::Null),
    ] {
        let response = server
            .state
            .router()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let run: Uuid = answer["runbookExecutionId"]
            .as_str()
            .ok_or("no run")?
            .parse()?;
        // As it is started, and once a worker has had it and it waits for a person.
        for expected in ["Scheduled", "WaitingForManualStep"] {
            let row = server.row(run).await?;
            assert_eq!(row["status"], expected, "{row}");
            assert_eq!(row["triggerType"], trigger, "{row}");
            assert_eq!(row["triggerDetails"], details, "{row}");
            assert_eq!(row["triggeredByUserId"], by, "{row}");
            server.state.engine().run_execution(run, Utc::now()).await?;
        }
        // Nothing to say is no value at all, not a value that is null.
        let is_empty: bool = sqlx::query_scalar(
            r#"SELECT "triggerDetails" IS NULL FROM "RunbookExecution" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&pool)
        .await?;
        assert_eq!(is_empty, details.is_null());
    }
    Ok(())
}
