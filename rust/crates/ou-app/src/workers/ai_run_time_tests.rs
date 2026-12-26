//! How long an investigation may take on the workers' queue (#18239): as long as its own time
//! limit says, whatever the queue's lock says; and one that is cut off says no longer that it is
//! alive, so that it is found and tried again. When the server shuts down, one that is at work is
//! handed back, and one that has ended is brought through its last steps (#18003).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::run_queue::send_to_workers;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    settle_stale_runs, AIAgentRunLimits, AIRunLane, AIRunStopReason, AIRunTimeLimitSource,
    AiRunLimitsSource, LLMToolCall, QueuedAiRun, QueuedRunServices, StopReason,
    AI_CONFIDENCE_CLASSIFICATION_FEATURE, AI_INVESTIGATION_TLDR_FEATURE,
};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_case_ai_runs::CaseRunServices;
use ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter;
use ou_workers::consumers::ai_investigation::RUN_AI_INVESTIGATION_JOB_NAME;
use ou_workers::queues::QueueName;
use ou_workers::{
    DriverSettings, ExecutorDeps, JobProcessOutcome, NamedJobRequest, WorkerConfig, WorkerError,
    WorkerRunReport, WorkerRuntime,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::register_live_ai_investigation_consumer;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const FOUND: &str = "**Summary** — checkout fails since its pool is exhausted.";
const MINUTE: Duration = Duration::from_secs(60);

/// Moves the clock of the workers and of the heartbeats, which is not the one a run reads its own
/// time from.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

/// A model that takes `takes` to answer, or never does. Offered tools, it reads the monitors first
/// when it `reads`.
#[derive(Debug)]
struct Model {
    takes: Option<Duration>,
    reads: bool,
    asked: Notify,
    /// Told that it is asked to sum its report up, where it waits with that until it is let go.
    asked_to_sum_up: Option<Notify>,
    let_go: Notify,
}

impl Model {
    fn new(takes: Option<Duration>, reads: bool) -> Arc<Self> {
        Arc::new(Self {
            takes,
            reads,
            asked: Notify::new(),
            asked_to_sum_up: None,
            let_go: Notify::new(),
        })
    }
}

#[async_trait]
impl ProjectLlm for Model {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut tool_calls = None;
        let content = match request.feature.as_str() {
            AI_INVESTIGATION_TLDR_FEATURE => {
                if let Some(asked) = &self.asked_to_sum_up {
                    asked.notify_one();
                    self.let_go.notified().await;
                }
                "The pool is exhausted."
            }
            AI_CONFIDENCE_CLASSIFICATION_FEATURE => "NO_CODE_FIX",
            _ => {
                self.asked.notify_one();
                match self.takes {
                    Some(takes) => pass(takes).await,
                    None => std::future::pending().await,
                }
                if self.reads && request.tools.is_some() {
                    // A run whose own time is a millisecond is past it now.
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    tool_calls = Some(vec![LLMToolCall {
                        id: "call-1".to_string(),
                        name: "query_monitors".to_string(),
                        arguments: Map::new(),
                        arguments_parse_error: None,
                    }]);
                    ""
                } else {
                    FOUND
                }
            }
        };
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 100;
        log.model_name = Some("project-model".to_string());
        let stop_reason = match tool_calls {
            Some(_) => StopReason::ToolUse,
            None => StopReason::Stop,
        };
        Ok(AiLogResponse {
            content: content.to_string(),
            tool_calls,
            stop_reason: Some(stop_reason),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The limits per run of the project.
#[derive(Debug)]
struct Limits(AIAgentRunLimits);

#[async_trait]
impl AiRunLimitsSource for Limits {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        self.0.clone()
    }

    fn settings_url(
        &self,
        _project_id: &str,
        _reason: AIRunStopReason,
        _limits: &AIAgentRunLimits,
    ) -> Option<String> {
        None
    }
}

/// A worker whose queue holds `run`, with `model` and `limits`.
async fn worker_with(
    pool: &PgPool,
    run: Uuid,
    model: &Arc<Model>,
    limits: AIAgentRunLimits,
) -> TestResult<Arc<WorkerRuntime>> {
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let worker = Arc::new(WorkerRuntime::in_memory(WorkerConfig::from_env(&env)));
    worker.open_boot_gate(true, true)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(16));
    let services = CaseRunServices {
        runs: QueuedRunServices {
            pool: pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(Limits(limits)),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        },
        deps: ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache),
        starter: Arc::new(EngineOneStepRunStarter::new(service)),
    };
    register_live_ai_investigation_consumer(&worker, services, None);
    worker
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::AIInvestigation,
            RUN_AI_INVESTIGATION_JOB_NAME,
            json!({ "runId": run.to_string() }),
        ))
        .await?;
    Ok(worker)
}

