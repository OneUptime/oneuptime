//! Databases for tests, this crate's and those of the crates above it
//! (enable the `testing` feature in `[dev-dependencies]`), a record of any kind
//! to put in them ([`any_record`]), one that stops answering in the middle of a
//! change ([`Outage`]), and a project's workspaces that only keep what they are
//! asked to post ([`RecordedChannels`]).
//!
//! `fresh_database` hands each test a database of its own holding the
//! baseline, what this release's own migrations make
//! ([`rust_schema_migrations`]) and the job queue's tables, as
//! `oneuptime migrate` leaves a new installation's, but for the migrations'
//! records in `ou_schema_migrations`: a test of
//! the migration runner finds each of them its to apply, as on a database an
//! 18.7 release made them in. `fresh_baseline_pool` holds the baseline alone.
//! Applying them takes a while, so they are applied once per server, baseline
//! and migrations, to a template database (`ou_tpl_<hash of both>`, kept for
//! the next run), and each test gets a copy of that. Without `OU_TEST_PG_URL`
//! the helpers return `None` and the test skips, unless
//! `OU_TEST_REQUIRE_SERVICES=1`.

mod any_record;
mod outage;

pub use any_record::{any_record, holds_a_time_zone, store_record};
pub use outage::Outage;

use std::collections::HashSet;
use std::future::pending;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::service::RecordingWorkflowEmitter;
use crate::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType,
};
use crate::{
    install_server_service, run_schema_migrations_with, rust_schema_migrations, Baseline,
    MigrationOptions, PgError, PgService, PgServiceConfig, SqlMigration, SqlxPgExecutor,
    WorkflowTriggerEvent,
};
use async_trait::async_trait;
use ou_runtime::job_places::WaitsOutside;
use ou_testkit::{
    execute_admin, quote_pg_ident, service_url, unique_name, TestPgDatabase, TestkitError,
    PG_URL_VAR,
};
use ou_tls::testing::TestError;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, PgPool};

/// What comes of connecting with `options` to a server of `ou_tls::testing::postgres_over_tls`:
/// its `NO_USER_IS_LET_IN`, or why TLS failed.
pub async fn outcome_over_tls(options: &PgConnectOptions) -> Result<String, TestError> {
    let connected = PgConnection::connect_with(options).await;
    let error = connected.err().ok_or("a user was let in")?;
    match (crate::tls::tls_error(&error), &error) {
        (Some(reason), _) => Ok(reason.to_string()),
        (None, sqlx::Error::Database(refusal)) => Ok(refusal.message().to_string()),
        (None, _) => Err(error.into()),
    }
}

