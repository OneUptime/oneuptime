//! An installation with backups set up, for the tests of backups, restores and restore drills:
//! its PostgreSQL, a worker whose ticks run `Backup:RunBackups` as production does, the
//! [`ObjectStorage`] its backups go to, and the tools and the ClickHouse a run calls. Included by
//! the test files that need it (`#[path]`), beside the three files it is made of, so not every
//! file uses every helper.
#![allow(dead_code)]

use super::fake_clickhouse::FakeClickhouse;
use super::object_storage::ObjectStorage;
use super::postgres_tools::PostgresTools;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::backup_scheduler::BackupScheduler;
use ou_ee::billing::BillingMailer;
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// The telemetry database's name.
pub const TELEMETRY: &str = "oneuptime";

/// One email, as the mail service would get it.
#[derive(Debug, Clone)]
pub struct Sent {
    pub to: String,
    pub subject: String,
    pub template: String,
    pub vars: Map<String, Value>,
}

/// A mail service that keeps what it is sent.
#[derive(Debug, Default)]
pub struct Mailbox {
    sent: Mutex<Vec<Sent>>,
}

impl Mailbox {
    /// What was sent since this was last called.
    pub fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut self.sent.lock())
    }
}

#[async_trait]
impl BillingMailer for Mailbox {
    async fn send_template(
        &self,
        to: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        self.sent.lock().push(Sent {
            to: to.to_string(),
            subject: subject.to_string(),
            template: template.to_string(),
            vars,
        });
        Ok(())
    }
}

