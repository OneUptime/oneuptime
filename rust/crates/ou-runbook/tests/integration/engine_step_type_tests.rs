//! What a run makes of the steps its runbook holds, whoever wrote them (Node's
//! `RunRunbook.runAutomatedStep` and `RunbookStarter.getStepExecutions`): the seven types a
//! person gives a step are carried out, a step of any other type fails alone, and what is no
//! step is walked past.

use crate::run_access_pg_tests::{api_key, ask_with, row, Grant, SECRET};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_model_hooks::runbook::RUNBOOK_STEP_TYPES;
use ou_runbook::{
    build_router, read_runbook_steps, InMemoryRunbookQueue, PgRunbookStore, Runbook,
    RunbookExecution, RunbookExecutionEngine, RunbookExecutionStatus, RunbookJobExecutor,
    RunbookServerState, RunbookStep, RunbookStepExecutionStatus, RunbookStepType,
    RunbookTriggerType, RunbookVariableRecord, RunnerJob, StartRunbookRequest,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) struct Runs {
    pub(crate) engine: RunbookExecutionEngine,
    pub(crate) project_id: Uuid,
    _queue: Arc<InMemoryRunbookQueue>,
    now: DateTime<Utc>,
}

pub(crate) fn runs() -> Runs {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    Runs {
        engine,
        project_id: Uuid::new_v4(),
        _queue: queue,
        now: Utc::now(),
    }
}

impl Runs {
    /// Starts a runbook that holds `steps` as they are stored, and runs it as far as it goes.
    pub(crate) async fn run(&self, steps: Value) -> TestResult<RunbookExecution> {
        let runbook = Runbook {
            id: Uuid::new_v4(),
            project_id: self.project_id,
            name: "Recover the API".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: read_runbook_steps(Some(&steps)),
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        };
        let request = StartRunbookRequest {
            runbook_id: runbook.id,
            project_id: runbook.project_id,
            trigger_type: RunbookTriggerType::Manual,
            trigger_details: None,
            inputs_body: None,
            raw_body_len: None,
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: None,
        };
        self.engine.upsert_runbook(runbook);
        let started = self.engine.start_execution(request, self.now).await?;
        Ok(self.engine.run_execution(started.id, self.now).await?)
    }
}

impl Runs {
    /// The jobs a run's steps sent to Runners.
    pub(crate) fn jobs_of(&self, run: &RunbookExecution) -> Vec<RunnerJob> {
        run.step_executions
            .iter()
            .filter_map(|state| self.engine.get_job(state.runner_job_id?))
            .collect()
    }
}

/// Every step's status and error, in the order of the run.
pub(crate) fn outcomes(run: &RunbookExecution) -> Vec<(RunbookStepExecutionStatus, Option<&str>)> {
    run.step_executions
        .iter()
        .map(|state| (state.status, state.error_message.as_deref()))
        .collect()
}

/// A stored step of `step_type` that has all any type needs to be carried out.
fn stored_step(step_type: &Value) -> Value {
    json!({
        "id": "work",
        "order": 0,
        "type": step_type,
        "title": "Do the work",
        "config": {
            "script": "return 1;",
            "agentId": Uuid::new_v4().to_string(),
            "host": "db.example.com",
            "username": "deploy",
            "signIn": "{{global.variables.DEPLOY_KEY}}",
            "clusterIdentifier": "prod",
            "resourceAiAgentId": Uuid::new_v4().to_string(),
            "resourceIdentifier": "db-1",
            "externalMcpServerId": Uuid::new_v4().to_string(),
            "serverId": Uuid::new_v4().to_string(),
        },
    })
}

/// #16989: `Kubectl`, `McpProxy` and `ResourceCommand` are of OneUptime AI's own commands. A
/// runbook that names one cannot reach their way to a Runner.
#[tokio::test]
async fn a_run_carries_out_the_types_a_person_gives_a_step_and_no_other() -> TestResult {
    let all = [
        RunbookStepType::Manual,
        RunbookStepType::HttpRequest,
        RunbookStepType::Ai,
        RunbookStepType::JavaScript,
        RunbookStepType::Bash,
        RunbookStepType::Ssh,
        RunbookStepType::Kubernetes,
        RunbookStepType::Kubectl,
        RunbookStepType::McpProxy,
        RunbookStepType::ResourceCommand,
    ];
    let runs = runs();
    runs.engine.upsert_runbook_variable(RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id: runs.project_id,
        runbook_id: None,
        name: "DEPLOY_KEY".to_string(),
        is_secret: true,
        value: None,
        secret_value: Some("a key".to_string()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    });
    let (mut carried_out, mut sent) = (Vec::new(), Vec::new());
    for step_type in all {
        let name = step_type.name();
        assert_eq!(serde_json::to_value(step_type)?, json!(name));
        let run = runs.run(json!([stored_step(&json!(name))])).await?;
        let unknown = format!("Unknown step type: {name}");
        let jobs = runs.jobs_of(&run);
        if outcomes(&run) == [(RunbookStepExecutionStatus::Failed, Some(unknown.as_str()))] {
            assert_eq!(run.status, RunbookExecutionStatus::Failed);
            assert_eq!(
                run.status_message,
                Some(format!("Step \"Do the work\" failed: {unknown}"))
            );
            assert!(jobs.is_empty(), "{name}");
        } else {
            carried_out.push(name);
            sent.extend(jobs.iter().map(|job| job.step_type.name()));
        }
    }
    // Node's RunbookStepType, of which the last three were never a runbook's.
    assert_eq!(
        carried_out,
        [
            "Manual",
            "HttpRequest",
            "AI",
            "JavaScript",
            "Bash",
            "SSH",
            "Kubernetes"
        ]
    );
    assert_eq!(sent, ["JavaScript", "Bash", "SSH", "Kubernetes"]);
    // What a save takes is what a run carries out.
    let mut saved = RUNBOOK_STEP_TYPES.to_vec();
    saved.sort_unstable();
    carried_out.sort_unstable();
    assert_eq!(carried_out, saved);
    Ok(())
}

