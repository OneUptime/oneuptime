//! What started a run, from each thing that starts one to the script that reads it (#16982): the
//! run says it in Node's words, its script is told it, and working the run changes nothing of it.
//! The audit log is told of each start once, and whose doing it was (#17318).

use super::test_support::run_in;
use super::PgWorkflowRunbookBackend;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, SecondsFormat, Utc};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    AuditUpdate, InteractionProps, PgService, PgServiceConfig, RecordingAuditEmitter,
    SqlxPgExecutor,
};
use ou_domain_incidents::rules::{apply_runbook_rules, RuleRecordKind};
use ou_domain_security::playbook::engine::execute_run;
use ou_runbook::{
    build_router, ManualStepAction, PgRunbookStore, RegisteredRunner, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookServerState, RunbookStepExecutionStatus, RunbookTriggerType,
    RunnerCapabilitySet, RunnerConnectionStatus, StartRunbookRequest,
};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use ou_workflow::{RunbookStartBackend, RunbookStartRequest};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const RUNNER_KEY: &str = concat!("key-of-", "the-projects-runner");

/// A row of `table` holding `columns`, written as the database holds it: its id.
async fn row(pool: &PgPool, table: &str, columns: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let mut row = columns.as_object().cloned().unwrap_or_default();
    row.insert("_id".to_string(), json!(id));
    row.insert("version".to_string(), json!(1));
    let names: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let names = names.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(pool)
        .await?;
    Ok(id)
}

/// A project's runbook, whose one script runs on the project's Runner.
struct World {
    pool: PgPool,
    service: Arc<PgService>,
    audit: Arc<RecordingAuditEmitter>,
    project: Uuid,
    runbook: Uuid,
    runner: Uuid,
    engine: Arc<RunbookExecutionEngine>,
    routes: Router,
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        crate::workers::ensure_queue(pool).await?;
        let project = row(pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
        let store = Arc::new(PgRunbookStore::new(pool.clone()));
        let runner = RegisteredRunner {
            id: Uuid::new_v4(),
            project_id: Some(project),
            key: RUNNER_KEY.to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: false,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        };
        store.upsert_runner(&runner).await?;
        let script = r#"[ "$ONEUPTIME_TRIGGER" = Manual ] && restart-api"#;
        let step = json!({
            "id": "restart", "title": "Restart", "type": "Bash", "order": 1,
            "config": { "script": script, "agentId": runner.id },
        });
        let runbook = json!({
            "projectId": project, "name": "Restart the API", "slug": "restart-the-api",
            "isEnabled": true, "steps": [step],
        });
        let runbook = row(pool, "Runbook", runbook).await?;
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let state = RunbookServerState::new(Arc::clone(&engine)).with_pg_store(store);
        let audit = Arc::new(RecordingAuditEmitter::default());
        let config = PgServiceConfig {
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Ok(Self {
            pool: pool.clone(),
            service: Arc::new(PgService::new(executor, config)),
            audit,
            project,
            runbook,
            runner: runner.id,
            engine,
            routes: build_router(Arc::new(state)),
        })
    }

    /// What the workers' jobs work with.
    fn deps(&self) -> ExecutorDeps {
        ExecutorDeps::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::new(LocalCacheBackend::new(16)),
        )
    }

    /// An incident of the project, and a rule that runs the runbook for it.
    async fn incident_with_a_rule(&self) -> TestResult<Uuid> {
        let project = self.project;
        let state = json!({
            "projectId": project, "name": "Created", "slug": "created", "color": "#ef4444",
            "isCreatedState": true, "order": 1,
        });
        let severity = json!({
            "projectId": project, "name": "Critical", "slug": "critical", "color": "#ef4444",
            "order": 1,
        });
        let incident = json!({
            "projectId": project, "title": "The API is down", "slug": "the-api-is-down",
            "currentIncidentStateId": row(&self.pool, "IncidentState", state).await?,
            "incidentSeverityId": row(&self.pool, "IncidentSeverity", severity).await?,
            "incidentNumber": 1, "incidentNumberWithPrefix": "INC-1",
        });
        let incident = row(&self.pool, "Incident", incident).await?;
        let rule = json!({
            "projectId": project, "name": "Restart it", "isEnabled": true,
            "triggerEntityType": "Incident",
        });
        let rule = row(&self.pool, "RunbookRule", rule).await?;
        sqlx::query(
            r#"INSERT INTO "RunbookRuleRunbook" ("runbookRuleId", "runbookId") VALUES ($1, $2)"#,
        )
        .bind(rule)
        .bind(self.runbook)
        .execute(&self.pool)
        .await?;
        Ok(incident)
    }