/// Why a fixture could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// The test server could not be found or used.
    #[error("test server: {0}")]
    Testkit(#[from] TestkitError),
    /// The baseline could not be applied.
    #[error("baseline: {0}")]
    Pg(#[from] PgError),
    /// Postgres refused a statement.
    #[error("postgres: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// `OU_TEST_PG_URL` is not a URL.
    #[error("OU_TEST_PG_URL: {0}")]
    Url(#[from] url::ParseError),
    /// [`until_a_statement_waits`] waited in vain.
    #[error("no statement waits for another transaction")]
    NothingWaits,
}

/// The workflows a server would start, only noted: what is told to the server's own service
/// ([`install_server_service`]), by the writers that hold only a pool and by every service made
/// without an emitter of its own.
#[derive(Debug, Clone)]
pub struct ToldWorkflows(Arc<RecordingWorkflowEmitter>);

impl ToldWorkflows {
    /// Installs a service over `pool` that notes them, as a server installs its own.
    pub fn install(pool: &PgPool) -> Self {
        let events = Arc::new(RecordingWorkflowEmitter::default());
        let config = PgServiceConfig {
            workflow_emitter: Some(events.clone()),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        install_server_service(Arc::new(PgService::new(executor, config)));
        Self(events)
    }

    /// The records of `table_name` whose On Create workflows started, in turn.
    pub fn created(&self, table_name: &str) -> Vec<String> {
        self.started(table_name, "on-create")
            .into_iter()
            .map(|(record, _)| record)
            .collect()
    }

    /// The records of `table_name` whose On Create workflows started, in turn, each as it was
    /// when they did.
    pub fn rows_created(&self, table_name: &str) -> Vec<Value> {
        self.started(table_name, "on-create")
            .into_iter()
            .map(|(_, row)| row)
            .collect()
    }

    /// The records of `table_name` whose On Update workflows started, in turn, each with the
    /// columns that changed.
    pub fn updated(&self, table_name: &str) -> Vec<(String, Value)> {
        self.started(table_name, "on-update")
    }

    /// The same, without the changes of what only moves with every pass: those start only the
    /// workflows that watch it.
    pub fn news(&self, table_name: &str) -> Vec<(String, Value)> {
        let mut events = self.events(table_name, "on-update");
        events.retain(|event| !event.heard_only_where_watched);
        records_of(events)
    }

    /// The columns whose change started the On Update workflows of `table_name`, in turn.
    pub fn columns_updated(&self, table_name: &str) -> Vec<String> {
        (self.updated(table_name).iter())
            .filter_map(|(_, columns)| columns.as_object())
            .flat_map(|columns| columns.keys().cloned())
            .collect()
    }

    /// The records of `table_name` whose On Delete workflows started, in turn.
    pub fn deleted(&self, table_name: &str) -> Vec<String> {
        self.started(table_name, "on-delete")
            .into_iter()
            .map(|(record, _)| record)
            .collect()
    }

    fn started(&self, table_name: &str, trigger: &str) -> Vec<(String, Value)> {
        records_of(self.events(table_name, trigger))
    }

    fn events(&self, table_name: &str, trigger: &str) -> Vec<WorkflowTriggerEvent> {
        let mut events = self.0.events();
        events.retain(|event| event.table_name == table_name && event.trigger == trigger);
        events
    }
}

/// The record of each event, with its columns.
fn records_of(events: Vec<WorkflowTriggerEvent>) -> Vec<(String, Value)> {
    (events.into_iter())
        .map(|event| (event.record_id, Value::Object(event.data)))
        .collect()
}

/// A project's workspaces that post nowhere: what a test's records asked to have posted, whose
/// topics they asked for again, and the accounts its people connected.
#[derive(Debug, Default)]
pub struct RecordedChannels {
    /// Whether they take each message and never answer.
    is_silent: bool,
    /// The workspaces the project is connected to.
    connected: Vec<WorkspaceType>,
    /// Each account somebody connected: their user id, the workspace, the account.
    accounts: Vec<(String, WorkspaceType, WorkspaceAccount)>,
    posted: Mutex<Vec<WorkspaceMessage>>,
    topics: Mutex<Vec<WorkspaceRecord>>,
}

impl RecordedChannels {
    /// A project connected to `connected`, whose people connected `accounts`.
    pub fn connected_to(
        connected: Vec<WorkspaceType>,
        accounts: Vec<(String, WorkspaceType, WorkspaceAccount)>,
    ) -> Self {
        Self {
            is_silent: false,
            connected,
            accounts,
            posted: Mutex::default(),
            topics: Mutex::default(),
        }
    }

    /// The same, whose workspaces take each message and never answer.
    #[must_use]
    pub fn that_never_answer(mut self) -> Self {
        self.is_silent = true;
        self
    }

    async fn answer(&self) {
        if self.is_silent {
            pending::<()>().outside().await;
        }
    }

    /// What was posted so far, in order.
    pub fn posted(&self) -> Vec<WorkspaceMessage> {
        self.posted.lock().clone()
    }

    /// What was posted since the last look, in order.
    pub fn take(&self) -> Vec<WorkspaceMessage> {
        std::mem::take(&mut *self.posted.lock())
    }

    /// The records whose channels were asked for a new topic since the last look, in order.
    pub fn take_topics(&self) -> Vec<WorkspaceRecord> {
        std::mem::take(&mut *self.topics.lock())
    }
}

#[async_trait]
impl WorkspaceMessaging for RecordedChannels {
    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        self.connected.clone()
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.accounts
            .iter()
            .find(|(user, workspace, _)| user == user_id && *workspace == workspace_type)
            .map(|(_, _, account)| account.clone())
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        self.answer().await;
        Vec::new()
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.posted
            .lock()
            .extend(messages.messages.iter().map(|one| one.message.clone()));
        self.answer().await;
    }

    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.topics.lock().push(record.clone());
    }

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// A database of the test's own, holding the embedded baseline, this
/// release's migrations and the job queue's tables; `None` to skip.
pub async fn fresh_database() -> Result<Option<TestPgDatabase>, TestingError> {
    fresh_database_on(
        service_url(PG_URL_VAR)?,
        Baseline::embedded()?,
        &release_schema(),
    )
    .await
}

/// What a started server's database holds beside the baseline: this release's migrations, and the
/// job queue's tables, which the start makes.
fn release_schema() -> Vec<SqlMigration> {
    let mut schema = rust_schema_migrations();
    schema.push(SqlMigration {
        timestamp: i64::MAX,
        name: "JobQueue".to_string(),
        sql: ou_jobs::schema_sql(),
        non_transactional: false,
    });
    schema
}

/// A database holding `baseline`, then `migrations`, on the server
/// `admin_url` names, if it names one.
pub async fn fresh_database_on(
    admin_url: Option<String>,
    baseline: &Baseline,
    migrations: &[SqlMigration],
) -> Result<Option<TestPgDatabase>, TestingError> {
    match admin_url {
        Some(admin_url) => {
            let template = template_for(&admin_url, baseline, migrations).await?;
            match TestPgDatabase::create_on(&admin_url, Some(&template)).await {
                Ok(db) => Ok(Some(db)),
                Err(TestkitError::Postgres(err)) if is_missing_template(&err.to_string()) => {
                    ready_templates()
                        .lock()
                        .remove(&(admin_url.clone(), template));
                    let rebuilt = template_for(&admin_url, baseline, migrations).await?;
                    Ok(Some(
                        TestPgDatabase::create_on(&admin_url, Some(&rebuilt)).await?,
                    ))
                }
                Err(err) => Err(err.into()),
            }
        }
        None => Ok(None),
    }
}

fn is_missing_template(message: &str) -> bool {
    message.contains("does not exist")
}

/// What the job `job` has to tell people of now, the oldest first: the data of each notice that
/// was written down for it ([`crate::owed_notices`]) and is not told yet.
pub async fn owed_notices(pool: &PgPool, job: &str) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "payload" -> 'data' FROM "ou_jobs"
           WHERE "status" = 'queued' AND "payload" ->> 'jobName' = $1
           ORDER BY "id""#,
    )
    .bind(job)
    .fetch_all(pool)
    .await
}