/// The incident of a project, with an investigation that waits for a worker, and the worker.
struct Queued {
    pool: PgPool,
    incident: Uuid,
    run: Uuid,
    worker: Arc<WorkerRuntime>,
}

impl Queued {
    async fn new(pool: PgPool, model: &Arc<Model>, limits: AIAgentRunLimits) -> TestResult<Self> {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi")
               VALUES (1, 'Shop', 'shop', TRUE) RETURNING "_id""#,
        )
        .fetch_one(&pool)
        .await?;
        let state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
               VALUES (1, $1, 'Identified', 'identified', '#ef4444', 1, TRUE) RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let severity: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let incident: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Checkout is down', 'checkout', $2, $3) RETURNING "_id""#,
        )
        .bind(project)
        .bind(state)
        .bind(severity)
        .fetch_one(&pool)
        .await?;
        let run: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
               VALUES (1, $1, 'Investigation', 'Queued', $2) RETURNING "_id""#,
        )
        .bind(project)
        .bind(incident)
        .fetch_one(&pool)
        .await?;

        let worker = worker_with(&pool, run, model, limits).await?;
        Ok(Self {
            pool,
            incident,
            run,
            worker,
        })
    }

    /// The same run on another server, which has the limits of a new project.
    async fn on_another_server(&self, model: &Arc<Model>) -> TestResult<Self> {
        let limits = AIAgentRunLimits::default();
        Ok(Self {
            pool: self.pool.clone(),
            incident: self.incident,
            run: self.run,
            worker: worker_with(&self.pool, self.run, model, limits).await?,
        })
    }

    /// Every step of the run: what it was, and what is said of it.
    async fn activity(&self) -> TestResult<Vec<(String, Value)>> {
        Ok(sqlx::query_as(
            r#"SELECT "eventType", COALESCE("resultSummary", 'null'::jsonb) FROM "AIRunEvent"
                WHERE "aiRunId" = $1 ORDER BY sequence"#,
        )
        .bind(self.run)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Takes the run's job as a worker of the queue does; whether it was done to its end.
    async fn work(&self) -> TestResult<bool> {
        let outcome = self
            .worker
            .process_next_job(QueueName::AIInvestigation)
            .await?;
        Ok(matches!(
            outcome,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ))
    }

    /// Works its queues as the server does, until `shutdown` begins.
    fn serve(&self, shutdown: &Arc<Notify>) -> JoinHandle<Result<WorkerRunReport, WorkerError>> {
        let shutdown = Arc::clone(shutdown);
        tokio::spawn(
            Arc::clone(&self.worker).run(DriverSettings::default(), async move {
                shutdown.notified().await;
            }),
        )
    }

    /// The report under the incident.
    async fn report(&self) -> TestResult<String> {
        let report: Option<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
                WHERE "incidentId" = $1 AND "feedInfoInMarkdown" LIKE '%Investigated automatically%'"#,
        )
        .bind(self.incident)
        .fetch_optional(&self.pool)
        .await?;
        Ok(report.ok_or("no report is posted")?)
    }

    async fn status(&self) -> TestResult<String> {
        Ok(
            sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
                .bind(self.run)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Lets the rules that fix the incident wait for the investigation, as those of a new one do.
    async fn has_its_rules_wait(&self) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationDecision" (version, "projectId", "incidentId", stage, entries)
               SELECT 1, "projectId", "_id", 'WaitingForInvestigation', '[]'::jsonb
                 FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(self.incident)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Where the rules that fix the incident stand.
    async fn rules(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT stage FROM "AutoRemediationDecision" WHERE "incidentId" = $1"#,
        )
        .bind(self.incident)
        .fetch_all(&self.pool)
        .await?)
    }

    /// As if nothing had been heard of the run for longer than a run may be silent.
    async fn falls_silent(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now() - INTERVAL '13 minutes'
                WHERE "_id" = $1"#,
        )
        .bind(self.run)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether the run says it is alive in the next five minutes.
    async fn is_heard_of(&self) -> TestResult<bool> {
        pass(5 * MINUTE).await;
        for _ in 0..20 {
            let is_heard_of: bool = sqlx::query_scalar(
                r#"SELECT "lastHeartbeatAt" > now() - INTERVAL '12 minutes' FROM "AIRun"
                    WHERE "_id" = $1"#,
            )
            .bind(self.run)
            .fetch_one(&self.pool)
            .await?;
            if is_heard_of {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(false)
    }
}

#[tokio::test]
async fn an_investigation_of_thirty_minutes_posts_its_report() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Model::new(Some(30 * MINUTE), false);
    let queued = Queued::new(pool, &model, AIAgentRunLimits::default()).await?;

    assert!(queued.work().await?);

    assert_eq!(queued.status().await?, "Completed");
    let report = queued.report().await?;
    assert!(
        report.contains(FOUND) && !report.contains("time limit"),
        "{report}"
    );
    Ok(())
}

/// The runs of a project take turns (#18700): once one is over, those behind it move up.
#[tokio::test]
async fn the_next_run_of_the_project_is_first_in_turn_once_one_is_over() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Model::new(Some(MINUTE), false);
    let queued = Queued::new(pool, &model, AIAgentRunLimits::default()).await?;
    let next: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
           SELECT 1, "projectId", "runType", status, gen_random_uuid() FROM "AIRun"
            WHERE "_id" = $1 RETURNING "_id""#,
    )
    .bind(queued.run)
    .fetch_one(&queued.pool)
    .await?;
    let waiting = QueuedAiRun::load(&queued.pool, next).await?;
    send_to_workers(&queued.pool, &waiting.ok_or("the next run")?).await?;
    let priority = || {
        sqlx::query_scalar::<_, i32>(
            r#"SELECT priority FROM "ou_jobs" WHERE payload->>'runId' = $1"#,
        )
        .bind(next.to_string())
        .fetch_one(&queued.pool)
    };
    assert_eq!(priority().await?, -1);

    assert!(queued.work().await?);

    assert_eq!(priority().await?, 0);
    Ok(())
}

