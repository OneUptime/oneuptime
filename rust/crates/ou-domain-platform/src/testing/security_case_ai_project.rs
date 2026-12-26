//! A project whose security cases OneUptime AI triages and works, for the tests of both: over a
//! PostgreSQL database, with the server's hooks and its queue, and a language model that answers
//! from a script.

use crate::security_case_ai_runs::{run_security_case, AiStepStarter, CaseRunServices};
use crate::security_case_ingest::{
    record_detections, SecurityDetectionSignal, SOURCE_DETECTION_RULE,
};
use crate::security_signals::entities::SecurityEntity;
use crate::testing::follow_ups::run_follow_ups;
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::security_case_runs::SecurityCaseRun;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{LLMToolCall, PgAiRunLimitsReader, QueuedAiRun, QueuedRunServices, StopReason};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{DbError, PgService};
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::VecDeque;
use std::sync::Arc;
use uuid::Uuid;

/// What a test of these answers.
pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The model every answer names.
pub const MODEL: &str = "scripted-model";

/// What the model answers one call with.
#[derive(Debug, Clone)]
pub enum Answer {
    /// It calls a tool.
    Calls(&'static str, Value),
    /// It writes its report.
    Writes(String),
    /// Its provider refuses the call.
    Fails(&'static str),
    /// It writes its report, once the case has been deleted.
    WritesOfADeletedCase(String),
    /// It writes its report, once the run is another worker's.
    WritesForALostRun(String),
    /// It does not answer.
    Nothing,
}

/// A language model that answers from a script, and keeps what it was asked.
#[derive(Debug)]
pub struct ScriptedModel {
    pool: PgPool,
    answers: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<AiLogRequest>>,
    blocker: Mutex<Option<&'static str>>,
}

impl ScriptedModel {
    fn new(pool: &PgPool) -> Arc<Self> {
        Arc::new(Self {
            pool: pool.clone(),
            answers: Mutex::default(),
            asked: Mutex::default(),
            blocker: Mutex::default(),
        })
    }

    /// The model answers the next calls with `answers`, in turn.
    pub fn answers(&self, answers: impl IntoIterator<Item = Answer>) {
        self.answers.lock().extend(answers);
    }

    /// `blocker` keeps the project's automatic AI work from starting.
    pub fn is_blocked_by(&self, blocker: Option<&'static str>) {
        *self.blocker.lock() = blocker;
    }

    /// Everything it was asked, in turn.
    pub fn asked(&self) -> Vec<AiLogRequest> {
        self.asked.lock().clone()
    }
}

/// Every text `request` sends the model.
pub fn prompt_text(request: &AiLogRequest) -> String {
    let messages = request.messages.iter();
    messages
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[async_trait]
impl ProjectLlm for ScriptedModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(*self.blocker.lock())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let run = request.ai_run_id;
        let project = request.project_id;
        self.asked.lock().push(request);
        let next = self.answers.lock().pop_front();
        let failed = |error: sqlx::Error| DbError::Database(error.to_string());
        let (content, tool_calls) = match next {
            Some(Answer::Writes(report)) => (report, None),
            Some(Answer::WritesOfADeletedCase(report)) => {
                sqlx::query(
                    r#"UPDATE "SecurityCase" SET "deletedAt" = NOW()
                       WHERE "_id" = (SELECT "triggeredBySecurityCaseId" FROM "AIRun" WHERE "_id" = $1)"#,
                )
                .bind(run)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
                (report, None)
            }
            Some(Answer::WritesForALostRun(report)) => {
                sqlx::query(
                    r#"UPDATE "AIRun" SET "attemptCount" = "attemptCount" + 1 WHERE "_id" = $1"#,
                )
                .bind(run)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
                (report, None)
            }
            Some(Answer::Calls(name, arguments)) => {
                let call = LLMToolCall {
                    id: format!("call-{}", self.asked.lock().len()),
                    name: name.to_string(),
                    arguments: arguments.as_object().cloned().unwrap_or_default(),
                    arguments_parse_error: None,
                };
                (String::new(), Some(vec![call]))
            }
            Some(Answer::Fails(message)) => return Err(DbError::BadData(message.to_string())),
            Some(Answer::Nothing) => std::future::pending().await,
            None => return Err(DbError::BadData("the script is at its end".to_string())),
        };
        let mut log = LlmLogRecord::new(project, LlmLogStatus::Success);
        log.total_tokens = 150;
        log.completion_tokens = 30;
        log.model_name = Some(MODEL.to_string());
        log.llm_provider_name = Some("Scripted".to_string());
        Ok(AiLogResponse {
            content,
            stop_reason: Some(if tool_calls.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            tool_calls,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// A project whose cases OneUptime AI triages and works.
#[derive(Debug)]
pub struct AiProject {
    pub pool: PgPool,
    pub id: Uuid,
    pub model: Arc<ScriptedModel>,
    pub services: CaseRunServices,
    /// The workflows its records started.
    pub told: ToldWorkflows,
}

impl AiProject {
    /// One with the priorities and statuses every project starts with, an LLM provider, and
    /// every switch of OneUptime AI's on. `service` keeps its records, with the server's hooks, and
    /// `starter` takes the steps OneUptime AI has the playbook engine take.
    ///
    /// # Errors
    ///
    /// When its rows cannot be written.
    pub async fn over(
        pool: &PgPool,
        service: Arc<PgService>,
        starter: Arc<dyn AiStepStarter>,
    ) -> TestResult<Self> {
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let project = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi",
                   "enableAutomaticSecurityCaseTriage", "enableAutomaticSecurityCaseResponse",
                   "createdAt", "updatedAt")
               VALUES ('{project}', 1, 'Shop', 'shop-{s}', true, true, true, now(), now());
               INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color",
                   "order", "isNewStatus", "isAcknowledgedStatus", "isContainedStatus",
                   "isClosedStatus", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{project}', 'New', 'new-{s}', '#ef4444', 1, true, false, false, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'Acknowledged', 'ack-{s}', '#eab308', 2, false, true, false, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'Contained', 'contained-{s}', '#3b82f6', 3, false, false, true, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'Closed', 'closed-{s}', '#16a34a', 4, false, false, false, true, 1, now(), now());
               INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color",
                   "order", "isCriticalPriority", "isHighPriority", "isMediumPriority",
                   "isLowPriority", "version", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{project}', 'Critical', 'critical-{s}', '#ef4444', 1, true, false, false, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'High', 'high-{s}', '#f97316', 2, false, true, false, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'Medium', 'medium-{s}', '#eab308', 3, false, false, true, false, 1, now(), now()),
                      (gen_random_uuid(), '{project}', 'Low', 'low-{s}', '#3b82f6', 4, false, false, false, true, 1, now(), now());
               INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType",
                   "isGlobalLlm", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, '{project}', 'Scripted', 'scripted-{s}', 'OpenAI', false, now(), now());"#,
            s = project.simple()
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await?;
        let told = ToldWorkflows::install(pool);
        let model = ScriptedModel::new(pool);
        let cache = Arc::new(LocalCacheBackend::new(1024));
        let services = CaseRunServices {
            runs: QueuedRunServices {
                pool: pool.clone(),
                clickhouse: None,
                project_llm: Arc::<ScriptedModel>::clone(&model),
                run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
                external_mcp: None,
                model_service: Some(Arc::clone(&service)),
                remediation: None,
                recording_sample_percent: 0,
            },
            deps: ExecutorDeps::new(pool.clone(), service, cache),
            starter,
        };
        Ok(Self {
            pool: pool.clone(),
            id: project,
            model,
            services,
            told,
        })
    }

    /// Sets `column` of the project to `value`, an SQL expression.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn set(&self, column: &str, value: &str) -> TestResult {
        let sql = format!(r#"UPDATE "Project" SET "{column}" = {value} WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The id of the project's `table` row named `name`.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn named(&self, table: &str, name: &str) -> TestResult<Uuid> {
        let sql = format!(r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND "name" = $2"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .bind(name)
            .fetch_one(&self.pool)
            .await?)
    }

    /// The case a detection titled `title` of `severity` about `address` opens, through the
    /// ingest: with its hooks, its playbooks and its triage queued.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn open_case(&self, title: &str, severity: &str, address: &str) -> TestResult<Uuid> {
        self.detect(SecurityDetectionSignal {
            title: title.to_string(),
            severity: severity.to_string(),
            fingerprint: format!("{title}:{address}"),
            group_value: Some(address.to_string()),
            entities: vec![SecurityEntity::new("IP Address", address)],
            ..self.signal()
        })
        .await
    }

    /// What a rule of the project raises, now.
    pub fn signal(&self) -> SecurityDetectionSignal {
        SecurityDetectionSignal {
            project_id: self.id,
            source: SOURCE_DETECTION_RULE.to_string(),
            event_count: 5,
            seen_at: Utc::now(),
            ..SecurityDetectionSignal::default()
        }
    }

    /// Records `signal` as a detection, has what it starts done, and gives back the case it is on.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn detect(&self, signal: SecurityDetectionSignal) -> TestResult<Uuid> {
        let fingerprint = signal.fingerprint.clone();
        record_detections(&self.services.deps, vec![signal]).await;
        self.follow_up().await?;
        Ok(sqlx::query_scalar(
            r#"SELECT "securityCaseId" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "fingerprint" = $2"#,
        )
        .bind(self.id)
        .bind(fingerprint)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Has the jobs done that a detection, a case or a triage left in the queue.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or one of them could not do its work.
    pub async fn follow_up(&self) -> TestResult<usize> {
        let model = Arc::<ScriptedModel>::clone(&self.model);
        run_follow_ups(&self.services.deps, Some(model)).await
    }

    /// A playbook of the project that starts on `trigger` and works `steps`.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn add_playbook(&self, name: &str, trigger: &str, steps: Value) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "trigger",
                   "steps", "isEnabled", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, true, NOW(), NOW())
               RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(name)
        .bind(trigger)
        .bind(steps)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The playbooks that were started on `case` for `trigger`, by name.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn started_playbooks(&self, case: Uuid, trigger: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT p."name" FROM "SecurityPlaybookRun" r
               JOIN "SecurityPlaybook" p ON p."_id" = r."securityPlaybookId"
               WHERE r."securityCaseId" = $1 AND r."trigger" = $2 ORDER BY p."name""#,
        )
        .bind(case)
        .bind(trigger)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The runs of `run_type` about `case`, oldest first, whole.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn runs(&self, case: Uuid, run_type: &str) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb(r) FROM "AIRun" r
               WHERE r."triggeredBySecurityCaseId" = $1 AND r."runType" = $2
               ORDER BY r."createdAt", r."_id""#,
        )
        .bind(case)
        .bind(run_type)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Claims the queued run of `run_type` about `case`, as the queue's worker does.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn claim(&self, case: Uuid, run_type: &str) -> TestResult<SecurityCaseRun> {
        let run: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "AIRun"
               SET "status" = 'Running', "startedAt" = COALESCE("startedAt", NOW()),
                   "lastHeartbeatAt" = NOW(), "attemptCount" = COALESCE("attemptCount", 0) + 1
               WHERE "triggeredBySecurityCaseId" = $1 AND "runType" = $2 AND "status" = 'Queued'
               RETURNING "_id""#,
        )
        .bind(case)
        .bind(run_type)
        .fetch_optional(&self.pool)
        .await?;
        let run = run.ok_or_else(|| format!("no {run_type} run of the case is queued"))?;
        let queued = QueuedAiRun::load(&self.pool, run).await?;
        let run = queued.as_ref().and_then(SecurityCaseRun::of);
        Ok(run.ok_or("the run is no security case's")?)
    }