/// Returns once a statement on the test's database waits for what another transaction holds, a row
/// that it has changed say: for the tests of two changes at the same moment.
pub async fn until_a_statement_waits(pool: &PgPool) -> Result<(), TestingError> {
    for _ in 0..600 {
        let waits: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM pg_stat_activity
                 WHERE "datname" = current_database() AND "wait_event_type" = 'Lock')"#,
        )
        .fetch_one(pool)
        .await?;
        if waits {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(TestingError::NothingWaits)
}

/// `fresh_database`, with a pool of connections to it.
pub async fn fresh_pool() -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    with_pool(fresh_database().await?).await
}

/// A database of the test's own holding the embedded baseline alone, as the Node release left
/// it, before any of this release's migrations: for the tests of the baseline and of the
/// migration runner. With a pool of connections to it; `None` to skip.
pub async fn fresh_baseline_pool() -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    with_pool(fresh_database_on(service_url(PG_URL_VAR)?, Baseline::embedded()?, &[]).await?).await
}

/// `db`, if there is one, with a pool of connections to it.
pub async fn with_pool(
    db: Option<TestPgDatabase>,
) -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    match db {
        Some(db) => {
            let pool = db.connect().await?;
            Ok(Some((db, pool)))
        }
        None => Ok(None),
    }
}