    /// A case, and a queued run on it of a playbook that runs the runbook: both ids.
    async fn case_with_a_playbook_run(&self) -> TestResult<(Uuid, Uuid)> {
        let project = self.project;
        let status = json!({
            "projectId": project, "name": "Open", "slug": "open", "color": "#dc2626", "order": 1,
        });
        let priority = json!({
            "projectId": project, "name": "High", "slug": "high", "color": "#dc2626", "order": 1,
        });
        let case = json!({
            "projectId": project, "title": "Suspicious sign-ins",
            "caseNumber": 12, "caseNumberWithPrefix": "CASE-12",
            "securityCaseStatusId": row(&self.pool, "SecurityCaseStatus", status).await?,
            "securityCasePriorityId": row(&self.pool, "SecurityCasePriority", priority).await?,
        });
        let case = row(&self.pool, "SecurityCase", case).await?;
        let steps = json!([{
            "id": "run", "action": "Run Runbook", "title": "Restart the API",
            "config": { "runbookId": self.runbook },
        }]);
        let playbook = json!({
            "projectId": project, "name": "Contain host", "isEnabled": true, "trigger": "Manual",
            "steps": steps,
        });
        let run = json!({
            "projectId": project, "securityCaseId": case, "playbookName": "Contain host",
            "securityPlaybookId": row(&self.pool, "SecurityPlaybook", playbook).await?,
            "status": "Queued", "trigger": "Manual", "steps": steps, "currentStepIndex": 0,
        });
        Ok((case, row(&self.pool, "SecurityPlaybookRun", run).await?))
    }

