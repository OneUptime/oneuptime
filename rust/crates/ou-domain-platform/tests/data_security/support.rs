//! What these tests share: the deps of a server on a database of its own, running the hooks the
//! server registers and mailing to a mailbox, and the records a project starts with.

use crate::started_workflows::emitter;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::ProjectLlm;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::CodeHostTransport;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, WorkflowTriggerEmitter,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::data_security::ai::executor::{
    DataSecurityAiExecutor, JOBS_NODE_DID_NOT_HAVE as AI_JOBS_NODE_DID_NOT_HAVE,
};
use ou_domain_platform::data_security::evaluator::{evaluate_project, EvaluationResult};
use ou_domain_platform::data_security::executor::{DataSecurityExecutor, JOBS_NODE_DID_NOT_HAVE};
use ou_domain_platform::data_security::issue_alerts::ISSUES_CLOSED_JOB;
use ou_domain_platform::data_security::jobs::EMAIL_OWNERS_JOB;
use ou_domain_platform::data_security::opened_issues::ISSUES_OPENED_JOB;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Why the mail server does not take an email.
#[derive(Debug, Clone, Copy)]
pub enum Refusal {
    /// It is away for a moment.
    Away,
    /// It knows nobody by that address.
    Unknown,
}

/// Every email the server sent, and the readers that the mail server takes none for.
#[derive(Debug, Default)]
pub struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
    refused: Mutex<HashMap<String, Refusal>>,
    asked: Mutex<Vec<String>>,
}

impl Mailbox {
    /// From here on the mail server takes an email to `reader` as `refusal` says: every one for
    /// none.
    pub fn refuse(&self, reader: &str, refusal: Option<Refusal>) {
        let mut refused = self.refused.lock();
        match refusal {
            Some(refusal) => refused.insert(reader.to_string(), refusal),
            None => refused.remove(reader),
        };
    }

    /// Whom the mail server was asked to mail, taken or not, since this was asked last.
    pub fn take_asked(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock());
        asked.sort_unstable();
        asked
    }

    /// Who was mailed, about what, in what words.
    pub fn sent(&self) -> Vec<(String, String, String)> {
        self.sent
            .lock()
            .iter()
            .map(|message| {
                (
                    message.to.clone(),
                    message.subject.clone(),
                    message.html.clone(),
                )
            })
            .collect()
    }
}

#[derive(Debug)]
struct Transports(Arc<Mailbox>);

#[async_trait]
impl MailTransport for Transports {
    fn provider_name(&self) -> &'static str {
        "DataSecurityTestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let mailbox = &self.0;
        mailbox.asked.lock().push(message.to.clone());
        match mailbox.refused.lock().get(&message.to) {
            Some(Refusal::Away) => {
                return Err(EmailError::Transport("the mail server is away".to_string()));
            }
            Some(Refusal::Unknown) => {
                return Err(EmailError::Smtp {
                    response_code: Some(550),
                    response: "550 no such user".to_string(),
                    message: "no such user".to_string(),
                    refused_inline_images: false,
                });
            }
            None => {}
        }
        mailbox.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Transports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Transports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Transports(Arc::clone(&self.0)))
    }
}

/// The records' service of a server on `pool`, with the hooks the server registers. Its writes
/// start workflows by `workflow_emitter`, or none.
fn records_of(
    pool: &PgPool,
    workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>>,
) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None)
            .with_dashboard_url(DashboardUrl::new(true, "app.example.com")),
    )?;
    // The alerts and incidents an issue raises are made as the server makes them: numbered,
    // in their first state.
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ou_domain_platform::state::PlatformConfig::default()
                .encryption_secret,
            workflow_emitter,
            ..PgServiceConfig::default()
        },
    )))
}

/// A server on a database of its own, with one project.
pub struct Harness {
    _database: ou_testkit::TestPgDatabase,
    pub pool: PgPool,
    pub deps: ExecutorDeps,
    pub mailbox: Arc<Mailbox>,
    pub project: Uuid,
}