/// The name of the template [`fresh_database`] copies on the server
/// `admin_url` names, built first if it is not there.
pub async fn baseline_template(admin_url: &str) -> Result<String, TestingError> {
    template_for(admin_url, Baseline::embedded()?, &release_schema()).await
}

static READY_TEMPLATES: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();

fn ready_templates() -> &'static Mutex<HashSet<(String, String)>> {
    READY_TEMPLATES.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The name of the template holding `baseline`, then `migrations`, on the
/// server `admin_url` names, built first if it is not there. Processes that
/// start at once take turns at building it, under an advisory lock of the
/// admin database. Once the template exists and is locked against direct
/// connections (`ALLOW_CONNECTIONS false`), subsequent calls skip the
/// advisory lock.
pub async fn template_for(
    admin_url: &str,
    baseline: &Baseline,
    migrations: &[SqlMigration],
) -> Result<String, TestingError> {
    let template = template_name(baseline, migrations);
    let cache_key = (admin_url.to_string(), template.clone());
    if ready_templates().lock().contains(&cache_key) {
        return Ok(template);
    }

    let mut admin = PgConnection::connect(admin_url).await?;
    if template_is_ready(&mut admin, &template).await? {
        let _ = admin.close().await;
        ready_templates().lock().insert(cache_key);
        return Ok(template);
    }

    let lock_key = template_lock_key(&template);
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await?;
    let built =
        build_template_unless_there(admin_url, &mut admin, baseline, migrations, &template).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await;
    let _ = admin.close().await;
    built.map(|()| {
        ready_templates().lock().insert(cache_key);
        template
    })
}

async fn template_is_ready(admin: &mut PgConnection, template: &str) -> Result<bool, TestingError> {
    let allow_conn: Option<bool> =
        sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname = $1")
            .bind(template)
            .fetch_optional(&mut *admin)
            .await?;
    Ok(allow_conn == Some(false))
}

/// How [`template_for`] makes a template, in its name: the baseline, then the migrations' statements,
/// unrecorded.
const TEMPLATE_LAYOUT: &str = "baseline+unrecorded-migrations/1";

/// `ou_tpl_` and a hash of `baseline` and `migrations`, so a branch that adds
/// a migration, or changes one, builds a template of its own instead of
/// copying one that lacks it.
fn template_name(baseline: &Baseline, migrations: &[SqlMigration]) -> String {
    let mut hasher = Sha256::new();
    // How a template is made: bump it when that changes, so no server copies one made before.
    hasher.update(TEMPLATE_LAYOUT.as_bytes());
    hasher.update(baseline.fingerprint().as_bytes());
    for migration in migrations {
        hasher.update(migration.timestamp.to_be_bytes());
        for part in [&migration.name, &migration.sql] {
            hasher.update(part.len().to_be_bytes());
            hasher.update(part.as_bytes());
        }
        hasher.update([u8::from(migration.non_transactional)]);
    }
    format!("ou_tpl_{}", &hex::encode(hasher.finalize())[..24])
}