/// A project may give a run a day: only the run's own limit ends it, here after a read and an
/// answer of twelve hours each.
#[tokio::test]
async fn an_investigation_of_a_day_ends_by_its_own_limit_alone() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Model::new(Some(12 * 60 * MINUTE), true);
    let limits = AIAgentRunLimits {
        max_wall_clock_ms: 1,
        time_limit_source: AIRunTimeLimitSource::Project,
        ..AIAgentRunLimits::default()
    };
    let queued = Queued::new(pool, &model, limits).await?;

    assert!(queued.work().await?);

    assert_eq!(queued.status().await?, "Completed");
    let report = queued.report().await?;
    assert!(
        report.contains(FOUND) && report.contains("this project's time limit"),
        "{report}"
    );
    Ok(())
}

#[tokio::test]
async fn an_investigation_that_is_cut_off_is_found_and_tried_again() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Model::new(None, false);
    let queued = Queued::new(pool, &model, AIAgentRunLimits::default()).await?;
    let worker = Arc::clone(&queued.worker);
    let job =
        tokio::spawn(async move { worker.process_next_job(QueueName::AIInvestigation).await });
    model.asked.notified().await;

    // At work, it says so between its steps too, and is left alone.
    queued.falls_silent().await?;
    assert!(queued.is_heard_of().await?);
    assert_eq!(settle_stale_runs(&queued.pool).await?, 0);

    job.abort();
    assert!(job.await.is_err_and(|end| end.is_cancelled()));
    queued.falls_silent().await?;
    assert!(!queued.is_heard_of().await?);
    assert_eq!(settle_stale_runs(&queued.pool).await?, 1);
    assert_eq!(queued.status().await?, "Queued");
    Ok(())
}