impl Harness {
    /// The server, or none when no test PostgreSQL is configured.
    pub async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let service = records_of(&pool, None)?;
        let mailbox = Arc::new(Mailbox::default());
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(Transports(Arc::clone(&mailbox))),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            "https://app.example.com/admin".to_string(),
        );
        let deps = ExecutorDeps::new(
            pool.clone(),
            service,
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_env(Arc::new(EnvSource::from_pairs([
            ("HOST", "app.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ])))
        .with_mail_service(Arc::new(mail));
        let project = Uuid::new_v4();
        let harness = Self {
            _database: database,
            pool,
            deps,
            mailbox,
            project,
        };
        harness
            .run(&[
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Shop', 'shop')"#,
                r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES
                   ('00000000-0000-0000-0000-000000000000', 1) ON CONFLICT DO NOTHING"#,
                r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP',
                     "smtpHost" = 'smtp.test.local', "smtpPort" = 587,
                     "smtpFromEmail" = 'alerts@example.com', "smtpFromName" = 'OneUptime'"#,
                r##"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
                   VALUES (1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##,
                r##"INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES (1, '{project}', 'Identified', '#ff0000', 1, true, false, false),
                          (1, '{project}', 'Acknowledged', '#ffff00', 2, false, true, false),
                          (1, '{project}', 'Resolved', '#00ff00', 3, false, false, true)"##,
                r##"INSERT INTO "SecurityCaseStatus" ("version", "projectId", "name", "slug", "color",
                                                      "isNewStatus", "isClosedStatus", "order")
                   VALUES (1, '{project}', 'New', 'new', '#ff0000', true, false, 1),
                          (1, '{project}', 'Closed', 'closed', '#00ff00', false, true, 2)"##,
                r##"INSERT INTO "SecurityCasePriority" ("version", "projectId", "name", "slug", "color",
                                                        "isCriticalPriority", "isLowPriority", "order")
                   VALUES (1, '{project}', 'Critical', 'critical', '#ff0000', true, false, 1),
                          (1, '{project}', 'Low', 'low', '#00ff00', false, true, 2)"##,
            ])
            .await?;
        Ok(Some(harness))
    }

    /// The same server, whose writes start the project's workflows as a server's do. Nobody carries
    /// the runs out: they wait among the jobs.
    pub fn with_workflows(mut self) -> TestResult<Self> {
        let emitter = emitter(&self.pool, &self.deps.service);
        self.deps.service = records_of(&self.pool, Some(emitter))?;
        Ok(self)
    }

    /// Runs `statements`, `{project}` standing for the project.
    pub async fn run(&self, statements: &[&str]) -> TestResult {
        for statement in statements {
            let statement = statement.replace("{project}", &self.project.to_string());
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// The first column of each row `sql` reads, as JSON; `{project}` stands for the project.
    pub async fn read(&self, sql: &str) -> TestResult<Vec<Value>> {
        let sql = format!(
            "SELECT to_jsonb(found) FROM ({}) AS found",
            sql.replace("{project}", &self.project.to_string())
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// A user who is an accepted member of the project.
    pub async fn member(&self, email: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.run(&[
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
                   VALUES ('{id}', 1, '{email}', 'Ada', '{id}', true)"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "userId", "hasAcceptedInvitation")
                   VALUES (1, '{{project}}', '{id}', true)"#
            ),
        ])
        .await?;
        Ok(id)
    }

    /// Runs the job `name` as the worker does, with `data`: its only try.
    pub async fn job(&self, name: &str, data: Value) -> TestResult<String> {
        self.job_on_try(name, data, (1, 1)).await
    }

    /// The same, as the try `attempt` of `of`.
    pub async fn job_on_try(
        &self,
        name: &str,
        data: Value,
        (attempt, of): (i32, i32),
    ) -> TestResult<String> {
        let own = JOBS_NODE_DID_NOT_HAVE.iter().find(|spec| spec.name == name);
        let spec = (find_job_spec(name, false).or(own)).ok_or_else(|| format!("no job {name}"))?;
        let ctx = WorkerJobContext::new(
            name,
            QueueName::Worker,
            json!({ "jobName": name, "data": data }),
            JobDeadline::with_timeout(Duration::from_secs(60)),
        )
        .with_attempt(attempt, of);
        Ok(DataSecurityExecutor::new(self.deps.clone())
            .execute(spec, &ctx)
            .await?
            .summary)
    }

    /// Evaluates the project, and does what its issues that opened or closed left to be done, as
    /// the worker does.
    pub async fn evaluate(&self, now: DateTime<Utc>) -> TestResult<EvaluationResult> {
        let result = evaluate_project(&self.deps, self.project, now).await?;
        for name in [ISSUES_OPENED_JOB, EMAIL_OWNERS_JOB, ISSUES_CLOSED_JOB] {
            self.run_waiting(name).await?;
        }
        Ok(result)
    }

    /// Runs the waiting jobs called `name`: how many there were.
    pub async fn run_waiting(&self, name: &str) -> TestResult<usize> {
        let jobs: Vec<Value> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 RETURNING "payload"->'data'"#,
        )
        .bind(name)
        .fetch_all(&self.pool)
        .await?;
        for data in &jobs {
            self.job(name, data.clone()).await?;
        }
        Ok(jobs.len())
    }

    /// Wires a live ClickHouse client into the worker's `ExecutorDeps`.
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.deps = self.deps.with_clickhouse(clickhouse);
        self
    }

    /// Builds a `CodeTaskApiState` wired with `transport` for local mock code hosts.
    pub fn code_tasks(
        &self,
        transport: Option<Arc<dyn CodeHostTransport>>,
    ) -> Arc<CodeTaskApiState> {
        let service = Arc::clone(&self.deps.service);
        let ai_store = Arc::new(PgAiStore::new(self.pool.clone(), Arc::clone(&service)));
        let usage = AiUsage::new(
            ai_store.clone(),
            ai_store.clone(),
            ai_store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(
            ai_store.clone(),
            RechargeGuard::without_valkey(),
            false,
            None,
        );
        let mut state = CodeTaskApiState::new(
            Arc::new(InMemoryAuthResolver::default()),
            Arc::clone(&service),
            self.pool.clone(),
            ai_store.clone(),
            ai_store,
            usage,
            billing,
        );
        if let Some(transport) = transport {
            state = state.with_code_hosts(CodeHosts::new(service, transport));
        }
        Arc::new(state)
    }

    /// Runs OneUptime AI's job `name` with optional `code_tasks` and `clouds`.
    pub async fn ai_job_with(
        &self,
        name: &str,
        data: Value,
        llm: Arc<dyn ProjectLlm>,
        code_tasks: Option<Arc<CodeTaskApiState>>,
        clouds: Option<Arc<Clouds>>,
    ) -> TestResult<String> {
        let spec = find_job_spec(name, false).ok_or_else(|| format!("no job {name}"))?;
        let ctx = WorkerJobContext::new(
            name,
            QueueName::Worker,
            json!({ "jobName": name, "data": data }),
            JobDeadline::with_timeout(Duration::from_secs(60)),
        );
        let mut exec = DataSecurityAiExecutor::new(self.deps.clone(), llm);
        if let Some(ct) = code_tasks {
            exec = exec.with_code_tasks(ct);
        }
        if let Some(clouds) = clouds {
            exec = exec.with_clouds(clouds);
        }
        Ok(exec.execute(spec, &ctx).await?.summary)
    }

    /// Runs OneUptime AI's job `name` as the worker does, with `data`, asking `llm`.
    pub async fn ai_job(
        &self,
        name: &str,
        data: Value,
        llm: Arc<dyn ProjectLlm>,
    ) -> TestResult<String> {
        let a_minute = JobDeadline::with_timeout(Duration::from_secs(60));
        self.ai_job_until(a_minute, name, data, llm).await
    }

    /// [`Self::ai_job`], whose time is up at `deadline`.
    pub async fn ai_job_until(
        &self,
        deadline: JobDeadline,
        name: &str,
        data: Value,
        llm: Arc<dyn ProjectLlm>,
    ) -> TestResult<String> {
        let own = (AI_JOBS_NODE_DID_NOT_HAVE.iter()).find(|spec| spec.name == name);
        let spec = (find_job_spec(name, false).or(own)).ok_or_else(|| format!("no job {name}"))?;
        let ctx = WorkerJobContext::new(
            name,
            QueueName::Worker,
            json!({ "jobName": name, "data": data }),
            deadline,
        );
        Ok(DataSecurityAiExecutor::new(self.deps.clone(), llm)
            .execute(spec, &ctx)
            .await?
            .summary)
    }

    /// The jobs queued so far, by name and what they are about; none of them any more.
    pub async fn take_jobs(&self) -> TestResult<Vec<(String, Value)>> {
        let jobs: Vec<Value> = sqlx::query_scalar(r#"DELETE FROM "ou_jobs" RETURNING "payload""#)
            .fetch_all(&self.pool)
            .await?;
        let mut jobs: Vec<(String, Value)> = jobs
            .into_iter()
            .map(|job| {
                (
                    job["jobName"].as_str().unwrap_or_default().to_string(),
                    job["data"].clone(),
                )
            })
            .collect();
        jobs.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(jobs)
    }
}

/// A moment, from its RFC 3339 text (a text that is none reads as the epoch, which no test
/// expects).
pub fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .unwrap_or_default()
}

/// The rows of `values`' `column`, as text.
pub fn texts<'a>(values: &'a [Value], column: &str) -> Vec<&'a str> {
    values
        .iter()
        .map(|value| value[column].as_str().unwrap_or_default())
        .collect()
}