/// #17046: one step this server does not understand keeps no other from running.
#[tokio::test]
async fn a_step_of_an_unknown_type_fails_alone() -> TestResult {
    let runs = runs();
    let goes_on = |step_type: Value| json!({ "title": "Odd", "type": step_type, "continueOnFailure": true, "config": {} });
    let run = runs
        .run(json!([
            goes_on(json!("Python")),
            goes_on(json!("httprequest")),
            goes_on(json!(7)),
            goes_on(Value::Null),
            { "title": "Odd", "continueOnFailure": true },
            null,
            "restart",
            ["restart"],
            stored_step(&json!("Bash")),
        ]))
        .await?;
    let failed = |message| (RunbookStepExecutionStatus::Failed, Some(message));
    assert_eq!(
        outcomes(&run),
        [
            failed("Unknown step type: Python"),
            failed("Unknown step type: httprequest"),
            failed("Unknown step type: 7"),
            failed("Unknown step type: null"),
            failed("Unknown step type: undefined"),
            (RunbookStepExecutionStatus::WaitingOnRunner, None),
        ]
    );
    assert_eq!(run.status, RunbookExecutionStatus::WaitingOnRunner);

    // The run's copy of the steps keeps what the runbook says.
    let kept: Vec<Value> = run
        .step_executions
        .iter()
        .map(|state| Ok(serde_json::to_value(&state.step)?["type"].take()))
        .collect::<TestResult<_>>()?;
    assert_eq!(
        kept,
        [
            json!("Python"),
            json!("httprequest"),
            json!(7),
            Value::Null,
            Value::Null,
            json!("Bash")
        ]
    );

    // One that may not fail ends the run there, as any step's failure does.
    let run = runs
        .run(json!([{ "title": "Odd", "type": "Python" }, stored_step(&json!("Bash"))]))
        .await?;
    assert_eq!(run.status, RunbookExecutionStatus::Failed);
    assert_eq!(
        run.status_message.as_deref(),
        Some("Step \"Odd\" failed: Unknown step type: Python")
    );
    assert_eq!(
        run.step_executions[1].status,
        RunbookStepExecutionStatus::Pending
    );
    Ok(())
}

#[test]
fn steps_that_are_no_list_are_no_steps() {
    for steps in [
        None,
        Some(Value::Null),
        Some(json!({ "0": stored_step(&json!("Bash")) })),
        Some(json!("Bash")),
        Some(json!([[stored_step(&json!("Bash"))]])),
    ] {
        assert!(read_runbook_steps(steps.as_ref()).is_empty(), "{steps:?}");
    }
}

/// An older editor wrote `"true"`; JavaScript reads that, and any other value, by its truth.
/// The two approvals are on only for `true` itself.
#[test]
fn a_steps_switches_are_read_as_node_reads_them() {
    let read = |name: &str, value: Value| -> Option<RunbookStep> {
        let mut step = stored_step(&json!("Bash"));
        step[name] = value;
        read_runbook_steps(Some(&json!([step]))).pop()
    };
    for (value, goes_on) in [
        (json!(true), true),
        (json!("true"), true),
        (json!("false"), true),
        (json!(1), true),
        (json!(false), false),
        (json!(""), false),
        (json!(0), false),
        (Value::Null, false),
    ] {
        let step = read("continueOnFailure", value.clone());
        assert_eq!(
            step.map(|step| step.continue_on_error),
            Some(goes_on),
            "{value}"
        );
        let is_true = value == json!(true);
        let before = read("requireApprovalBeforeRunning", value.clone());
        assert_eq!(
            before.map(|step| step.require_approval_before_running),
            Some(is_true),
            "{value}"
        );
        let after = read("requireApproval", value.clone());
        assert_eq!(
            after.map(|step| step.require_approval),
            Some(is_true),
            "{value}"
        );
    }
}