/// The run is completed, and its report is being checked, when the server begins to shut down: no
/// other server takes it up, so this one posts the report, and asks the rules that waited for it.
#[tokio::test]
async fn an_analysis_that_is_done_is_posted_while_the_server_shuts_down() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Arc::new(Model {
        takes: Some(Duration::ZERO),
        reads: false,
        asked: Notify::new(),
        asked_to_sum_up: Some(Notify::new()),
        let_go: Notify::new(),
    });
    let queued = Queued::new(pool, &model, AIAgentRunLimits::default()).await?;
    queued.has_its_rules_wait().await?;
    let shutdown = Arc::new(Notify::new());
    let server = queued.serve(&shutdown);
    if let Some(asked) = &model.asked_to_sum_up {
        asked.notified().await;
    }
    assert_eq!(queued.status().await?, "Completed");
    assert!(queued.report().await.is_err());

    shutdown.notify_one();
    let mut has_begun = queued.worker.shutdown_begun();
    has_begun.wait_for(|has_begun| *has_begun).await?;
    // Long enough for the run to be found over, and not handed back.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(queued.rules().await?, ["WaitingForInvestigation"]);
    model.let_go.notify_one();

    let worked = server.await??;
    assert!(worked.unfinished.is_empty(), "{:?}", worked.unfinished);
    assert_eq!(queued.status().await?, "Completed");
    assert!(queued.report().await?.contains(FOUND));
    assert_eq!(queued.rules().await?, ["Evaluated"]);
    Ok(())
}

/// One that is still at work then is handed back at once, for another server to begin it anew: the
/// shutdown does not wait for a model that never answers. Its activity says what became of the
/// step it was in, and the run is on its way to the other servers.
#[tokio::test]
async fn a_run_that_is_at_work_is_handed_back_as_the_server_shuts_down() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let model = Model::new(None, false);
    let queued = Queued::new(pool, &model, AIAgentRunLimits::default()).await?;
    let shutdown = Arc::new(Notify::new());
    let server = queued.serve(&shutdown);
    model.asked.notified().await;

    shutdown.notify_one();
    let worked = server.await??;
    assert!(worked.unfinished.is_empty(), "{:?}", worked.unfinished);
    let (status, handed_back): (String, Option<i32>) =
        sqlx::query_as(r#"SELECT status, "handedBackCount" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(queued.run)
            .fetch_one(&queued.pool)
            .await?;
    assert_eq!((status.as_str(), handed_back), ("Queued", Some(1)));
    assert!(queued.report().await.is_err());

    let activity = queued.activity().await?;
    let [.., (open, _), (end, said)] = &activity[..] else {
        return Err(format!("too few steps: {activity:?}").into());
    };
    assert_eq!(
        (open.as_str(), end.as_str()),
        ("LlmCallStarted", "AttemptEnded")
    );
    assert_eq!(
        said["attemptEnd"],
        json!({ "outcome": "HandedBack", "failureKind": "ServerStopped" })
    );
    let sent: Vec<String> = sqlx::query_scalar(
        r#"SELECT payload ->> 'runId' FROM "ou_jobs"
            WHERE queue = 'AIInvestigation' AND status = 'queued' AND available_at <= now()"#,
    )
    .fetch_all(&queued.pool)
    .await?;
    assert_eq!(sent, [queued.run.to_string()]);

    // Another server begins it anew, and what it does stands behind the end of the first attempt.
    let answers = Model::new(Some(Duration::ZERO), false);
    let other = queued.on_another_server(&answers).await?;
    assert!(other.work().await?);
    assert_eq!(other.status().await?, "Completed");
    assert!(other.report().await?.contains(FOUND));
    let goes_on = other.activity().await?;
    assert_eq!(goes_on[..activity.len()], activity[..]);
    assert!(goes_on.len() > activity.len(), "{goes_on:?}");
    Ok(())
}