    /// Starts the runbook the way `trigger` does, for `incident` where the run is for one, as the
    /// doing of `person`: what the run says of its start.
    async fn start(
        &self,
        trigger: &str,
        incident: Uuid,
        person: Option<Uuid>,
    ) -> TestResult<Option<Value>> {
        let (pool, project, runbook) = (&self.pool, self.project, self.runbook);
        match trigger {
            // Run Now; a webhook starts a run the same way.
            "Manual" => {
                let store = PgRunbookStore::new(pool.clone());
                let runbook = store.get_runbook(runbook).await?.ok_or("no runbook")?;
                let request = StartRunbookRequest {
                    runbook_id: runbook.id,
                    project_id: project,
                    trigger_type: RunbookTriggerType::Manual,
                    trigger_details: None,
                    inputs_body: None,
                    raw_body_len: None,
                    incident_id: None,
                    alert_id: None,
                    scheduled_maintenance_id: None,
                    triggered_by_user_id: person,
                };
                self.engine.upsert_runbook(runbook);
                self.engine.start_execution(request, Utc::now()).await?;
                Ok(None)
            }
            "Rule" => {
                let kind = RuleRecordKind::Incident;
                let started =
                    apply_runbook_rules(pool, &self.service, kind, project, incident).await?;
                assert_eq!(started, 1);
                Ok(None)
            }
            "SecurityPlaybook" => {
                let (case, run) = self.case_with_a_playbook_run().await?;
                sqlx::query(r#"UPDATE "SecurityPlaybookRun" SET "triggeredByUserId" = $1"#)
                    .bind(person)
                    .execute(pool)
                    .await?;
                execute_run(&self.deps(), run).await?;
                Ok(Some(json!({
                    "securityCaseId": case, "caseNumber": "CASE-12",
                    "playbookName": "Contain host", "playbookRunId": run,
                })))
            }
            "Workflow" => {
                let workflow = Uuid::new_v4().to_string();
                let asked = PgWorkflowRunbookBackend::new(pool.clone(), Arc::clone(&self.service))
                    .start_runbook(
                        RunbookStartRequest {
                            project_id: project.to_string(),
                            runbook_id: runbook.to_string(),
                            workflow_id: workflow.clone(),
                            inputs: None,
                            incident_id: None,
                            alert_id: None,
                        },
                        &run_in(project),
                    )
                    .await?;
                assert!(asked.started, "{asked:?}");
                Ok(Some(json!({ "workflowId": workflow })))
            }
            // For a time no server was there to start it at.
            "Schedule" => {
                let due = Utc::now() - Duration::minutes(30);
                sqlx::query(
                    r#"UPDATE "Runbook"
                       SET "isScheduleEnabled" = TRUE, "scheduleCron" = '0 * * * *',
                           "scheduleNextRunAt" = $2, "scheduleMissedRunPolicy" = 'Run',
                           "scheduleOverlapPolicy" = 'Skip'
                       WHERE "_id" = $1"#,
                )
                .bind(runbook)
                .bind(due)
                .execute(pool)
                .await?;
                let mut registry = DomainExecutorRegistry::ported_only();
                ou_workers::register_executors(&mut registry, &self.deps());
                let job = "Runbook:StartScheduledRuns";
                let spec = find_job_spec(job, false).ok_or("the job is not in the catalog")?;
                let context =
                    WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
                registry.resolve(spec).execute(spec, &context).await?;
                let scheduled_for = due.to_rfc3339_opts(SecondsFormat::Millis, true);
                Ok(Some(
                    json!({ "scheduledFor": scheduled_for, "isCatchUp": true }),
                ))
            }
            // Auto-remediation, or OneUptime AI for a person.
            _ => {
                ou_ai::start_runbook_execution_in_pg(
                    (pool, Some(&self.service)),
                    project,
                    runbook,
                    Some(incident),
                    None,
                    trigger,
                    person,
                )
                .await?;
                Ok(None)
            }
        }
    }

    /// The run that was just started.
    async fn new_run(&self) -> TestResult<Uuid> {
        let new = r#"SELECT "_id" FROM "RunbookExecution" WHERE "status" = 'Scheduled'"#;
        Ok(sqlx::query_scalar(new).fetch_one(&self.pool).await?)
    }

    /// Has the project's Runner carry out the script it is sent, which goes well or fails: the job.
    async fn carry_out(&self, goes_well: bool) -> TestResult<Value> {
        let taken = self.answer_runner("claim-next-job", json!({})).await?;
        let job = taken["job"]["jobId"].as_str().ok_or("no job")?;
        let result = json!({
            "success": goes_well, "output": "ok", "exitCode": i32::from(!goes_well),
        });
        self.answer_runner(&format!("job/{job}/result"), result)
            .await?;
        Ok(taken["job"].clone())
    }

    /// What the run's row says of its start.
    async fn start_of(&self, run: Uuid) -> TestResult<(Option<String>, Option<Value>)> {
        Ok(sqlx::query_as(
            r#"SELECT "triggerType", "triggerDetails" FROM "RunbookExecution" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the server answers the project's Runner.
    async fn answer_runner(&self, path: &str, mut body: Value) -> TestResult<Value> {
        body["agentId"] = json!(self.runner);
        body["agentKey"] = json!(RUNNER_KEY);
        let request = Request::post(format!("/runner-ingest/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.routes.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        Ok(answer)
    }

    /// Every start of a run in the audit log, the first first: the run, and the person whose doing
    /// it was, or none where it was OneUptime's.
    fn starts_in_audit_log(&self) -> Vec<(String, Option<String>)> {
        let entries = self.audit.events().into_iter();
        let starts = entries.filter(|entry| entry.table_name == "RunbookExecution");
        starts
            .map(|entry| {
                assert_eq!(entry.operation, "create", "{entry:?}");
                assert_eq!(entry.tenant_id, Some(self.project.to_string()), "{entry:?}");
                let kind = if entry.user_id.is_some() {
                    "User"
                } else {
                    "System"
                };
                assert_eq!(entry.actor_type, kind, "{entry:?}");
                (entry.record_id, entry.user_id)
            })
            .collect()
    }

    /// Works the run that was just started, by `trigger`: its row says so, with `details`, before
    /// and after, and its script is told. In the audit log it is the doing of `person`, or of
    /// OneUptime, and stays the last start there: that the run went on is in no entry.
    async fn started_by(
        &self,
        trigger: &str,
        details: Option<Value>,
        person: Option<Uuid>,
    ) -> TestResult {
        let run = self.new_run().await?;
        let start = (Some(trigger.to_string()), details);
        assert_eq!(self.start_of(run).await?, start);
        let starts = self.starts_in_audit_log();
        let whose = person.map(|person| person.to_string());
        assert_eq!(starts.last(), Some(&(run.to_string(), whose)), "{trigger}");

        self.engine.run_execution(run, Utc::now()).await?;
        let job = self.carry_out(true).await?;
        assert_eq!(job["trigger"], json!(trigger), "{job}");
        let ended = self.engine.run_execution(run, Utc::now()).await?;
        assert_eq!(ended.status, RunbookExecutionStatus::Completed);
        assert_eq!(self.start_of(run).await?, start);
        assert_eq!(self.starts_in_audit_log(), starts, "{trigger}");
        let went_on = |entry: &AuditUpdate| entry.event.table_name == "RunbookExecution";
        assert!(!self.audit.updates().iter().any(went_on), "{trigger}");
        Ok(())
    }
}

#[tokio::test]
async fn whatever_starts_a_run_is_what_its_script_and_its_row_say() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let incident = world.incident_with_a_rule().await?;
    let user = json!({ "email": "ann@example.com", "slug": "ann" });
    let ann = row(&pool, "User", user).await?;
    let team = json!({ "projectId": world.project, "name": "Owners", "slug": "owners" });
    let member = json!({
        "projectId": world.project, "teamId": row(&pool, "Team", team).await?, "userId": ann,
        "hasAcceptedInvitation": true,
    });
    row(&pool, "TeamMember", member).await?;
    let starts = [
        ("Rule", None),
        // By itself, and once a person approved it.
        ("AutoRemediation", None),
        ("AutoRemediation", Some(ann)),
        ("AI", Some(ann)),
        ("SecurityPlaybook", Some(ann)),
        ("Workflow", None),
        ("Schedule", None),
    ];
    for (trigger, person) in starts {
        let details = world.start(trigger, incident, person).await?;
        world.started_by(trigger, details, person).await?;
    }
    assert_eq!(world.starts_in_audit_log().len(), starts.len());
    Ok(())
}

/// `requireApproval` asks for an approval after its step, as steps did before an approval moved to
/// the step it guards. Whatever starts a run, it waits before the next step, also where the step
/// before it failed and may fail, and after the last step it waits once more (#18627).
#[tokio::test]
async fn an_approval_after_a_step_is_asked_before_the_next_whatever_starts_the_run() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let incident = world.incident_with_a_rule().await?;
    let step = |script: &str, order: i64| {
        json!({
            "title": script, "type": "Bash", "order": order,
            "requireApproval": true, "continueOnFailure": true,
            "config": { "script": script, "agentId": world.runner },
        })
    };
    sqlx::query(r#"UPDATE "Runbook" SET "steps" = $1"#)
        .bind(json!([step("restart", 2), step("check", 1)]))
        .execute(&pool)
        .await?;
    for (trigger, check_goes_well) in [
        ("Schedule", false),
        ("Schedule", true),
        ("AutoRemediation", false),
        ("AutoRemediation", true),
        ("Rule", false),
        ("SecurityPlaybook", false),
        ("Workflow", false),
        ("Manual", false),
    ] {
        world.start(trigger, incident, None).await?;
        let run = world.new_run().await?;
        let check = if check_goes_well {
            "Completed"
        } else {
            "Failed"
        };
        for (script, goes_well, then) in [
            (
                "check",
                check_goes_well,
                [check, "WaitingForUser", "Pending"],
            ),
            ("restart", true, [check, "Completed", "WaitingForUser"]),
        ] {
            world.engine.run_execution(run, Utc::now()).await?;
            let job = world.carry_out(goes_well).await?;
            assert_eq!(job["script"], script, "{trigger}");
            let waits = world.engine.run_execution(run, Utc::now()).await?;
            let states = waits.step_executions;
            let statuses: Vec<&str> = states
                .iter()
                .map(|state| state.status.as_wire_str())
                .collect();
            assert_eq!(statuses, then, "{trigger}");
            let asked = states
                .iter()
                .find(|state| state.status == RunbookStepExecutionStatus::WaitingForManualStep)
                .ok_or("the run waits for nobody")?;
            world
                .engine
                .complete_or_skip_manual_step(
                    run,
                    world.project,
                    &asked.step.id,
                    ManualStepAction::Complete,
                    None,
                    &InteractionProps::root(),
                    None,
                    Utc::now(),
                )
                .await?;
        }
        let ended = world.engine.run_execution(run, Utc::now()).await?;
        assert_eq!(ended.status, RunbookExecutionStatus::Completed, "{trigger}");
        let last = ended.step_executions.last();
        let last = last.map(|state| state.step.name.as_str());
        assert_eq!(last, Some("Approve the result"), "{trigger}");
    }
    Ok(())
}

/// Regression test for `#21717`: `RunbookExecutionEngine::start_execution` backed by PostgreSQL +
/// `PgRunbookQueueDispatcher` writes the `RunbookExecution` row and its `Runbook:Execute` job in
/// a single transaction, audits every committed start, and rolls back cleanly with no orphaned
/// row or audit entry if `ou_jobs` rejects the enqueue.
#[tokio::test]
async fn pg_backed_engine_start_writes_run_and_job_in_one_transaction_and_audits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let queue = Arc::new(ou_runbook::PgRunbookQueueDispatcher::new(
        ou_jobs::PgJobQueue::new(pool.clone()),
    ));
    let engine = RunbookExecutionEngine::new(
        queue,
        Arc::new(ou_runbook::DefaultWorkerStepExecutor::default()),
    )
    .with_pg_store(Arc::clone(&store));
    engine.set_records(Arc::clone(&world.service));
    let rb = store
        .get_runbook(world.runbook)
        .await?
        .ok_or("no runbook")?;
    engine.upsert_runbook(rb);

    let req = || StartRunbookRequest {
        runbook_id: world.runbook,
        project_id: world.project,
        trigger_type: RunbookTriggerType::Webhook,
        trigger_details: None,
        inputs_body: None,
        raw_body_len: None,
        incident_id: None,
        alert_id: None,
        scheduled_maintenance_id: None,
        triggered_by_user_id: None,
    };

    // 1. Committed start inserts both RunbookExecution and ou_jobs row and audits the start.
    let started = engine.start_execution(req(), Utc::now()).await?;
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "queue" = 'Runbook' AND "payload" ->> 'runbookExecutionId' = $1"#,
    )
    .bind(started.id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued, 1);
    assert_eq!(world.starts_in_audit_log().len(), 1);

    // 2. When ou_jobs rejects the enqueue, the transaction rolls back cleanly.
    sqlx::query(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#)
        .execute(&pool)
        .await?;
    let err = engine.start_execution(req(), Utc::now()).await;
    assert!(
        matches!(err, Err(ou_runbook::EngineError::QueueDispatchFailed(_))),
        "expected QueueDispatchFailed, got: {err:?}"
    );
    let total_runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(world.runbook)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        total_runs, 1,
        "failed enqueue must roll back the RunbookExecution insert"
    );
    assert_eq!(world.starts_in_audit_log().len(), 1);
    Ok(())
}