    /// Works the queued run of `run_type` about `case`, and has done what follows from it.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn work(&self, case: Uuid, run_type: &str) -> TestResult {
        let run = self.claim(case, run_type).await?;
        run_security_case(&self.services, run).await;
        self.follow_up().await?;
        Ok(())
    }

    /// Works the queued triage of `case`, the model answering with `answers`.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn triage(
        &self,
        case: Uuid,
        answers: impl IntoIterator<Item = Answer>,
    ) -> TestResult {
        self.model.answers(answers);
        self.work(case, "Investigation").await
    }

    /// The case, whole.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn case(&self, case: Uuid) -> TestResult<Value> {
        Ok(
            sqlx::query_scalar(r#"SELECT to_jsonb(c) FROM "SecurityCase" c WHERE c."_id" = $1"#)
                .bind(case)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The lines of the case's timeline of `event_type`, oldest first, each with what it tells
    /// more.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn timeline(
        &self,
        case: Uuid,
        event_type: &str,
    ) -> TestResult<Vec<(String, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "postedAt", "createdAt""#,
        )
        .bind(case)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The events of a run's activity, in turn: each its type and what it says.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or it is not there.
    pub async fn activity(&self, run: &Value) -> TestResult<Vec<(String, Option<Value>)>> {
        let run = run["_id"].as_str().ok_or("a run without an id")?;
        Ok(sqlx::query_as(
            r#"SELECT "eventType", "resultSummary" FROM "AIRunEvent"
               WHERE "aiRunId" = $1::uuid ORDER BY "sequence""#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?)
    }
}