async fn build_template_unless_there(
    admin_url: &str,
    admin: &mut PgConnection,
    baseline: &Baseline,
    migrations: &[SqlMigration],
    template: &str,
) -> Result<(), TestingError> {
    let allow_conn: Option<bool> =
        sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname = $1")
            .bind(template)
            .fetch_optional(&mut *admin)
            .await?;
    if let Some(allow_conn) = allow_conn {
        if allow_conn {
            execute_admin(
                admin_url,
                &format!(
                    "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
                    quote_pg_ident(template)
                ),
            )
            .await?;
        }
        return Ok(());
    }

    // Built under another name and renamed when done, so a build that
    // stops part way never passes for a template.
    let building = unique_name("ou_tplb");
    execute_admin(
        admin_url,
        &format!("CREATE DATABASE {}", quote_pg_ident(&building)),
    )
    .await?;
    let db_url = {
        let mut url = url::Url::parse(admin_url)?;
        url.set_path(&format!("/{building}"));
        url.to_string()
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url)
        .await?;
    let applied =
        match run_schema_migrations_with(&pool, baseline, &[], MigrationOptions::default()).await {
            Ok(_) => apply_unrecorded(&pool, migrations).await,
            Err(err) => Err(err.into()),
        };
    pool.close().await;
    if let Err(err) = applied {
        // A template that is not whole is no use to anyone.
        let drop = format!("DROP DATABASE {} WITH (FORCE)", quote_pg_ident(&building));
        execute_admin(admin_url, &drop).await?;
        return Err(err);
    }
    // Disallow connections BEFORE renaming into place, so no session can ever
    // connect to the published template name and queue concurrent clones behind
    // a RowExclusiveLock.
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
            quote_pg_ident(&building)
        ),
    )
    .await?;
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} RENAME TO {}",
            quote_pg_ident(&building),
            quote_pg_ident(template)
        ),
    )
    .await?;
    Ok(())
}

