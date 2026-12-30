//! Who started a run, moved it along or cancelled it is in the audit log (#17318): an entry by the
//! person or the API key that asked, about the run. What a run does by itself, and what did not
//! happen, is in none.

use crate::run_access_pg_tests::{api_key, ask_with, member, row, Grant, SECRET};
use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::{
    AuditEvent, AuditUpdate, InMemoryPgExecutor, InteractionProps, PgService, PgServiceConfig,
    RecordingAuditEmitter,
};
use ou_runbook::{
    build_router, read_runbook_steps, DefaultWorkerStepExecutor, EngineError, ManualStepAction,
    PgRunbookStore, QueuedRunbookJob, Runbook, RunbookExecution, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookJobExecutor, RunbookQueueDispatcher, RunbookServerState,
    RunbookTriggerType, StartRunbookRequest,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::{Arc, OnceLock, Weak};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What `engine` tells the audit log from now on.
pub(crate) fn audit_log_of(engine: &RunbookExecutionEngine) -> Arc<RecordingAuditEmitter> {
    let audit = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(audit.clone()),
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    engine.set_records(Arc::new(service));
    audit
}

/// Whose an entry about a run says it is: the kind of caller, the person, and the API key's name.
fn by(event: &AuditEvent) -> (&str, Option<&str>, Option<&str>) {
    let (person, key) = (event.user_id.as_deref(), event.api_key_name.as_deref());
    (&event.actor_type, person, key)
}

/// The steps an entry says were changed, by their place in the run, and how they stand now.
fn changed_steps(entry: &AuditUpdate) -> Vec<(usize, &str)> {
    let before = entry.before["stepExecutions"].as_array();
    let after = &entry.after["stepExecutions"];
    let steps = before.into_iter().flatten().enumerate();
    let changed = steps.filter(|(at, was)| after[at] != **was);
    changed
        .map(|(at, _)| (at, after[at]["status"].as_str().unwrap_or_default()))
        .collect()
}

/// A run that waits at the first of two manual steps, started by nobody.
async fn waiting_run(engine: &RunbookExecutionEngine) -> TestResult<RunbookExecution> {
    let runbook = Runbook {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Fail over the database".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: read_runbook_steps(Some(&json!([
            { "id": "check", "title": "Check the replica", "type": "Manual" },
            { "id": "tell", "title": "Tell the customers", "type": "Manual" },
        ]))),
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
    engine.upsert_runbook(runbook);
    let run = engine.start_execution(request, Utc::now()).await?;
    let run = engine.run_execution(run.id, Utc::now()).await?;
    assert_eq!(run.status, RunbookExecutionStatus::WaitingForManualStep);
    Ok(run)
}

/// Completes the step `run` waits at, for `person`.
async fn complete(
    engine: &RunbookExecutionEngine,
    run: &RunbookExecution,
    person: Uuid,
) -> Result<RunbookExecution, EngineError> {
    engine
        .complete_or_skip_manual_step(
            run.id,
            run.project_id,
            "check",
            ManualStepAction::Complete,
            None,
            &InteractionProps::root_for_person(person),
            None,
            Utc::now(),
        )
        .await
}

/// What was asked for and did not happen is in no entry: a step whose run could not be queued, for
/// the run waits for its person again, and what another project's caller was refused.
#[tokio::test]
async fn what_did_not_happen_to_a_run_is_not_in_the_audit_log() -> TestResult {
    let (engine, queue) = RunbookExecutionEngine::in_memory();
    let run = waiting_run(&engine).await?;
    let audit = audit_log_of(&engine);
    let person = Uuid::new_v4();

    queue.fail_next_enqueue("the queue does not answer");
    let refused = complete(&engine, &run, person).await;
    assert!(
        matches!(refused, Err(EngineError::QueueDispatchFailed(_))),
        "{refused:?}"
    );
    let stranger = InteractionProps::root_for_person(person);
    let refused = engine
        .cancel_execution(run.id, Uuid::new_v4(), &stranger, Utc::now())
        .await;
    assert!(
        matches!(refused, Err(EngineError::ProjectMismatch)),
        "{refused:?}"
    );
    assert!(audit.events().is_empty() && audit.updates().is_empty());

    // They act once more, and that is told, with the step as it was and as it is.
    let done = complete(&engine, &run, person).await?;
    let entries = audit.updates();
    let [entry] = &entries[..] else {
        return Err(format!("not one entry: {entries:?}").into());
    };
    assert_eq!(
        by(&entry.event),
        ("User", Some(person.to_string().as_str()), None)
    );
    assert_eq!(entry.event.record_id, run.id.to_string());
    assert_eq!(entry.event.tenant_id, Some(run.project_id.to_string()));
    let steps = |run: &RunbookExecution| json!({ "stepExecutions": run.step_executions });
    assert_eq!(json!(entry.before), steps(&run));
    assert_eq!(json!(entry.after), steps(&done));
    assert!(entry.include_columns.is_empty());
    Ok(())
}