/// A license that includes backups (the trial a new Enterprise installation has), or none.
pub fn license(includes_backups: bool) -> Arc<LicenseProvider> {
    let days = if includes_backups { 1 } else { 400 };
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(Utc::now() - ChronoDuration::days(days)),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

/// What a server without a Valkey keeps things in for a while: its own process.
fn own_cache() -> Arc<dyn ServerCache> {
    Arc::new(LocalCacheBackend::new(1_000))
}

/// The installation.
pub struct Installation {
    pub pool: PgPool,
    pub storage: ObjectStorage,
    pub tools: PostgresTools,
    pub clickhouse: FakeClickhouse,
    pub store: Arc<PgGovernanceStore>,
    pub scheduler: Arc<BackupScheduler>,
    pub semaphore: Arc<Semaphore>,
    pub mailbox: Arc<Mailbox>,
    pub license: Arc<LicenseProvider>,
    env: EnvSource,
    executor: EnterpriseJobExecutor,
}

impl Installation {
    /// One whose PostgreSQL is `pool`'s, with a little telemetry, and a license with backups.
    pub async fn new(pool: &PgPool) -> Fallible<Self> {
        Self::new_with(pool, &[]).await
    }

    /// The same, with `settings` beside its own.
    pub async fn new_with(pool: &PgPool, settings: &[(&str, &str)]) -> Fallible<Self> {
        Self::new_on(pool, Some(own_cache()), settings).await
    }

    /// The same, which keeps things for a while in `cache`, or nowhere.
    pub async fn new_on(
        pool: &PgPool,
        cache: Option<Arc<dyn ServerCache>>,
        settings: &[(&str, &str)],
    ) -> Fallible<Self> {
        let storage = ObjectStorage::start(100).await?;
        let tools = PostgresTools::new(pool, 0.0).await?;
        let tables = [
            ("LogItemV3", Some(100)),
            ("MetricItemV2", Some(50)),
            ("LogItemV3ByMinute", None),
        ];
        let clickhouse = FakeClickhouse::start(&storage, &[(TELEMETRY, &tables)]).await?;
        let license = license(true);
        Self::with(pool, storage, tools, clickhouse, license, cache, settings)
    }

    /// The same, of these parts.
    fn with(
        pool: &PgPool,
        storage: ObjectStorage,
        tools: PostgresTools,
        clickhouse: FakeClickhouse,
        license: Arc<LicenseProvider>,
        cache: Option<Arc<dyn ServerCache>>,
        settings: &[(&str, &str)],
    ) -> Fallible<Self> {
        ou_testkit::trace_everything();
        let client = ClickHouseClient::new(ClickHouseConfig::new(clickhouse.url.clone()))?;
        let store = PgGovernanceStore::new(pool.clone(), client.clone(), cache);
        let store = Arc::new(store);
        let mut env = EnvSource::from_pairs([
            ("HOST", "oneuptime.acme.test".to_string()),
            ("HTTP_PROTOCOL", "https".to_string()),
            ("ENCRYPTION_SECRET", "acme's secret".to_string()),
            tools.setting(),
        ]);
        for (name, value) in settings {
            env.set(*name, *value);
        }
        env.expand_secret_files()?;
        store.set_backup_env(env.clone());
        store.set_webhook_ssrf_policy(SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        });
        let mailbox = Arc::new(Mailbox::default());
        let semaphore = Arc::new(Semaphore::in_process());
        let scheduler = Arc::new(
            BackupScheduler::new(Arc::clone(&store), Arc::clone(&semaphore))
                .with_heartbeat_interval(Duration::from_millis(200)),
        );
        let context = EnterpriseJobContext::new(
            pool.clone(),
            None,
            env.clone(),
            Arc::clone(&license),
            Arc::new(SessionLengthProvider::new(Arc::new(
                PgSessionLengthStore::new(pool.clone()),
            ))),
            Arc::new(PgAuditLogRecorder::new(
                pool.clone(),
                client,
                Arc::clone(&license),
                false,
            )),
            Arc::clone(&store),
            None,
        )
        .with_semaphore(Arc::clone(&semaphore))
        .with_billing_mailer(Some(Arc::clone(&mailbox) as Arc<dyn BillingMailer>))
        .with_backup_scheduler(Arc::clone(&scheduler));
        Ok(Self {
            pool: pool.clone(),
            storage,
            tools,
            clickhouse,
            store,
            scheduler,
            semaphore,
            mailbox,
            license,
            env,
            executor: EnterpriseJobExecutor::new(Arc::new(context)),
        })
    }

    /// The same PostgreSQL, storage and ClickHouse, without a license for backups.
    pub async fn unlicensed(&self) -> Fallible<Self> {
        Self::with(
            &self.pool,
            self.storage.clone(),
            PostgresTools::new(&self.pool, 0.0).await?,
            self.clickhouse.clone(),
            license(false),
            Some(own_cache()),
            &[],
        )
    }

    /// Its settings.
    pub fn env(&self) -> &EnvSource {
        &self.env
    }

    /// One run of `Backup:RunBackups`, as the worker's schedule runs it: it returns once a
    /// queued run has started.
    pub async fn tick(&self) -> Fallible<JobExecutionResult> {
        let spec = enterprise_job_catalog()
            .iter()
            .find(|spec| spec.name == "Backup:RunBackups")
            .ok_or("no Backup:RunBackups")?;
        let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
        Ok(self.executor.execute(spec, &context).await?)
    }

    /// Ticks, and waits for the run it started.
    pub async fn run_next(&self) -> Fallible<JobExecutionResult> {
        let ticked = self.tick().await?;
        self.scheduler.wait_for_current_run().await;
        Ok(ticked)
    }

    /// Sets the backups up, as the Admin Dashboard saves them: this storage, daily at 02:00.
    pub async fn set_up_backups(&self, includes_clickhouse: bool) -> Fallible<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupSetting"
               (_id, version, "isEnabled", "destinationType", config, secrets, "retentionInDays",
                "includesClickhouse", frequency, "timeOfDay", "dayOfWeek", "nextBackupAt")
               VALUES ($1, 1, true, 's3-compatible', $2, $3, 30, $4, 'daily', '02:00', 0, $5)"#,
        )
        .bind(id)
        .bind(destination_at(&self.storage.endpoint))
        .bind(ou_crypto::encrypt(
            &json!({ "secretAccessKey": "s3cret" }).to_string(),
            "acme's secret",
        ))
        .bind(includes_clickhouse)
        .bind(Utc::now() + ChronoDuration::hours(5))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Changes when the backup settings have a backup and a drill run.
    pub async fn change_schedule(&self, columns: Value) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "BackupSetting" AS setting
               SET ("isEnabled", "nextBackupAt", "retryBackupAt", "isDrillEnabled", "nextDrillAt")
                 = (SELECT new."isEnabled", new."nextBackupAt", new."retryBackupAt",
                           new."isDrillEnabled", new."nextDrillAt"
                    FROM jsonb_populate_record(setting, $1) AS new)"#,
        )
        .bind(columns)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// When a date of the backup settings is, if it is set.
    pub async fn scheduled(&self, column: &str) -> Fallible<Option<DateTime<Utc>>> {
        Ok(serde_json::from_value(self.setting(column).await?)?)
    }

    /// Queues a backup, as Back up now does.
    pub async fn queue_backup(&self, includes_clickhouse: bool) -> Result<Uuid, sqlx::Error> {
        self.queue("backup", includes_clickhouse, None, None).await
    }

    /// Queues a run.
    pub async fn queue(
        &self,
        kind: &str,
        includes_clickhouse: bool,
        restored: Option<Uuid>,
        state: Option<Value>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "includesPostgres",
                   "includesClickhouse", "restoredBackupRunId", "runnerState")
               VALUES ($1, 1, $2, 'manual', 'queued', true, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(kind)
        .bind(includes_clickhouse)
        .bind(restored)
        .bind(state)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Makes a backup, start to end, and answers its row.
    pub async fn back_up(&self, includes_clickhouse: bool) -> Fallible<Run> {
        let id = self.queue_backup(includes_clickhouse).await?;
        self.run_next().await?;
        Ok(self.run(id).await?)
    }

    /// What the step `key` of a run that was started says of its progress, until the run ends.
    pub async fn progress_of(&self, id: Uuid, key: &str) -> Result<Vec<Value>, sqlx::Error> {
        let mut seen = Vec::new();
        while self.scheduler.current_run_id().is_some() {
            let steps = self.run(id).await?.steps.unwrap_or_default();
            let running = steps
                .as_array()
                .into_iter()
                .flatten()
                .find(|step| step["key"] == json!(key) && step["status"] == json!("running"));
            seen.extend(running.map(|step| step["progress"].clone()));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(seen)
    }

    /// A run's row.
    pub async fn run(&self, id: Uuid) -> Result<Run, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT _id, kind, trigger, status, name, location, "destinationType",
                      "destinationFingerprint", steps, "startedAt", "finishedAt",
                      "postgresSizeInBytes", "clickhouseSizeInBytes", manifest, "runnerState",
                      error, "restoredBackupRunId", "safetyBackupRunId"
               FROM "BackupRun" WHERE _id = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Every run's kind, trigger and status, oldest first.
    pub async fn runs(&self) -> Result<Vec<(String, String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT kind, trigger, status FROM "BackupRun"
               ORDER BY COALESCE("startedAt", "createdAt") ASC"#,
        )
        .fetch_all(&self.pool)
        .await
    }

    /// A column of the backup settings, as JSON.
    pub async fn setting(&self, column: &str) -> Result<Value, sqlx::Error> {
        let row: Value = sqlx::query_scalar(
            r#"SELECT to_jsonb(setting) FROM "BackupSetting" setting
               WHERE "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(row[column].clone())
    }
}

/// The settings of the destination at `endpoint`.
pub fn destination_at(endpoint: &str) -> Value {
    json!({
        "bucket": "backups-bucket",
        "endpoint": endpoint,
        "accessKeyId": "AKIATEST",
        "folder": "oneuptime/",
    })
}

/// A run, as its row has it.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: Uuid,
    pub kind: String,
    pub trigger: String,
    pub status: String,
    pub name: Option<String>,
    pub location: Option<String>,
    pub destination_type: Option<String>,
    pub destination_fingerprint: Option<String>,
    pub steps: Option<Value>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub postgres_size_in_bytes: Option<i64>,
    pub clickhouse_size_in_bytes: Option<i64>,
    pub manifest: Option<Value>,
    pub runner_state: Option<Value>,
    pub error: Option<String>,
    pub restored_backup_run_id: Option<Uuid>,
    pub safety_backup_run_id: Option<Uuid>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for Run {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            kind: row.try_get("kind")?,
            trigger: row.try_get("trigger")?,
            status: row.try_get("status")?,
            name: row.try_get("name")?,
            location: row.try_get("location")?,
            destination_type: row.try_get("destinationType")?,
            destination_fingerprint: row.try_get("destinationFingerprint")?,
            steps: row.try_get("steps")?,
            started_at: row.try_get("startedAt")?,
            finished_at: row.try_get("finishedAt")?,
            postgres_size_in_bytes: row.try_get("postgresSizeInBytes")?,
            clickhouse_size_in_bytes: row.try_get("clickhouseSizeInBytes")?,
            manifest: row.try_get("manifest")?,
            runner_state: row.try_get("runnerState")?,
            error: row.try_get("error")?,
            restored_backup_run_id: row.try_get("restoredBackupRunId")?,
            safety_backup_run_id: row.try_get("safetyBackupRunId")?,
        })
    }
}

impl Run {
    /// Each step and how it went: `("back-up-postgres", "succeeded")`.
    pub fn steps(&self) -> Vec<(String, String)> {
        let steps = self.steps.as_ref().and_then(Value::as_array);
        steps
            .into_iter()
            .flatten()
            .map(|step| {
                let text = |key: &str| step[key].as_str().unwrap_or_default().to_string();
                (text("key"), text("status"))
            })
            .collect()
    }

    /// What a step says.
    pub fn says(&self, key: &str) -> String {
        let steps = self.steps.as_ref().and_then(Value::as_array);
        steps
            .into_iter()
            .flatten()
            .find(|step| step["key"] == json!(key))
            .and_then(|step| step["message"].as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// Why it failed.
    pub fn error(&self) -> &str {
        self.error.as_deref().unwrap_or_default()
    }
}

/// A master admin, who is told of failures.
pub async fn add_master_admin(pool: &PgPool, email: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin", "isEmailVerified")
           VALUES ($1, 1, $2, $2, true, true)"#,
    )
    .bind(id)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project.
pub async fn add_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $2)"#)
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

/// The projects' names.
pub async fn projects(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT name FROM "Project" ORDER BY name"#)
        .fetch_all(pool)
        .await
}