/// Runs the statements of `migrations`, in order, on the database `pool` connects to, without
/// recording them in `ou_schema_migrations`: the database then holds what they make, as one an
/// 18.7 release made them in does, and a test of the migration runner still finds each of them
/// its to apply (they are written to run again, `IF NOT EXISTS`).
async fn apply_unrecorded(pool: &PgPool, migrations: &[SqlMigration]) -> Result<(), TestingError> {
    for migration in migrations {
        for statement in crate::split_statements(&migration.sql) {
            sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

/// A lock key of its own for each template name.
fn template_lock_key(template: &str) -> i64 {
    template
        .bytes()
        .fold(0x4f55_5450_4c00_0000_i64, |key, byte| {
            key.wrapping_mul(31).wrapping_add(i64::from(byte))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_errors_say_where_they_come_from() {
        let cases = [
            (
                TestingError::from(TestkitError::ClickHouse("x".into())),
                "test server: clickhouse: x",
            ),
            (
                TestingError::from(PgError::InvalidBaseline("y".into())),
                "baseline: the database baseline is broken: y",
            ),
            (
                TestingError::from(sqlx::Error::PoolClosed),
                "postgres: attempted to acquire a connection on a closed pool",
            ),
            (
                TestingError::from(url::ParseError::EmptyHost),
                "OU_TEST_PG_URL: empty host",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[tokio::test]
    async fn a_broken_server_url_is_reported() {
        assert!(matches!(
            baseline_template("postgres://u:p@127.0.0.1:1/postgres").await,
            Err(TestingError::Sqlx(_))
        ));
    }

    /// The least a baseline holds, under a name no other run has used, so
    /// its template is built here and now.
    fn small_baseline(extra: &str) -> Result<Baseline, PgError> {
        let schema = format!(
            r#"CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;
CREATE TABLE public.migrations (id serial PRIMARY KEY, "timestamp" bigint NOT NULL, name varchar NOT NULL);
CREATE TABLE public."DataMigrations" (_id uuid DEFAULT public.uuid_generate_v4() NOT NULL, version integer NOT NULL, name varchar NOT NULL, executed boolean NOT NULL, "executedAt" timestamptz NOT NULL, "createdByActorType" varchar);
CREATE TABLE public."GlobalConfig" (_id uuid NOT NULL, "createdAt" timestamptz, "updatedAt" timestamptz, "instanceId" uuid);
CREATE TABLE public.{} (id integer);
{extra}"#,
            unique_name("only_here")
        );
        Baseline::parse(
            &schema,
            "1717605043663\tInitialMigration1717605043663\n",
            "AddDefaultGlobalConfig\n",
            r#"{"_id": "00000000-0000-0000-0000-000000000000"}"#,
        )
    }

    #[tokio::test]
    async fn without_a_server_there_is_no_database() -> Result<(), TestingError> {
        assert!(fresh_database_on(None, Baseline::embedded()?, &[])
            .await?
            .is_none());
        assert!(with_pool(None).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn templates_are_built_once_and_copied() -> Result<(), Box<dyn std::error::Error>> {
        let admin_url = ou_testkit::or_skip!(service_url(PG_URL_VAR)?);
        let baseline = small_baseline("")?;
        let template = template_for(&admin_url, &baseline, &[]).await?;
        assert_eq!(template_for(&admin_url, &baseline, &[]).await?, template);

        let copy = fresh_database_on(Some(admin_url.clone()), &baseline, &[]).await?;
        let (db, pool) = ou_testkit::or_skip!(with_pool(copy).await?);
        let migrations: i64 = sqlx::query_scalar("SELECT count(*) FROM public.migrations")
            .fetch_one(&pool)
            .await?;
        assert_eq!(migrations, 1);
        pool.close().await;
        drop(db);

        // Template must disallow direct connections so no session can block clones.
        let mut admin = PgConnection::connect(&admin_url).await?;
        let allow_conn: bool =
            sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname = $1")
                .bind(&template)
                .fetch_one(&mut admin)
                .await?;
        assert!(
            !allow_conn,
            "template {template} must set datallowconn=false"
        );
        admin.close().await?;

        // Dropping a cached template externally is healed on the next fresh_database_on call.
        execute_admin(
            &admin_url,
            &format!("DROP DATABASE {}", quote_pg_ident(&template)),
        )
        .await?;
        let healed = fresh_database_on(Some(admin_url.clone()), &baseline, &[]).await?;
        drop(healed);

        execute_admin(
            &admin_url,
            &format!("DROP DATABASE {}", quote_pg_ident(&template)),
        )
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_template_that_cannot_be_built_is_not_left_behind(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin_url = ou_testkit::or_skip!(service_url(PG_URL_VAR)?);
        let baseline = small_baseline("SELECT no_such_function();")?;
        assert!(matches!(
            template_for(&admin_url, &baseline, &[]).await,
            Err(TestingError::Pg(PgError::BaselineStatement { .. }))
        ));
        let mut admin = PgConnection::connect(&admin_url).await?;
        let template = template_name(&baseline, &[]);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_database WHERE datname = $1")
            .bind(&template)
            .fetch_one(&mut admin)
            .await?;
        assert_eq!(left, 0);
        admin.close().await?;
        Ok(())
    }

    /// A migration that adds a column, to the small baseline's `GlobalConfig`.
    fn adding(column: &str) -> SqlMigration {
        SqlMigration {
            timestamp: 1_809_999_000_000,
            name: format!("Add{column}"),
            sql: format!(
                r#"ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "{column}" text;"#
            ),
            non_transactional: false,
        }
    }

    /// The columns `table` has in the database `pool` connects to.
    async fn columns_of(pool: &PgPool, table: &str) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1 ORDER BY column_name",
        )
        .bind(table)
        .fetch_all(pool)
        .await
    }

    #[test]
    fn a_template_is_named_for_its_baseline_and_its_migrations() -> Result<(), PgError> {
        let baseline = small_baseline("")?;
        let bare = template_name(&baseline, &[]);
        assert!(bare.starts_with("ou_tpl_"));
        assert_eq!(bare.len(), "ou_tpl_".len() + 24);
        assert_eq!(template_name(&baseline, &[]), bare);

        // A branch that adds a migration, or changes one, gets a template of its own.
        let added = template_name(&baseline, &[adding("first")]);
        assert_ne!(added, bare);
        assert_eq!(template_name(&baseline, &[adding("first")]), added);
        assert_ne!(template_name(&baseline, &[adding("other")]), added);
        let mut outside = adding("first");
        outside.non_transactional = true;
        assert_ne!(template_name(&baseline, &[outside]), added);
        assert_ne!(
            template_name(&baseline, &[adding("first"), adding("second")]),
            added
        );
        // And so does another baseline.
        assert_ne!(template_name(&small_baseline("")?, &[]), bare);
        Ok(())
    }

    /// A test's database holds what the migrations make after the baseline,
    /// unrecorded, so the runner applies them again; a template without them is
    /// another.
    #[tokio::test]
    async fn a_copy_holds_the_migrations_its_template_applied(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin_url = ou_testkit::or_skip!(service_url(PG_URL_VAR)?);
        let baseline = small_baseline("")?;
        let migrations = [adding("addedByTest")];

        let with = template_for(&admin_url, &baseline, &migrations).await?;
        let without = template_for(&admin_url, &baseline, &[]).await?;
        assert_ne!(with, without);

        let copy = fresh_database_on(Some(admin_url.clone()), &baseline, &migrations).await?;
        let (db, pool) = ou_testkit::or_skip!(with_pool(copy).await?);
        assert_eq!(
            columns_of(&pool, "GlobalConfig").await?,
            ["_id", "addedByTest", "createdAt", "instanceId", "updatedAt"]
        );
        let recorded: Option<i64> = sqlx::query_scalar(
            "SELECT count(*) FROM ou_schema_migrations WHERE name = 'AddaddedByTest'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap_or(None);
        assert_eq!(recorded.unwrap_or(0), 0);
        // The runner applies it again, as it was written to, and records it.
        let report =
            run_schema_migrations_with(&pool, &baseline, &migrations, MigrationOptions::default())
                .await?;
        assert_eq!(report.applied, ["AddaddedByTest"]);
        pool.close().await;
        drop(db);

        let copy = fresh_database_on(Some(admin_url.clone()), &baseline, &[]).await?;
        let (db, pool) = ou_testkit::or_skip!(with_pool(copy).await?);
        assert_eq!(
            columns_of(&pool, "GlobalConfig").await?,
            ["_id", "createdAt", "instanceId", "updatedAt"]
        );
        pool.close().await;
        drop(db);

        for template in [with, without] {
            execute_admin(
                &admin_url,
                &format!("DROP DATABASE {}", quote_pg_ident(&template)),
            )
            .await?;
        }
        Ok(())
    }

    /// A test's database holds every column the Schema IR names, those this
    /// release's migrations add among them (`GlobalConfig.blockedEmailDomains`),
    /// so a read of any record selects only columns that are there (#15169).
    #[tokio::test]
    async fn a_fresh_database_holds_every_column_the_schema_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let held: std::collections::BTreeSet<(String, String)> = sqlx::query_as(
            "SELECT table_name::text, column_name::text FROM information_schema.columns \
             WHERE table_schema = 'public'",
        )
        .fetch_all(&pool)
        .await?
        .into_iter()
        .collect();
        // Node's virtual columns are computed in the query, not stored (`is_virtual_column`).
        let missing: Vec<String> = ou_schema_ir::pg_tables()
            .iter()
            .flat_map(|table| {
                table
                    .columns()
                    .iter()
                    .map(move |column| (table.table_name, column.name))
            })
            .filter(|(table, column)| !crate::query::is_virtual_column(table, column))
            .filter(|(table, column)| !held.contains(&(table.to_string(), column.to_string())))
            .map(|(table, column)| format!("{table}.{column}"))
            .collect();
        assert_eq!(missing, Vec::<String>::new());
        assert!(columns_of(&pool, "GlobalConfig")
            .await?
            .contains(&"blockedEmailDomains".to_string()));
        pool.close().await;
        drop(db);
        Ok(())
    }

    #[test]
    fn template_lock_keys_differ_by_name() {
        assert_ne!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_b"));
        assert_eq!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_a"));
    }
}