/// A queue that takes no job, whose run somebody else cancels before it says so.
#[derive(Debug, Default)]
struct CancelledMeanwhile {
    engine: OnceLock<Weak<RunbookExecutionEngine>>,
}

#[async_trait]
impl RunbookQueueDispatcher for CancelledMeanwhile {
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String> {
        let Some(engine) = self.engine.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let run = engine
            .get_execution(job.runbook_execution_id)
            .ok_or("the run is gone")?;
        let nobody = InteractionProps::root();
        engine
            .cancel_execution(run.id, run.project_id, &nobody, Utc::now())
            .await
            .map_err(|error| error.to_string())?;
        Err("the queue does not answer".to_string())
    }
}

/// What somebody did to a step is told although its run could not be queued, once it cannot be
/// taken back either.
#[tokio::test]
async fn a_step_that_cannot_be_taken_back_is_in_the_audit_log() -> TestResult {
    let queue = Arc::new(CancelledMeanwhile::default());
    let steps = Arc::new(DefaultWorkerStepExecutor::default());
    let engine = Arc::new(RunbookExecutionEngine::new(queue.clone(), steps));
    let run = waiting_run(&engine).await?;
    let audit = audit_log_of(&engine);
    let _ = queue.engine.set(Arc::downgrade(&engine));

    let person = Uuid::new_v4();
    let answered = complete(&engine, &run, person).await;
    assert!(
        matches!(answered, Err(EngineError::QueueDispatchFailed(_))),
        "{answered:?}"
    );
    let (person, entries) = (person.to_string(), audit.updates());
    let told: Vec<_> = entries
        .iter()
        .map(|entry| (by(&entry.event), changed_steps(entry)))
        .collect();
    let expected = [
        (("System", None, None), vec![(1, "Cancelled")]),
        (
            ("User", Some(person.as_str()), None),
            vec![(0, "Completed")],
        ),
    ];
    assert_eq!(told, expected);
    Ok(())
}

/// The runbook routes on a database, and what they tell the audit log.
pub(crate) struct Acme {
    pool: PgPool,
    pub(crate) project: Uuid,
    pub(crate) routes: Router,
    worker: RunbookJobExecutor,
    audit: Arc<RecordingAuditEmitter>,
}