/// A step whose script is no text was a step that did nothing and passed: it runs, and fails
/// where such a script fails.
#[tokio::test]
async fn a_script_that_is_no_text_is_sent_as_its_text() -> TestResult {
    let runs = runs();
    for (script, sent) in [
        (json!("echo hello"), Some("echo hello")),
        (json!(5), Some("5")),
        (json!(true), Some("true")),
        (json!(["echo hello"]), Some(r#"["echo hello"]"#)),
        (json!({ "run": "echo" }), Some(r#"{"run":"echo"}"#)),
        (json!(""), None),
        (json!(0), None),
        (json!(false), None),
        (Value::Null, None),
    ] {
        let mut step = stored_step(&json!("Bash"));
        step["config"]["script"] = script.clone();
        let run = runs.run(json!([step])).await?;
        let scripts: Vec<String> = runs
            .jobs_of(&run)
            .into_iter()
            .map(|job| job.script)
            .collect();
        assert_eq!(
            scripts,
            Vec::from_iter(sent.map(str::to_string)),
            "{script}"
        );
        if sent.is_none() {
            assert_eq!(run.status, RunbookExecutionStatus::Completed, "{script}");
        }
    }
    Ok(())
}

/// A runbook written by SQL, or by a newer or an older version, is started by hand all the same:
/// the good step reaches its Runner, whatever stands beside it.
#[tokio::test]
async fn a_runbook_with_odd_steps_is_started_and_runs_the_others() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let state = RunbookServerState::new(engine.clone())
        .with_pg_store(store.clone())
        .with_auth_resolver(Arc::new(resolver));
    let worker = RunbookJobExecutor::with_pg_store(engine, store);
    let app = build_router(Arc::new(state));
    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let grant = Grant {
        permission: "RunbookAdmin",
        is_block: false,
        labels: &[],
    };
    let key = api_key(&pool, project, &[grant]).await?;
    let runner = json!({
        "projectId": project, "name": "Ops", "slug": "ops", "key": "ops-key",
        "canRunRunbooks": true, "isGlobalRunner": false,
    });
    let runner = row(&pool, "Runner", runner).await?;

    let mut good = stored_step(&json!("Bash"));
    good["order"] = json!(9);
    good["config"]["agentId"] = json!(runner);
    let stored = |steps: Value, name: &str| json!({ "projectId": project, "name": name, "slug": name, "isEnabled": true, "steps": steps });
    let odd = json!([
        { "id": "p", "order": 1, "type": "Python", "title": "Odd", "continueOnFailure": "true" },
        null,
        { "id": "n", "order": 2, "title": "Untyped", "continueOnFailure": true, "config": {} },
        good.clone(),
    ]);
    let odd = row(&pool, "Runbook", stored(odd, "odd")).await?;
    let (status, body) = ask_with(&app, project, ("apikey", &key), &format!("run/{odd}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "Scheduled");
    let run: Uuid = body["runbookExecutionId"]
        .as_str()
        .ok_or("no run id")?
        .parse()?;
    worker
        .execute_by_id(run)
        .await
        .map_err(|error| error.to_string())?;
    let (status, steps): (String, Value) = sqlx::query_as(
        r#"SELECT "status", "stepExecutions" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Running", "{steps}");
    let read: Vec<(&Value, &Value)> = steps
        .as_array()
        .into_iter()
        .flatten()
        .map(|state| (&state["status"], &state["errorMessage"]))
        .collect();
    assert_eq!(
        read,
        [
            (&json!("Failed"), &json!("Unknown step type: Python")),
            (&json!("Failed"), &json!("Unknown step type: undefined")),
            (&json!("Running"), &Value::Null),
        ]
    );
    let sent: Vec<String> =
        sqlx::query_scalar(r#"SELECT "stepType" FROM "RunnerJob" WHERE "runbookExecutionId" = $1"#)
            .bind(run)
            .fetch_all(&pool)
            .await?;
    assert_eq!(sent, ["Bash"]);

    // Steps that are no list hold nothing to run, which is said in plain words.
    let none = row(&pool, "Runbook", stored(json!({ "0": good }), "none")).await?;
    let (status, body) = ask_with(&app, project, ("apikey", &key), &format!("run/{none}")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("no steps to run"), "{body}");

    // A run another starter wrote with such a step in it goes on past it.
    let run = json!({
        "projectId": project, "runbookId": odd, "runbookNameSnapshot": "odd",
        "status": "Scheduled", "triggerType": "Rule",
        "stepExecutions": [
            { "step": null, "status": "Pending" },
            { "step": { "id": "p", "title": "Odd", "type": "Python" }, "status": "Pending" },
        ],
    });
    let run = row(&pool, "RunbookExecution", run).await?;
    worker
        .execute_by_id(run)
        .await
        .map_err(|error| error.to_string())?;
    let (status, reason): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "failureReason" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        (
            "Failed",
            Some("Step \"Odd\" failed: Unknown step type: Python")
        )
    );
    Ok(())
}