impl Acme {
    pub(crate) async fn new(pool: PgPool) -> TestResult<Self> {
        let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let audit = audit_log_of(&engine);
        let store = Arc::new(PgRunbookStore::new(pool.clone()));
        let settings = PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        };
        let callers = PgAuthResolver::with_signing_key(pool.clone(), settings, SECRET.to_string());
        let state = RunbookServerState::new(Arc::clone(&engine))
            .with_pg_store(Arc::clone(&store))
            .with_auth_resolver(Arc::new(callers));
        Ok(Self {
            pool,
            project,
            routes: build_router(Arc::new(state)),
            worker: RunbookJobExecutor::with_pg_store(engine, store),
            audit,
        })
    }

    /// What `POST /runbook/{path}` answers the caller with this header.
    pub(crate) async fn ask(&self, credential: (&str, &str), path: &str) -> TestResult<Value> {
        let (status, answer) = ask_with(&self.routes, self.project, credential, path).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        Ok(answer)
    }

    /// Has a worker take the run as far as it goes by itself.
    async fn work(&self, run: &str) -> TestResult {
        let run = Uuid::parse_str(run)?;
        self.worker
            .execute_by_id(run)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// The columns of the run's row that an entry tells.
    async fn row(&self, run: &str) -> TestResult<Value> {
        Ok(sqlx::query_scalar(
            r#"SELECT jsonb_build_object('status', "status", 'stepExecutions', "stepExecutions")
               FROM "RunbookExecution" WHERE "_id" = $1::uuid"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Everything a person and an API key ask for on a run's page is one entry of theirs, and tells
/// what is stored. What the run does in between by itself is in none.
#[tokio::test]
async fn whoever_starts_a_run_moves_it_along_or_cancels_it_is_in_the_audit_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(pool).await?;
    let steps = json!([
        { "id": "check", "title": "Check the dashboards", "type": "Manual" },
        { "id": "measure", "title": "Measure the load", "type": "Bash" },
        {
            "id": "restart", "title": "Restart the API", "type": "Bash",
            "requireApprovalBeforeRunning": true,
        },
    ]);
    let runbook = json!({
        "projectId": acme.project, "name": "Restart the API", "slug": "restart-the-api",
        "isEnabled": true, "steps": steps,
    });
    let runbook = row(&acme.pool, "Runbook", runbook).await?;
    let grants = [Grant {
        permission: "RunbookMember",
        is_block: false,
        labels: &[],
    }];
    let person = format!(
        "Bearer {}",
        member(&acme.pool, acme.project, &grants).await?
    );
    let key = api_key(&acme.pool, acme.project, &grants).await?;
    let user: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "User""#)
        .fetch_one(&acme.pool)
        .await?;
    let user = user.to_string();
    let callers = [
        (
            ("authorization", person.as_str()),
            ("User", Some(user.as_str()), None),
        ),
        // The key's name in these tests is the key.
        (
            ("apikey", key.as_str()),
            ("ApiKey", None, Some(key.as_str())),
        ),
    ];

    for (credential, caller) in callers {
        let (starts, changes) = (acme.audit.events().len(), acme.audit.updates().len());
        let started = acme.ask(credential, &format!("run/{runbook}")).await?;
        let run = started["runbookExecutionId"].as_str().ok_or("no run")?;
        let events = acme.audit.events().split_off(starts);
        let [start] = &events[..] else {
            return Err(format!("not one start: {events:?}").into());
        };
        assert_eq!((start.operation.as_str(), by(start)), ("create", caller));
        assert_eq!(start.record_id, run);
        assert_eq!(start.tenant_id, Some(acme.project.to_string()));

        // What is asked for, whether the run goes on after it, and what an entry says of it: the
        // steps it changed, and the run's status where that is what was asked for.
        let asked = [
            ("step/measure/skip", false, vec![(1, "Skipped")]),
            ("step/check/complete", true, vec![(0, "Completed")]),
            ("step/restart/complete", false, vec![(2, "Pending")]),
            ("cancel", false, vec![(2, "Cancelled")]),
        ];
        acme.work(run).await?;
        for (nth, (path, goes_on, changed)) in asked.into_iter().enumerate() {
            acme.ask(credential, &format!("execution/{run}/{path}"))
                .await?;
            let entries = acme.audit.updates().split_off(changes);
            assert_eq!(entries.len(), nth + 1, "{path}");
            let entry = &entries[nth];
            assert_eq!(
                (entry.event.operation.as_str(), by(&entry.event)),
                ("update", caller)
            );
            assert_eq!(entry.event.table_name, "RunbookExecution");
            assert_eq!(entry.event.record_id, run);
            assert_eq!(entry.event.tenant_id, Some(acme.project.to_string()));
            assert_eq!(changed_steps(entry), changed, "{path}");
            let stored = acme.row(run).await?;
            assert_eq!(
                entry.after["stepExecutions"], stored["stepExecutions"],
                "{path}"
            );
            let status = (entry.before.get("status"), entry.after.get("status"));
            if path == "cancel" {
                assert_eq!(entry.include_columns, ["status"]);
                assert_eq!(status, (Some(&json!("Scheduled")), Some(&stored["status"])));
                assert_eq!(stored["status"], "Cancelled");
            } else {
                assert!(entry.include_columns.is_empty());
                assert_eq!(status, (None, None), "{path}");
            }
            if goes_on {
                acme.work(run).await?;
            }
        }
        // The step that was approved says so, and since when.
        let entries = acme.audit.updates().split_off(changes);
        let approved = |columns: &serde_json::Map<String, Value>| {
            columns["stepExecutions"][2]["approvedAt"].is_string()
        };
        assert!(!approved(&entries[2].before) && approved(&entries[2].after));
        assert_eq!(acme.audit.events().len(), starts + 1);
    }
    Ok(())
}
