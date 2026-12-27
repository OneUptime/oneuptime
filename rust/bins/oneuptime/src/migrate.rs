//! `oneuptime migrate`: brings PostgreSQL and ClickHouse to this release's
//! schema and sets the installation up, in the order `packages/App/Migrate.ts`
//! does for the Node release, writing what it writes (crates/ou-setup):
//!
//! 1. refuse an upgrade that skips a major version;
//! 2. the PostgreSQL schema: the Node release's baseline on a new database,
//!    its settings row written with what `UpdateGlobalConfigFromEnv` writes
//!    from this server's configuration; with the Enterprise Edition's
//!    backups set up, a backup before this release's own schema migrations
//!    apply (`ou_setup::pre_upgrade_backup`); then this release's job tables,
//!    and the schema migrations that ran in the instance's change log;
//! 3. the ENCRYPTION_SECRET check, which refuses a key that cannot read the
//!    database;
//! 4. the ClickHouse tables and views, and the record of the sync;
//! 5. the data migrations this release runs itself, and the version the
//!    database is migrated to;
//! 6. the startup migrations: the global LLM provider, the bundled global
//!    Runner, help and support, and the first admin.
//!
//! The run is written to `MigrationRun` as it goes, for OneUptime Health.
//! It reads the settings the Node release reads (`DATABASE_*`,
//! `CLICKHOUSE_*`, `REDIS_*`, `ENCRYPTION_SECRET`, the settings each step
//! reads, `ONEUPTIME_ALLOW_MAJOR_SKIP`, `SKIP_PRE_UPGRADE_BACKUP`,
//! `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`, `APP_VERSION`) and prints what each
//! step did as JSON. `--dry-run` prints what each would do, and changes
//! nothing. A step that fails stops the run, which exits 1, as the Node
//! release's does; a startup migration that fails is recorded, and the run
//! goes on.
//!
//! A server that applies the migrations as it starts goes on without
//! ClickHouse ([`migrate_at_start`]): checks, incidents and paging need
//! PostgreSQL alone (#17777).

use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::datastore_wait::{Datastore, HintOptions};
use ou_cache::{
    CacheMode, DistributedLock, LocalCacheBackend, LockWhileAwayToo, ValkeyCacheBackend,
    ValkeyTimeouts,
};
use ou_config::setup::SetupConfig;
use ou_config::{
    ClickHouseSettings, DatastoreConfig, EnvSource, MigrationLockSettings, PostgresSettings,
};
use ou_db_ch::{
    apply_clickhouse_baseline, plan_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient,
    ClickHouseConfig, ClickHouseSchemaReport, ClusterTarget, ReleaseTables,
};
use ou_db_pg::baseline::{decide, decide_with_bridge, inspect_database, pending_bridge_migrations};
use ou_db_pg::migration_status::MigrationWait;
use ou_db_pg::password_file::{follow_password_file, PasswordFileNews};
use ou_db_pg::tls::with_tls;
use ou_db_pg::{
    applied_rust_migrations, apply_pending_bridge_migrations, plan_schema_migrations,
    run_schema_migrations_then, run_schema_migrations_with, rust_schema_migrations,
    validate_online_ddl, Baseline, BaselineStep, DatabaseState, MigrationOptions, PgError,
    SchemaMigrationPlan, SchemaMigrationReport, SqlMigration, StatementLockPolicy,
};
use ou_jobs::PgJobQueue;
use ou_runtime::ShutdownSignal;
use ou_setup::change_event::record_schema_migrations_ran;
use ou_setup::clickhouse_sync::record_clickhouse_schema_sync;
use ou_setup::data_migrations::{
    plan_data_migrations, run_data_migrations, DataMigrationStep, GlobalConfigUpdate,
    DATA_MIGRATION_LOCK_WAIT,
};
use ou_setup::global_config::{baseline_for, messaging_values, read_capacity_seed, CapacitySeed};
use ou_setup::key_check::check_at_boot;
use ou_setup::migrated_version::{parse_version_parts, read_migrated_version};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use ou_setup::migrations_18x::ClickHouseMigrationContext;
use ou_setup::pre_upgrade_backup::{
    before_applying, BackupOptions, PreUpgradeBackupSettings, SystemEffects,
};
use ou_setup::run_record::{RunPhase, RunRecorder};
use ou_setup::startup::{
    plan_startup_migrations, run_startup_migrations, StartupStep, STARTUP_MIGRATION_LOCK_WAIT,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use crate::datastores::{
    ask_clickhouse_and_valkey, ask_postgres, clickhouse_within, refusal, Asked,
};

/// Where the upgrade guide is.
pub(crate) const UPGRADING_DOCS_URL: &str = "https://oneuptime.com/docs/installation/upgrading";

/// Default wait for pending PostgreSQL schema migrations when
/// `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` (15 minutes, matching Node's
/// `PostgresMigrationWaitTimeoutMs`).
pub(crate) const DEFAULT_DATABASE_MIGRATION_WAIT_TIMEOUT_MS: u64 = 15 * 60 * 1000;

/// How often a non-migrating server checks PostgreSQL for pending schema
/// migrations (`SchemaMigrationWait.ts`: 5 s).
pub(crate) const SCHEMA_WAIT_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// How often a non-migrating server repeats its waiting log line
/// (`SchemaMigrationWait.ts`: 60 s).
pub(crate) const SCHEMA_WAIT_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// How many pending migrations a wait message names at most (`MIGRATIONS_NAMED`).
const WAIT_MIGRATIONS_NAMED: usize = 5;

/// How long Valkey has to answer the migrations a server runs: they go on without it.
const VALKEY_HAS: Duration = Duration::from_secs(2);

/// How long ClickHouse has to take the metrics of the incidents and alerts that the data migrations
/// change. A server writes what it has not by then.
const METRICS_WRITTEN_WITHIN: Duration = Duration::from_secs(60);

/// The tasks of ClickHouse's distributed DDL queue that are not finished
/// (`warnOnUnfinishedDistributedDdl`).
const UNFINISHED_DISTRIBUTED_DDL: &str = "SELECT entry, host, status FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 200";

/// Timing policy for [`wait_for_schema_readiness_with`] (matching Node's
/// `SchemaMigrationWaitPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SchemaWaitPolicy {
    /// Total time to wait before giving up (`Duration::ZERO` skips waiting).
    pub timeout: Duration,
    /// Pause between consecutive PostgreSQL schema checks.
    pub poll_interval: Duration,
    /// Minimum interval between repeated waiting log lines.
    pub log_interval: Duration,
}

/// Why waiting for schema readiness on a non-migrating pod stopped (`#14395`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SchemaWaitError {
    /// `DATABASE_MIGRATION_WAIT_TIMEOUT_MS` elapsed before the schema reached head.
    TimedOut(String),
    /// Shutdown arrived while waiting.
    Cancelled,
}

/// Why `ENCRYPTION_SECRET` verification at boot failed (`#14395`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyCheckBootError {
    /// PostgreSQL could not be reached yet; retryable.
    Transient(String),
    /// Stored key check does not match `ENCRYPTION_SECRET`; fail fast.
    Mismatch(String),
}

/// Reads `DATABASE_MIGRATION_WAIT_TIMEOUT_MS` as Node's
/// `PostgresMigrationWaitTimeoutMs` reads it (`0` = start without waiting).
pub(crate) fn database_migration_wait_timeout(env: &EnvSource) -> Duration {
    let mut warnings = Vec::new();
    let ms = env.parse_int(
        "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
        900_000,
        Some(0),
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = warning.key.as_str(), "{}", warning.message);
    }
    Duration::from_millis(u64::try_from(ms).unwrap_or(DEFAULT_DATABASE_MIGRATION_WAIT_TIMEOUT_MS))
}

/// How `oneuptime migrate` was asked to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MigrateOptions {
    /// Look, and change nothing.
    pub dry_run: bool,
    /// Let an upgrade skip a major version (`--allow-major-skip`, or
    /// `ONEUPTIME_ALLOW_MAJOR_SKIP`).
    pub allow_major_skip: bool,
    /// Run by the server at its start (`RUN_DATABASE_MIGRATIONS_ON_BOOT`), not
    /// by `oneuptime migrate`: the server signs with the installation's own
    /// key, so it knows the setup token even when ENCRYPTION_SECRET is not
    /// the operator's own, and writes the link that creates the first account.
    pub in_server: bool,
}

/// That a server starts, which goes on without ClickHouse.
#[derive(Debug, Clone, Copy)]
struct Start<'a> {
    /// Told when ClickHouse's tables are not brought to this release.
    tables: &'a ReleaseTables,
    /// How long ClickHouse has to answer.
    clickhouse_has: Duration,
}

/// What one run reads.
struct Run<'a> {
    pool: &'a PgPool,
    env: &'a EnvSource,
    config: &'a DatastoreConfig,
    setup: &'a SetupConfig,
    version: &'a str,
    allow_major_skip: bool,
    in_server: bool,
    /// Where a server starts: ClickHouse's part must succeed anywhere else.
    start: Option<Start<'a>>,
    recorder: &'a RunRecorder,
    /// The backup an upgrade takes before this release's own schema
    /// migrations (#12908).
    backup: &'a BackupOptions,
    /// This release's own schema migrations, which apply after the Node
    /// baseline.
    schema_migrations: &'a [SqlMigration],
}

/// Runs `oneuptime migrate` with the settings in `env`; the report, as JSON.
pub(crate) async fn run_migrate(
    env: &EnvSource,
    options: MigrateOptions,
) -> Result<String, String> {
    run_migrate_with(env, options, &rust_schema_migrations()).await
}

/// [`run_migrate`], with `schema_migrations` as this release's own.
async fn run_migrate_with(
    env: &EnvSource,
    options: MigrateOptions,
    schema_migrations: &[SqlMigration],
) -> Result<String, String> {
    run_as_asked(env, options, schema_migrations, None).await
}

/// Runs the migrations of a server that starts. ClickHouse has `clickhouse_has` to answer; when it
/// does not, or its part fails, the server goes on without it and `tables` are said to be missing:
/// whoever runs the migrations again and gets through says that they are there.
pub(crate) async fn migrate_at_start(
    env: &EnvSource,
    tables: &ReleaseTables,
    clickhouse_has: Duration,
) -> Result<String, String> {
    let options = MigrateOptions {
        dry_run: false,
        allow_major_skip: false,
        in_server: true,
    };
    let start = Start {
        tables,
        clickhouse_has,
    };
    run_as_asked(env, options, &rust_schema_migrations(), Some(start)).await
}

async fn run_as_asked(
    env: &EnvSource,
    options: MigrateOptions,
    schema_migrations: &[SqlMigration],
    start: Option<Start<'_>>,
) -> Result<String, String> {
    let config = DatastoreConfig::from_env(env);
    let setup = SetupConfig::from_env(env);
    let mut backup_warnings = Vec::new();
    let backup = PreUpgradeBackupSettings::from_env(env, &mut backup_warnings);
    for warning in config
        .warnings
        .iter()
        .chain(&setup.warnings)
        .chain(&backup_warnings)
    {
        tracing::warn!(key = warning.key.as_str(), "{}", warning.message);
    }
    let version = env.app_version();
    let backup = BackupOptions::new(&backup, &version);
    let allow_major_skip =
        options.allow_major_skip || is_major_skip_allowed(env.get("ONEUPTIME_ALLOW_MAJOR_SKIP"));

    let pool = migration_pool(env, &config.postgres, 4)
        .await
        .map_err(|err| {
            if let Some(explained) =
                ou_app::datastores::describe_postgres_tls_error(&err, &config.postgres)
            {
                tracing::error!("{explained}");
                format!(
                    "could not connect to PostgreSQL at {}:{} (DATABASE_HOST, DATABASE_PORT): {explained}",
                    config.postgres.host, config.postgres.port
                )
            } else {
                format!(
                    "could not connect to PostgreSQL at {}:{} (DATABASE_HOST, DATABASE_PORT): {err}",
                    config.postgres.host, config.postgres.port
                )
            }
        })?;
    follow_password_file(env, vec![pool.clone()], PasswordFileNews::log);
    check_postgres(&config.postgres).await?;
    if start.is_none() {
        // Said before anything is migrated: the release before this one goes on.
        refuse(ask_clickhouse_and_valkey(env).await)?;
    }
    let recorder = RunRecorder::begin_job(&version);
    let run = Run {
        pool: &pool,
        env,
        config: &config,
        setup: &setup,
        version: &version,
        allow_major_skip,
        in_server: options.in_server,
        start,
        recorder: &recorder,
        backup: &backup,
        schema_migrations,
    };
    let report = if options.dry_run {
        plan(&run).await
    } else {
        migrate(&run).await
    };
    if let Err(message) = &report {
        // As Migrate.ts ends a run that failed: the run with its error.
        tracing::error!("Migrate failed:");
        tracing::error!("{message}");
        recorder.fail(message).await;
    }
    pool.close().await;
    report.map(|report| report.to_string())
}

/// A pool of up to `connections` for migrations, whose locks belong to a session: at the address
/// that keeps one where there is one and it answers ([`PostgresSettings::for_sessions`]), as a
/// lock taken through a pooler that hands out its connections by transaction can stay taken for
/// minutes after its process ended (#17260), and otherwise at the server's own.
async fn migration_pool(
    env: &EnvSource,
    settings: &PostgresSettings,
    connections: u32,
) -> Result<PgPool, sqlx::Error> {
    let open = |settings: &PostgresSettings| {
        PgPoolOptions::new()
            .max_connections(connections)
            .acquire_timeout(Duration::from_millis(settings.connect_timeout_ms.max(1)))
            .connect_with(postgres_options(settings))
    };
    if let Some(sessions) = settings.for_sessions(env, &mut Vec::new()) {
        match open(&sessions).await {
            Ok(pool) => return Ok(pool),
            Err(err) => tracing::warn!(
                "The migrations go through the connection pooler, where their locks can outlast them: could not connect to PostgreSQL at {}:{}/{}: {err}",
                sessions.host,
                sessions.port,
                sessions.database
            ),
        }
    }
    open(settings).await
}

/// `oneuptime migrate --check-connection`: whether this release can use the datastores the
/// settings lead to, asked by an update while the release before it still runs. Every refusal is
/// a line of its own. A ClickHouse or a Valkey that is away is no refusal.
pub(crate) async fn check_connection(env: &EnvSource) -> Result<String, String> {
    let settings = DatastoreConfig::from_env(env);
    let (postgres, others) = tokio::join!(
        check_postgres(&settings.postgres),
        ask_clickhouse_and_valkey(env)
    );
    let mut answers = Map::from_iter([("postgres".to_string(), Value::from("ok"))]);
    for asked in &others {
        answers.insert(asked.key.to_string(), Value::from(asked.answer.as_str()));
    }
    match (postgres, refuse(others)) {
        (Ok(()), Ok(())) => Ok(Value::Object(answers).to_string()),
        (Err(postgres), Err(others)) => Err(format!("{postgres}\n{others}")),
        (Err(refused), Ok(())) | (Ok(()), Err(refused)) => Err(refused),
    }
}

/// Fails if this release refuses the TLS of one of the datastores `asked`: a line for each.
fn refuse(asked: Vec<Asked>) -> Result<(), String> {
    let refused: Vec<String> = asked
        .into_iter()
        .filter_map(|asked| asked.refused)
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(refused.join("\n"))
}

/// Whether the PostgreSQL in `settings` takes what this server asks of it.
async fn check_postgres(settings: &PostgresSettings) -> Result<(), String> {
    let limit = Duration::from_millis(settings.connect_timeout_ms.max(1));
    let Err(failure) = ask_postgres(postgres_options(settings), limit).await else {
        return Ok(());
    };
    let target = format!("{}:{}", settings.host, settings.port);
    if failure.is_tls_refused() {
        let options = HintOptions::default();
        return Err(refusal(Datastore::Postgres, &target, &failure, options));
    }
    Err(format!(
        "could not use PostgreSQL at {target} (DATABASE_HOST, DATABASE_PORT): {}",
        failure.error
    ))
}

/// The connection options of the PostgreSQL in `settings`, with the TLS the
/// Node release would use.
pub(crate) fn postgres_options(settings: &PostgresSettings) -> PgConnectOptions {
    let options = PgConnectOptions::new()
        .host(&settings.host)
        .port(settings.port)
        .username(&settings.username)
        .password(&settings.password)
        .database(&settings.database)
        .application_name("oneuptime-migrate");
    with_tls(options, settings.tls.as_ref())
}

/// A client of the ClickHouse in `settings`, patient enough for `ON CLUSTER` DDL.
pub(crate) fn clickhouse_client(settings: &ClickHouseSettings) -> Result<ClickHouseClient, String> {
    migration_clickhouse_client(settings, None)
}

/// The key of how long an `ON CLUSTER` DDL statement waits for every host.
const DISTRIBUTED_DDL_TASK_TIMEOUT_KEY: &str = "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS";

/// `CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS`: how long the initiator
/// of an `ON CLUSTER` DDL statement waits for every host to apply it
/// (ClickHouse's `distributed_ddl_task_timeout`), any whole number as Node
/// read it: 0 queues the task and answers at once, a negative one sets no
/// server-side limit. Unset, none is sent and ClickHouse's own 180 seconds
/// hold, as before; a value that is no whole number is a warning, and unset.
pub(crate) fn distributed_ddl_task_timeout(env: &EnvSource) -> Option<i64> {
    env.get_non_empty(DISTRIBUTED_DDL_TASK_TIMEOUT_KEY)?;
    let mut warnings = Vec::new();
    let seconds = env.parse_int(
        DISTRIBUTED_DDL_TASK_TIMEOUT_KEY,
        0,
        None,
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    warnings.is_empty().then_some(seconds)
}

/// How long the migrations' client waits for an answer: 10 minutes, or with
/// a DDL wait of `ddl_task_timeout` seconds set, at least 30 minutes and that
/// wait with two minutes to spare, as Node's migration pool waited (an
/// `ON CLUSTER` statement sends nothing while it waits).
pub(crate) fn migration_request_timeout(ddl_task_timeout: Option<i64>) -> Duration {
    match ddl_task_timeout {
        None => Duration::from_secs(600),
        Some(seconds) => {
            let wait = u64::try_from(seconds.saturating_add(120)).unwrap_or(0);
            Duration::from_secs(wait.max(30 * 60))
        }
    }
}

/// [`clickhouse_client`], sending `distributed_ddl_task_timeout` with every
/// statement when `ddl_task_timeout` is set, and waiting for its answers as
/// long as [`migration_request_timeout`] says.
pub(crate) fn migration_clickhouse_client(
    settings: &ClickHouseSettings,
    ddl_task_timeout: Option<i64>,
) -> Result<ClickHouseClient, String> {
    let mut config = ClickHouseConfig::new(settings.url.clone());
    config.database = settings.database.clone();
    config.username = settings.username.clone();
    config.password = settings.password.clone();
    config.request_timeout = migration_request_timeout(ddl_task_timeout);
    config.tls_ca_pem = settings.tls.as_ref().map(|tls| tls.ca_pem.clone());
    config.tls_client_pem = settings.tls.as_ref().and_then(|tls| tls.client_pem.clone());
    if let Some(seconds) = ddl_task_timeout {
        config.statement_settings = vec![("distributed_ddl_task_timeout", seconds.to_string())];
    }
    ClickHouseClient::new(config).map_err(say)
}

/// What an error says, for the report.
fn say(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// The version the database is migrated to, and a warning for an upgrade
/// to the next major version; an upgrade that skips one is refused, before
/// anything is migrated.
async fn check_version(run: &Run<'_>) -> Result<(Option<String>, Option<String>), String> {
    let migrated = read_migrated_version(run.pool).await;
    let warning = check_major_version_jump(
        migrated.as_deref(),
        run.version,
        run.allow_major_skip,
        is_running_in_kubernetes(run.env),
    )?;
    if let Some(warning) = &warning {
        tracing::warn!("{warning}");
    }
    Ok((migrated, warning))
}

/// What both kinds of run read before they look at the databases.
struct Prepared {
    messaging: Result<serde_json::Map<String, Value>, String>,
    capacity: CapacitySeed,
    encryption_secret: String,
    baseline: Baseline,
    schema_migrations: Vec<String>,
    clickhouse: ClickHouseClient,
    target: ClusterTarget,
    clickhouse_baseline: &'static ClickHouseBaseline,
}

impl Prepared {
    /// Reads the settings: what UpdateGlobalConfigFromEnv writes, the
    /// baseline a new database is made from, ClickHouse's.
    fn read(run: &Run<'_>) -> Result<Self, String> {
        let setup = run.setup;
        let messaging = messaging_values(&setup.messaging, &setup.encryption.secret);
        let capacity = read_capacity_seed(&setup.clickhouse_capacity);
        let embedded = Baseline::embedded().map_err(say)?;
        let baseline = baseline_for(
            embedded,
            messaging.as_ref().map_err(String::as_str),
            &capacity,
        );
        let schema_migrations = baseline
            .typeorm_migrations()
            .iter()
            .map(|migration| migration.name.clone())
            .collect();
        let settings = &run.config.clickhouse;
        let clickhouse =
            migration_clickhouse_client(settings, distributed_ddl_task_timeout(run.env))?;
        let target = ClusterTarget::new(
            &settings.database,
            &settings.cluster,
            settings.sharding_key.as_deref(),
        )
        .map_err(say)?;
        Ok(Self {
            messaging,
            capacity,
            encryption_secret: setup.encryption.secret.clone(),
            baseline,
            schema_migrations,
            clickhouse,
            target,
            clickhouse_baseline: ClickHouseBaseline::embedded().map_err(say)?,
        })
    }

    /// The names of the schema migrations this release ships.
    fn schema_migration_names(&self) -> Vec<&str> {
        self.schema_migrations.iter().map(String::as_str).collect()
    }

    /// What the data migration step reads.
    fn data_step<'a>(
        &'a self,
        version: &'a str,
        names: &'a [&'a str],
        domain_runner: Option<&'a dyn DomainDataMigrationRunner>,
    ) -> DataMigrationStep<'a> {
        DataMigrationStep {
            version,
            schema_migrations: names,
            global_config: GlobalConfigUpdate {
                messaging: self.messaging.as_ref().map_err(String::as_str),
                capacity: &self.capacity,
            },
            encryption_secret: &self.encryption_secret,
            clickhouse: Some(ClickHouseMigrationContext {
                client: &self.clickhouse,
                baseline: self.clickhouse_baseline,
                target: &self.target,
            }),
            domain_runner,
            lock_wait: DATA_MIGRATION_LOCK_WAIT,
            without_clickhouse: false,
        }
    }

    /// Brings ClickHouse's tables to this release. It first has the time to answer that `run`
    /// gives it as a server starts: it may be starting too.
    async fn sync_clickhouse(&self, run: &Run<'_>) -> Result<ClickHouseSchemaReport, String> {
        let settings = &run.config.clickhouse;
        let said = |error: String| format!("ClickHouse at {}: {error}", settings.url);
        if let Some(start) = run.start {
            clickhouse_within(settings, start.clickhouse_has)
                .await
                .map_err(said)?;
        }
        apply_clickhouse_baseline(&self.clickhouse, self.clickhouse_baseline, &self.target)
            .await
            .map_err(|error| said(error.to_string()))
    }
}

/// Migrates, as Migrate.ts does.
async fn migrate(run: &Run<'_>) -> Result<Value, String> {
    let (migrated, major_warning) = match check_version(run).await {
        Ok(checked) => checked,
        Err(refusal) => {
            // Written for OneUptime Health, though nothing else is.
            run.recorder.refuse_upgrade(run.pool, &refusal).await;
            return Err(refusal);
        }
    };
    let prepared = Prepared::read(run)?;
    let recorder = run.recorder;
    let pool = run.pool;

    // The PostgreSQL schema. With the Enterprise Edition's backups set up, a
    // backup is taken first, in the run's turn, as the Node release takes it
    // (PreUpgradeBackup, #12908). Any existing OneUptime database missing
    // post-initial historical TypeORM migrations is bridged idempotently before
    // the baseline check (#14395).
    recorder.use_pool(pool).await;
    recorder.enter_phase(RunPhase::PostgresSchema).await;
    let effects = SystemEffects::default();
    let take_backup = before_applying(pool, run.backup, &effects, Some(recorder));
    let mut migration_options = MigrationOptions::default();
    let configured_wait = database_migration_wait_timeout(run.env);
    if !configured_wait.is_zero() {
        migration_options.lock_policy.wait_timeout = configured_wait;
    }
    migration_options.statement_lock = migration_statement_lock_policy(run.env);
    let (bridged, backup_taken) = apply_pending_bridge_migrations(
        pool,
        &prepared.baseline,
        run.schema_migrations,
        migration_options,
        &take_backup,
    )
    .await
    .map_err(say)?;
    let mut postgres = if backup_taken {
        run_schema_migrations_with(
            pool,
            &prepared.baseline,
            run.schema_migrations,
            migration_options,
        )
        .await
        .map_err(say)?
    } else {
        run_schema_migrations_then(
            pool,
            &prepared.baseline,
            run.schema_migrations,
            migration_options,
            &take_backup,
        )
        .await
        .map_err(say)?
    };
    if !bridged.is_empty() {
        let mut all_applied = bridged;
        all_applied.extend(postgres.applied);
        postgres.applied = all_applied;
    }
    PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await
        .map_err(|err| format!("creating the job queue's tables failed: {err}"))?;
    // The schema may have just made the run's table: looked for again.
    recorder.use_pool(pool).await;
    let schema_migrations_ran = record_schema_migrations_ran(
        pool,
        &schema_migrations_that_ran(&prepared, &postgres),
        run.version,
    )
    .await;
    let settings_from_configuration = if postgres.baseline_applied && prepared.messaging.is_ok() {
        prepared.capacity.log_as_seeded();
        "with-the-baseline"
    } else {
        "by-the-data-migration-step"
    };

    // The ENCRYPTION_SECRET check.
    let setup = run.setup;
    let key_check = check_at_boot(pool, &setup.encryption, setup.install_kind, false).await?;

    // The lock sign-ups take, which the first admin's election and domain data
    // migrations take too.
    let valkey = connect_valkey(run.env, run.in_server).await?.map(Arc::new);

    // ClickHouse, which a server that starts goes on without.
    recorder.enter_phase(RunPhase::ClickhouseSchema).await;
    let synced = prepared.sync_clickhouse(run).await;
    let clickhouse_schema_sync =
        record_clickhouse_schema_sync(pool, run.version, synced.as_ref().map_err(String::as_str))
            .await;
    let (clickhouse, mut clickhouse_waits) = match synced {
        Ok(synced) => (json!(synced), None),
        Err(why) if run.start.is_some() => (Value::Null, Some(why)),
        Err(why) => return Err(why),
    };

    // The data migrations.
    recorder.enter_phase(RunPhase::DataMigration).await;
    let names = prepared.schema_migration_names();
    let domain_runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        Some(prepared.clickhouse.clone()),
        valkey.clone(),
        run.env,
        setup.encryption.secret.clone(),
        setup.encryption.previous.clone(),
    );
    let mut step = prepared.data_step(run.version, &names, Some(&domain_runner));
    step.without_clickhouse = clickhouse_waits.is_some();
    let data = match run_data_migrations(pool, recorder, &step).await {
        Err(why) if run.start.is_some() && clickhouse_waits.is_none() => {
            // One of those that need ClickHouse may have failed: a server needs the others alone.
            step.without_clickhouse = true;
            let others = run_data_migrations(pool, recorder, &step).await;
            clickhouse_waits = others.is_ok().then_some(why);
            others
        }
        ran => ran,
    };
    // Also when one failed: those before it do not run again.
    domain_runner
        .finish(if step.without_clickhouse {
            Duration::ZERO
        } else {
            METRICS_WRITTEN_WITHIN
        })
        .await;
    let data = data?;
    match (&clickhouse_waits, run.start) {
        (Some(why), Some(start)) => {
            tracing::error!(
                "OneUptime starts without ClickHouse. Checks, incidents and paging go on, and what is sent to OneUptime meanwhile is kept, or refused so that its sender keeps it. ClickHouse's tables are brought to this release as soon as it answers. {why}"
            );
            start.tables.are_missing(why.as_str());
        }
        _ => warn_on_unfinished_distributed_ddl(&prepared.clickhouse).await,
    }

    // The startup migrations.
    recorder.enter_phase(RunPhase::StartupMigration).await;
    let setup_token = known_setup_token(pool, run.env, setup, run.in_server).await;
    let election = valkey.map(lock_while_away_too);
    let startup = run_startup_migrations(
        pool,
        &StartupStep {
            config: setup,
            version: run.version,
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: election.as_ref().map(|lock| lock as &dyn DistributedLock),
            setup_token: setup_token.as_deref(),
        },
    )
    .await;
    if let Some(notice) = ou_app::changed_command_notice(pool).await {
        tracing::warn!(
            operator_notice = true,
            "{notice} The Helm chart's own report of CloudNativePG's backups needs no change."
        );
    }
    recorder.finish_job().await;

    Ok(json!({
        "mode": "migrate",
        "dryRun": false,
        "version": run.version,
        "migratedVersion": migrated,
        "majorVersionWarning": major_warning,
        "postgres": postgres,
        "settingsFromConfiguration": settings_from_configuration,
        "encryptionKeyCheck": key_check,
        "clickhouse": clickhouse,
        "clickhouseWaits": clickhouse_waits,
        "dataMigrations": data,
        "startupMigrations": startup,
        "records": {
            "migrationRun": recorder.id().await,
            "schemaMigrationsRan": schema_migrations_ran,
            "clickhouseSchemaSync": clickhouse_schema_sync,
        },
    }))
}

/// Says what [`migrate`] would do, and changes nothing.
async fn plan(run: &Run<'_>) -> Result<Value, String> {
    let (migrated, major_warning) = check_version(run).await?;
    let prepared = Prepared::read(run)?;
    let pool = run.pool;
    let setup = run.setup;
    let postgres = plan_with_bridge(pool, &prepared.baseline, run.schema_migrations)
        .await
        .map_err(say)?;
    // A new database holds nothing the steps after the schema read yet.
    let existing = (!matches!(postgres.baseline, BaselineStep::Apply { .. })).then_some(pool);
    let key_check = match existing {
        Some(pool) => Some(check_at_boot(pool, &setup.encryption, setup.install_kind, true).await?),
        None => None,
    };
    let clickhouse = plan_clickhouse_baseline(
        &prepared.clickhouse,
        prepared.clickhouse_baseline,
        &prepared.target,
    )
    .await
    .map_err(|err| format!("ClickHouse at {}: {err}", run.config.clickhouse.url))?;
    let names = prepared.schema_migration_names();
    let data = plan_data_migrations(existing, &prepared.data_step(run.version, &names, None)).await;
    let startup = plan_startup_migrations(
        existing,
        &StartupStep {
            config: setup,
            version: run.version,
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: None,
            setup_token: None,
        },
    )
    .await;
    Ok(json!({
        "mode": "migrate",
        "dryRun": true,
        "version": run.version,
        "migratedVersion": migrated,
        "majorVersionWarning": major_warning,
        "postgres": postgres,
        "encryptionKeyCheck": key_check,
        "clickhouse": clickhouse,
        "dataMigrations": data,
        "startupMigrations": startup,
    }))
}

/// The schema migrations that ran: every one the baseline holds when it
/// was applied, then this release's own.
fn schema_migrations_that_ran(
    prepared: &Prepared,
    postgres: &SchemaMigrationReport,
) -> Vec<String> {
    let baseline: &[String] = if postgres.baseline_applied {
        &prepared.schema_migrations
    } else {
        &[]
    };
    baseline.iter().chain(&postgres.applied).cloned().collect()
}

/// How the statements of a schema migration wait for a table's lock, and how
/// long a migration that ran out is tried again, as the Node release's
/// `SchemaMigrationRunner` held them ([`MigrationLockSettings`]): unset,
/// Node's 2 s and ten minutes (#14725).
pub(crate) fn migration_statement_lock_policy(env: &EnvSource) -> StatementLockPolicy {
    let mut warnings = Vec::new();
    let settings = MigrationLockSettings::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    StatementLockPolicy {
        lock_timeout: settings.lock_timeout_ms.map(Duration::from_millis),
        retry_for: Duration::from_millis(settings.retry_for_ms),
        ..StatementLockPolicy::default()
    }
}

async fn plan_with_bridge(
    pool: &PgPool,
    baseline: &Baseline,
    migrations: &[SqlMigration],
) -> Result<SchemaMigrationPlan, PgError> {
    let mut conn = pool.acquire().await?;
    let state = inspect_database(&mut conn).await?;
    let pending_bridge = pending_bridge_migrations(&state, baseline);
    if pending_bridge.is_empty() {
        drop(conn);
        return plan_schema_migrations(pool, baseline, migrations).await;
    }
    let mut seen = BTreeSet::new();
    let mut last = i64::MIN;
    for migration in migrations {
        if !seen.insert(migration.name.as_str()) || migration.timestamp < last {
            return Err(PgError::InvalidMigrationList(format!(
                "{} is named twice or out of timestamp order",
                migration.name
            )));
        }
        last = migration.timestamp;
        let violations = validate_online_ddl(&migration.sql);
        if !violations.is_empty() {
            return Err(PgError::OnlineDdlViolation {
                migration: migration.name.clone(),
                violations,
            });
        }
    }
    let (step, bridges) = decide_with_bridge(&state, baseline)?;
    let applied = applied_rust_migrations(&mut conn).await?;
    let pending: Vec<String> = bridges
        .into_iter()
        .map(|bridge| bridge.name.to_string())
        .chain(
            migrations
                .iter()
                .filter(|migration| !applied.contains(&migration.name))
                .map(|migration| migration.name.clone()),
        )
        .collect();
    Ok(SchemaMigrationPlan {
        baseline: step,
        pending,
    })
}

fn describe_pending_names(count: usize, names: &[String]) -> String {
    let shown = &names[..names.len().min(WAIT_MIGRATIONS_NAMED)];
    match count.saturating_sub(shown.len()) {
        0 => shown.join(", "),
        more => format!("{} (and {more} more)", shown.join(", ")),
    }
}

/// What the database still lacks of this release's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SchemaPending {
    /// All of it: why.
    Schema(String),
    /// Schema migrations: how many, and the names that are known of them.
    Migrations { count: usize, names: Vec<String> },
    /// Something else, or it could not be read: what.
    Other(String),
}

impl SchemaPending {
    fn reason(&self) -> String {
        match self {
            Self::Schema(why) | Self::Other(why) => why.clone(),
            Self::Migrations { count, names } => {
                let names = describe_pending_names(*count, names);
                format!("{count} schema migration(s) pending: {names}")
            }
        }
    }

    /// What `/status/ready` says of the wait. Anybody may read that: what PostgreSQL answered to a
    /// schema that could not be read is in the log only.
    fn note_on(&self, wait: &mut MigrationWait) {
        match self {
            Self::Schema(why) => wait.note(
                "the database schema to be created".to_string(),
                why.clone(),
                None,
            ),
            Self::Migrations { count, names } => {
                let migrations = if *count == 1 {
                    "migration"
                } else {
                    "migrations"
                };
                wait.note(
                    format!("{count} schema {migrations} to be applied"),
                    describe_pending_names(*count, names),
                    Some((*count, names.clone())),
                );
            }
            Self::Other(_) => wait.note(
                "the database schema".to_string(),
                "this process cannot start on it yet, and its log says why".to_string(),
                None,
            ),
        }
    }

    /// The first line of the wait, in the words of Node's `SchemaMigrationWait`:
    /// diagnose.sh (`SCHEMA_WAIT_WORDS`) quotes it, and the two below, for a
    /// rollout that has stalled.
    fn waiting_line(&self, timeout: Duration) -> String {
        let waits_for = match self {
            Self::Schema(why) => {
                format!("the database schema to be created before starting: {why}")
            }
            Self::Migrations { count, names } => {
                let names = describe_pending_names(*count, names);
                format!("{count} schema migration(s) to be applied before starting: {names}")
            }
            Self::Other(what) => format!("the database schema before starting: {what}"),
        };
        format!(
            "Waiting for {waits_for}. This process does not apply the schema migrations itself \
             (RUN_DATABASE_MIGRATIONS_ON_BOOT=false; in the Helm chart the migrate Job does), and its code needs them. \
             Waiting up to {} s (DATABASE_MIGRATION_WAIT_TIMEOUT_MS).",
            timeout.as_secs()
        )
    }

    fn still_waiting_line(&self, waited: Duration) -> String {
        let waits_for = match self {
            Self::Schema(why) => format!("the database schema to be created: {why}"),
            Self::Migrations { count, names } => {
                let names = describe_pending_names(*count, names);
                format!("{count} schema migration(s): {names}")
            }
            Self::Other(what) => format!("the database schema: {what}"),
        };
        format!(
            "Still waiting, after {} s, for {waits_for}.",
            waited.as_secs()
        )
    }

    fn gave_up_line(&self, waited: Duration) -> String {
        let waited_for = match self {
            Self::Migrations { count, names } => {
                let names = describe_pending_names(*count, names);
                format!("{count} schema migration(s) to be applied: {names}")
            }
            Self::Schema(why) | Self::Other(why) => {
                format!("the schema migrations to be applied: {why}")
            }
        };
        format!(
            "Gave up after {} s waiting for {waited_for}. \
             This process does not apply schema migrations (RUN_DATABASE_MIGRATIONS_ON_BOOT=false), \
             and it does not start on a schema older than its code. Whatever applies them - in the \
             Helm chart, the migrate Job - has not finished: check its log. \
             DATABASE_MIGRATION_WAIT_TIMEOUT_MS sets how long this waits (0: start without waiting).",
            waited.as_secs()
        )
    }
}

async fn check_schema_readiness_once(
    pool: &PgPool,
    baseline: &Baseline,
    rust_migrations: &[SqlMigration],
) -> Result<(), SchemaPending> {
    let unread = |err: PgError| SchemaPending::Other(say(err));
    let mut conn = pool
        .acquire()
        .await
        .map_err(|err| SchemaPending::Other(format!("could not connect to PostgreSQL: {err}")))?;
    let state = inspect_database(&mut conn).await.map_err(unread)?;
    match &state {
        DatabaseState::Empty => {
            return Err(SchemaPending::Schema(
                "database is empty (schema baseline has not been applied yet)".to_string(),
            ));
        }
        DatabaseState::Interrupted { next_statement, .. } => {
            return Err(SchemaPending::Schema(format!(
                "schema baseline application is still in progress (at statement {next_statement})"
            )));
        }
        DatabaseState::Foreign { relations } => {
            return Err(SchemaPending::Other(format!(
                "database is not a OneUptime database (tables: {relations:?})"
            )));
        }
        DatabaseState::Migrated { .. } => {}
    }
    match decide(&state, baseline) {
        Ok(BaselineStep::AlreadyApplied { .. }) => {}
        Ok(BaselineStep::Apply { .. }) => {
            return Err(SchemaPending::Schema(
                "schema baseline has not been applied yet".to_string(),
            ));
        }
        Err(PgError::BehindBaseline {
            missing,
            first_missing,
        }) => {
            // The migrate Job applies these one by one, when it can bring this database there.
            let bridges = pending_bridge_migrations(&state, baseline);
            let names = if bridges.len() == missing {
                bridges
                    .iter()
                    .map(|bridge| bridge.name.to_string())
                    .collect()
            } else {
                vec![first_missing]
            };
            return Err(SchemaPending::Migrations {
                count: missing,
                names,
            });
        }
        Err(PgError::DataMigrationsBehind { missing }) => {
            return Err(SchemaPending::Other(format!(
                "{} baseline data migration(s) pending, first {}",
                missing.len(),
                missing.first().map_or("unknown", String::as_str)
            )));
        }
        Err(err) => return Err(unread(err)),
    }
    if !rust_migrations.is_empty() {
        let applied = applied_rust_migrations(&mut conn).await.map_err(unread)?;
        let names: Vec<String> = rust_migrations
            .iter()
            .filter(|migration| !applied.contains(&migration.name))
            .map(|migration| migration.name.clone())
            .collect();
        if !names.is_empty() {
            return Err(SchemaPending::Migrations {
                count: names.len(),
                names,
            });
        }
    }
    Ok(())
}

/// Waits until PostgreSQL has reached this release's schema baseline and
/// `rust_schema_migrations()` (for non-migrating pods with
/// `RUN_DATABASE_MIGRATIONS_ON_BOOT=false`), bounded by
/// `DATABASE_MIGRATION_WAIT_TIMEOUT_MS` (`#14395`).
pub(crate) async fn wait_for_schema_readiness(
    env: &EnvSource,
    shutdown: ShutdownSignal,
) -> Result<String, SchemaWaitError> {
    let config = DatastoreConfig::from_env(env);
    let timeout = database_migration_wait_timeout(env);
    let baseline =
        Baseline::embedded().map_err(|err| SchemaWaitError::TimedOut(err.to_string()))?;
    let migrations = rust_schema_migrations();
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(
            config.postgres.connect_timeout_ms.clamp(1_000, 10_000),
        ))
        .connect_lazy_with(postgres_options(&config.postgres));
    follow_password_file(env, vec![pool.clone()], PasswordFileNews::log);
    let outcome = wait_for_schema_readiness_with(
        &pool,
        baseline,
        &migrations,
        SchemaWaitPolicy {
            timeout,
            poll_interval: SCHEMA_WAIT_POLL_INTERVAL,
            log_interval: SCHEMA_WAIT_LOG_INTERVAL,
        },
        shutdown,
    )
    .await;
    pool.close().await;
    outcome
}

/// [`wait_for_schema_readiness`] with caller-supplied pool, migrations, and timings.
pub(crate) async fn wait_for_schema_readiness_with(
    pool: &PgPool,
    baseline: &Baseline,
    rust_migrations: &[SqlMigration],
    policy: SchemaWaitPolicy,
    shutdown: ShutdownSignal,
) -> Result<String, SchemaWaitError> {
    if policy.timeout.is_zero() {
        return match check_schema_readiness_once(pool, baseline, rust_migrations).await {
            Ok(()) => Ok("database schema is current".to_string()),
            Err(pending) => {
                let reason = pending.reason();
                tracing::warn!(
                    operator_notice = true,
                    "{reason}. DATABASE_MIGRATION_WAIT_TIMEOUT_MS is 0, so this process starts anyway, on the schema it found; what needs a missing migration fails until it is applied."
                );
                Ok(format!(
                    "skipped schema migration wait (DATABASE_MIGRATION_WAIT_TIMEOUT_MS=0): {reason}"
                ))
            }
        };
    }

    let started = tokio::time::Instant::now();
    let mut noted = MigrationWait::begin();
    let mut logged_at: Option<tokio::time::Instant> = None;
    let poll = policy.poll_interval.max(Duration::from_millis(10));

    loop {
        match check_schema_readiness_once(pool, baseline, rust_migrations).await {
            Ok(()) => {
                if logged_at.is_some() {
                    tracing::info!(
                        operator_notice = true,
                        waited_s = started.elapsed().as_secs(),
                        "The schema migrations this code needs are applied."
                    );
                }
                return Ok("database schema is current".to_string());
            }
            Err(pending) => {
                pending.note_on(&mut noted);
                let waited = started.elapsed();
                if waited >= policy.timeout {
                    let message = pending.gave_up_line(waited);
                    tracing::error!("{message}");
                    return Err(SchemaWaitError::TimedOut(message));
                }
                if logged_at.is_none_or(|at| at.elapsed() >= policy.log_interval) {
                    let line = match logged_at {
                        None => pending.waiting_line(policy.timeout),
                        Some(_) => pending.still_waiting_line(waited),
                    };
                    // Said at every LOG_LEVEL but OFF, as a migration's own lines are.
                    tracing::info!(operator_notice = true, "{line}");
                    logged_at = Some(tokio::time::Instant::now());
                }
                let sleep_for = poll.min(policy.timeout.saturating_sub(waited));
                tokio::select! {
                    () = tokio::time::sleep(sleep_for) => {}
                    () = shutdown.clone().wait() => return Err(SchemaWaitError::Cancelled),
                }
            }
        }
    }
}

/// Checks `ENCRYPTION_SECRET` against `InstanceEncryptionKeyCheck` during
/// server boot (including on non-migrating Helm pods where `oneuptime migrate`
/// does not run, `#14395`).
pub(crate) async fn check_encryption_key_at_boot(
    env: &EnvSource,
) -> Result<String, KeyCheckBootError> {
    let config = DatastoreConfig::from_env(env);
    let setup = SetupConfig::from_env(env);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(
            config.postgres.connect_timeout_ms.max(1),
        ))
        .connect_with(postgres_options(&config.postgres))
        .await
        .map_err(|err| {
            KeyCheckBootError::Transient(format!(
                "could not connect to PostgreSQL to verify ENCRYPTION_SECRET: {err}"
            ))
        })?;
    let outcome = check_at_boot(&pool, &setup.encryption, setup.install_kind, false).await;
    pool.close().await;
    match outcome {
        Ok(report) => Ok(format!(
            "ENCRYPTION_SECRET verified ({:?})",
            report.result.verdict
        )),
        Err(message) => Err(KeyCheckBootError::Mismatch(message)),
    }
}

/// The startup migrations at the start of a process that runs the workers
/// but not the migrations (`RUN_DATABASE_MIGRATIONS_ON_BOOT=false`: the
/// chart's app and worker pods, the scale overlay's workers), as Node's
/// `WorkersFeatureSet.init` ran them at every start of every process with the
/// workers, a migrate job or not: they apply the settings they read (the
/// global LLM provider, the bundled global Runner, the first admin) and, on a
/// server with no account yet, write the link that creates the first one.
/// Under the advisory lock `oneuptime migrate` takes for them, waiting as
/// long as it waits, so replicas run them one at a time and each finds the
/// work done. A migration that fails is recorded for OneUptime Health, and the
/// others still run; what it did, as JSON.
pub(crate) async fn run_startup_migrations_at_boot(env: &EnvSource) -> Result<String, String> {
    let config = DatastoreConfig::from_env(env);
    let setup = SetupConfig::from_env(env);
    let version = env.app_version();
    // The lock's own connection, and one for the migrations.
    let pool = migration_pool(env, &config.postgres, 2)
        .await
        .map_err(|err| {
            format!("could not connect to PostgreSQL to run the startup migrations: {err}")
        })?;
    follow_password_file(env, vec![pool.clone()], PasswordFileNews::log);
    let report = match connect_valkey(env, true).await {
        Ok(valkey) => {
            let election = valkey.map(Arc::new).map(lock_while_away_too);
            let setup_token = known_setup_token(&pool, env, &setup, true).await;
            let report = run_startup_migrations(
                &pool,
                &StartupStep {
                    config: &setup,
                    version: &version,
                    lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
                    election: election.as_ref().map(|lock| lock as &dyn DistributedLock),
                    setup_token: setup_token.as_deref(),
                },
            )
            .await;
            Ok(json!({ "startupMigrations": report }).to_string())
        }
        Err(err) => Err(err),
    };
    pool.close().await;
    report
}

/// The server's setup token, when this process knows it (Node's
/// `FirstAdminSetupToken.isKnown`), and only while the server has no
/// account: the one time the link that holds it is written. From the
/// environment (ONEUPTIME_SETUP_TOKEN, or ENCRYPTION_SECRET when it is the
/// operator's own), or else, in the server (`in_server`), from the
/// installation's own key, which the server's sign-up takes it by;
/// `oneuptime migrate` loads no such key, and does not know the token then.
async fn known_setup_token(
    pool: &PgPool,
    env: &EnvSource,
    setup: &SetupConfig,
    in_server: bool,
) -> Option<String> {
    if setup.first_admin.billing_enabled {
        return None;
    }
    // The first admin's startup migration reads it again, and says what fails.
    if !matches!(
        ou_setup::first_admin::is_awaiting_first_account(pool).await,
        Ok(true)
    ) {
        return None;
    }
    if let Some(token) = ou_app::identity::setup_token_from_env(env) {
        return Some(token);
    }
    if !in_server {
        return None;
    }
    match ou_app::keys::token_signing_key(pool, env).await {
        Ok(key) => Some(ou_app::identity::setup_token(env, &key)),
        Err(err) => {
            tracing::warn!("The link that creates the first account cannot be written: {err}");
            None
        }
    }
}

/// `valkey`'s lock, taken in this process alone while Valkey is away, as a server takes those it
/// cannot wait with.
fn lock_while_away_too(valkey: Arc<ValkeyCacheBackend>) -> LockWhileAwayToo {
    LockWhileAwayToo::new(valkey, Arc::new(LocalCacheBackend::new(16)))
}

/// The Valkey the server's sign-ups take their locks on (`REDIS_*` or
/// `VALKEY_*`), as Migrate.ts connects to it; none when the server has
/// none set, as then no sign-up runs meanwhile. The migrations a server
/// runs (`in_server`) go on without one that is away.
async fn connect_valkey(
    env: &EnvSource,
    in_server: bool,
) -> Result<Option<ValkeyCacheBackend>, String> {
    match CacheMode::from_env(env).map_err(say)? {
        CacheMode::Valkey { url, tls } => {
            // The server says what is wrong with these settings.
            let timeouts = ValkeyTimeouts::from_env(env, &mut Vec::new());
            let connected = if in_server {
                ValkeyCacheBackend::connect_or_go_on(&url, &tls, timeouts, VALKEY_HAS).await
            } else {
                ValkeyCacheBackend::connect_with(&url, &tls, timeouts).await
            };
            connected.map(Some).map_err(|err| {
                format!("could not connect to Valkey (REDIS_HOST, REDIS_PORT): {err}")
            })
        }
        CacheMode::InProcess { .. } => Ok(None),
    }
}

/// Warns when ClickHouse's distributed DDL queue still holds tasks after
/// the schema, as `warnOnUnfinishedDistributedDdl` does: advisory, never
/// failing.
async fn warn_on_unfinished_distributed_ddl(clickhouse: &ClickHouseClient) {
    let rows = clickhouse
        .query_json_rows::<Value>(UNFINISHED_DISTRIBUTED_DDL)
        .await;
    match rows.as_deref().map(unfinished_distributed_ddl) {
        Ok(Some(warning)) => tracing::warn!("{warning}"),
        Ok(None) => tracing::debug!(
            "Distributed DDL queue fully drained — schema DDL confirmed on every host."
        ),
        Err(_) => tracing::debug!(
            "Could not read system.distributed_ddl_queue for the post-migration convergence check."
        ),
    }
}

/// What the Node release warns of the unfinished tasks `rows`, if any.
fn unfinished_distributed_ddl(rows: &[Value]) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let distinct = |column: &str| -> BTreeSet<&str> {
        rows.iter()
            .filter_map(|row| row.get(column)?.as_str())
            .collect()
    };
    let hosts = distinct("host");
    Some(format!(
        "ClickHouse distributed DDL queue still has {} unfinished task(s) across {} host(s) ({}) after schema sync. The queued DDL will keep executing in the background; until it drains, some hosts may lag the new schema. If this count does not go down, the DDL queue is wedged — see HelmChart/Docs/Clickhouse.md (\"Distributed DDL task ... is not finished on N of M hosts\") for diagnosis and remediation.",
        distinct("entry").len(),
        hosts.len(),
        hosts.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

/// `ONEUPTIME_ALLOW_MAJOR_SKIP`, as the Node release reads it.
pub(crate) fn is_major_skip_allowed(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("true" | "1" | "yes")
    )
}

/// Whether this runs in a Kubernetes pod, as Node's `isRunningInKubernetes`
/// reads it: the chart's POD_NAME, or the API server's address every pod
/// is handed.
pub(crate) fn is_running_in_kubernetes(env: &EnvSource) -> bool {
    ["POD_NAME", "KUBERNETES_SERVICE_HOST"]
        .iter()
        .any(|key| env.get_non_empty(key).is_some())
}

/// Refuses an upgrade from `migrated` to `target` that skips a major
/// version, unless allowed; a warning for one that takes the next major.
/// What it says to run is the Helm chart's in a Kubernetes pod
/// (`on_kubernetes`), and npm run upgrade's anywhere else, in the words of
/// Node's `MigratedVersion.checkMajorVersionJump`.
pub(crate) fn check_major_version_jump(
    migrated: Option<&str>,
    target: &str,
    allowed: bool,
    on_kubernetes: bool,
) -> Result<Option<String>, String> {
    let (Some([from, ..]), Some([to, ..])) = (
        parse_version_parts(migrated),
        parse_version_parts(Some(target)),
    ) else {
        return Ok(None);
    };
    let migrated = migrated.unwrap_or_default();
    if to <= from {
        return Ok(None);
    }
    if to - from == 1 {
        return Ok(Some(format!(
            "Upgrading to a new major version ({migrated} -> {target}). Its notes say what it asks of you: {UPGRADING_DOCS_URL}"
        )));
    }
    let majors: Vec<u64> = (from + 1..=to).collect();
    let named = |majors: &[u64]| {
        majors
            .iter()
            .map(|major| format!("v{major}"))
            .collect::<Vec<_>>()
    };
    let chain = named(&[from])
        .into_iter()
        .chain(named(&majors))
        .collect::<Vec<_>>()
        .join(" -> ");
    if allowed {
        let setting = if on_kubernetes {
            "migrate.allowMajorSkip / "
        } else {
            ""
        };
        return Ok(Some(format!(
            "Skipping multiple major versions ({migrated} -> {target}: {chain}) because {setting}ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first."
        )));
    }
    let steps = named(&majors).join(", ");
    // On Docker Compose, npm run upgrade takes a release by its major
    // version: ONEUPTIME_UPDATE_TO=17 is 17's newest (#13238).
    let (in_order, override_it) = if on_kubernetes {
        (
            "with helm upgrade --version, and let its migrate Job finish between steps".to_string(),
            "set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup.",
        )
    } else {
        let upgrades = majors
            .iter()
            .map(|major| format!("ONEUPTIME_UPDATE_TO={major} npm run upgrade"))
            .collect::<Vec<_>>();
        (
            format!("with {}", upgrades.join(", then ")),
            "with a verified database backup, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.",
        )
    };
    Err(format!(
        "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime {migrated}, and this is {target}. Upgrade one major version at a time ({chain}) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order ({steps}) {in_order}. Nothing was migrated. See {UPGRADING_DOCS_URL}. To override this safety check anyway, {override_it}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations_at_start;
    use ou_config::{ClickHouseTls, PostgresTls};
    use ou_db_ch::tls::testing::TestTls;
    use ou_db_pg::migration_status::awaited_migrations;
    use ou_db_pg::testing::outcome_over_tls;
    use ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE;
    use ou_http_kit::testing::{run_again, TestCa};
    use ou_setup::change_event::{instance_change_names, migrations_ran_summary};
    use ou_setup::data_migrations::REPAIRS;
    use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
    use ou_tls::testing::{
        postgres_over_tls, Certificate, Speaks, TestError, Wanted, NO_USER_IS_LET_IN,
    };
    use sqlx::postgres::PgSslMode;
    use std::ffi::OsString;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DRY: MigrateOptions = MigrateOptions {
        dry_run: true,
        allow_major_skip: false,
        in_server: false,
    };

    const WET: MigrateOptions = MigrateOptions {
        dry_run: false,
        allow_major_skip: false,
        in_server: false,
    };

    #[test]
    fn the_major_skip_setting_is_read_as_update_js_reads_it() {
        assert!(is_major_skip_allowed(Some("true")));
        assert!(is_major_skip_allowed(Some(" YES ")));
        assert!(is_major_skip_allowed(Some("1")));
        assert!(!is_major_skip_allowed(Some("false")));
        assert!(!is_major_skip_allowed(Some("")));
        assert!(!is_major_skip_allowed(None));
    }

    #[test]
    fn upgrades_take_one_major_version_at_a_time() -> Result<(), String> {
        for on_kubernetes in [false, true] {
            // Nothing to compare: a new database, or an image without a version.
            assert_eq!(
                check_major_version_jump(None, "18.8.0", false, on_kubernetes)?,
                None
            );
            assert_eq!(
                check_major_version_jump(Some("18.1.0"), "unknown", false, on_kubernetes)?,
                None
            );
            // The same major, or a downgrade.
            assert_eq!(
                check_major_version_jump(Some("18.1.0"), "18.8.0", false, on_kubernetes)?,
                None
            );
            assert_eq!(
                check_major_version_jump(Some("19.0.0"), "18.8.0", false, on_kubernetes)?,
                None
            );
            // The next major: a warning, in Node's words.
            assert_eq!(
                check_major_version_jump(Some("17.4.0"), "18.8.0", false, on_kubernetes)?.as_deref(),
                Some("Upgrading to a new major version (17.4.0 -> 18.8.0). Its notes say what it asks of you: https://oneuptime.com/docs/installation/upgrading")
            );
        }
        Ok(())
    }

    #[test]
    fn a_skipped_major_version_is_refused_with_what_each_install_runs() -> Result<(), String> {
        // What Node's MigratedVersion.checkMajorVersionJump says (its own
        // code, run with Node's type stripping), on Docker Compose and in
        // a Kubernetes pod.
        let compose = "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.8.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with ONEUPTIME_UPDATE_TO=17 npm run upgrade, then ONEUPTIME_UPDATE_TO=18 npm run upgrade. Nothing was migrated. See https://oneuptime.com/docs/installation/upgrading. To override this safety check anyway, with a verified database backup, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.";
        let kubernetes = "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.8.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with helm upgrade --version, and let its migrate Job finish between steps. Nothing was migrated. See https://oneuptime.com/docs/installation/upgrading. To override this safety check anyway, set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup.";
        assert_eq!(
            check_major_version_jump(Some("16.2.0"), "18.8.0", false, false),
            Err(compose.to_string())
        );
        assert_eq!(
            check_major_version_jump(Some("16.2.0"), "18.8.0", false, true),
            Err(kubernetes.to_string())
        );
        assert_eq!(
            check_major_version_jump(Some("v15.0.1"), "enterprise-18.0.0", false, false),
            Err("Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime v15.0.1, and this is enterprise-18.0.0. Upgrade one major version at a time (v15 -> v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v16, v17, v18) with ONEUPTIME_UPDATE_TO=16 npm run upgrade, then ONEUPTIME_UPDATE_TO=17 npm run upgrade, then ONEUPTIME_UPDATE_TO=18 npm run upgrade. Nothing was migrated. See https://oneuptime.com/docs/installation/upgrading. To override this safety check anyway, with a verified database backup, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.".to_string())
        );
        assert_eq!(
            check_major_version_jump(Some("v15.0.1"), "enterprise-18.0.0", false, true),
            Err("Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime v15.0.1, and this is enterprise-18.0.0. Upgrade one major version at a time (v15 -> v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v16, v17, v18) with helm upgrade --version, and let its migrate Job finish between steps. Nothing was migrated. See https://oneuptime.com/docs/installation/upgrading. To override this safety check anyway, set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup.".to_string())
        );
        // Allowed: a warning, which names the chart's setting in a pod.
        assert_eq!(
            check_major_version_jump(Some("16.2.0"), "18.8.0", true, false)?.as_deref(),
            Some("Skipping multiple major versions (16.2.0 -> 18.8.0: v16 -> v17 -> v18) because ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.")
        );
        assert_eq!(
            check_major_version_jump(Some("16.2.0"), "18.8.0", true, true)?.as_deref(),
            Some("Skipping multiple major versions (16.2.0 -> 18.8.0: v16 -> v17 -> v18) because migrate.allowMajorSkip / ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.")
        );
        Ok(())
    }

    #[test]
    fn a_kubernetes_pod_is_known_as_node_knows_it() {
        // Node's isRunningInKubernetes, run on the same environments.
        let cases: [(&[(&str, &str)], bool); 6] = [
            (&[], false),
            (&[("POD_NAME", "app-0")], true),
            (&[("KUBERNETES_SERVICE_HOST", "10.0.0.1")], true),
            (&[("POD_NAME", "  ")], false),
            (&[("KUBERNETES_SERVICE_HOST", " \t")], false),
            (
                &[("POD_NAME", ""), ("KUBERNETES_SERVICE_HOST", " x ")],
                true,
            ),
        ];
        for (pairs, on_kubernetes) in cases {
            let env = EnvSource::from_pairs(pairs.iter().copied());
            assert_eq!(is_running_in_kubernetes(&env), on_kubernetes, "{pairs:?}");
        }
    }

    fn settings(tls: Option<PostgresTls>) -> PostgresSettings {
        PostgresSettings {
            host: "db.internal".into(),
            port: 6543,
            username: "oneuptime".into(),
            password: "secret".into(),
            database: "records".into(),
            tls,
            connect_timeout_ms: 5000,
        }
    }

    #[test]
    fn postgres_options_follow_the_settings() {
        let plain = postgres_options(&settings(None));
        assert_eq!(plain.get_host(), "db.internal");
        assert_eq!(plain.get_port(), 6543);
        assert_eq!(plain.get_username(), "oneuptime");
        assert_eq!(plain.get_database(), Some("records"));
        assert!(matches!(plain.get_ssl_mode(), PgSslMode::Disable));
        assert_eq!(plain.get_application_name(), Some("oneuptime-migrate"));

        let checked = postgres_options(&settings(Some(PostgresTls {
            ca_pem: Some("CA".into()),
            cert_pem: Some("CERT".into()),
            key_pem: Some("KEY".into()),
            verify: true,
        })));
        assert!(matches!(checked.get_ssl_mode(), PgSslMode::VerifyFull));
        let unchecked = postgres_options(&settings(Some(PostgresTls {
            ca_pem: None,
            cert_pem: None,
            key_pem: None,
            verify: false,
        })));
        assert!(matches!(unchecked.get_ssl_mode(), PgSslMode::Require));
    }

    /// Set in the child: the port of a PostgreSQL that shows a certificate signed by the CA of the
    /// file NODE_EXTRA_CA_CERTS names.
    const CHILD_PORT: &str = "OU_MIGRATE_POSTGRES_ROOTS_CHILD_PORT";

    /// Without DATABASE_SSL_CA, PostgreSQL's TLS trusts the certificates of the file
    /// NODE_EXTRA_CA_CERTS names beside the public CAs, as Node's did; with it, that CA alone. A
    /// process reads the file once, so a child connects.
    #[tokio::test]
    async fn postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names(
    ) -> Result<(), TestError> {
        if let Some(port) = std::env::var_os(CHILD_PORT) {
            let port = port.into_string().map_err(|_| "not text")?.parse()?;
            let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
            for (ca_pem, outcome) in [
                (None, NO_USER_IS_LET_IN),
                (Some(other.pem()?), "unable to verify the first certificate"),
            ] {
                let tls = PostgresTls {
                    ca_pem,
                    cert_pem: None,
                    key_pem: None,
                    verify: true,
                };
                let settings = PostgresSettings {
                    host: "127.0.0.1".into(),
                    port,
                    ..settings(Some(tls))
                };
                let came = outcome_over_tls(&postgres_options(&settings)).await?;
                assert_eq!(came, outcome);
            }
            return Ok(());
        }
        let ca = Certificate::self_signed(Wanted::authority("Internal PostgreSQL Root"))?;
        let server = postgres_over_tls(Speaks::Tls13, &ca.sign(Wanted::default())?, None).await?;
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(ca.pem()?.as_bytes())?;
        file.flush()?;
        let set = [
            (CHILD_PORT, OsString::from(server.port().to_string())),
            ("NODE_EXTRA_CA_CERTS", OsString::from(file.path())),
        ];
        run_again("migrate::tests::postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names", &set, &[]).await?;
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_clients_take_the_settings(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut settings = ClickHouseSettings {
            url: "http://ch.internal:8123".into(),
            username: "writer".into(),
            password: "t0ken".into(),
            database: "telemetry".into(),
            cluster: "oneuptime".into(),
            sharding_key: None,
            tls: None,
        };
        assert_eq!(clickhouse_client(&settings)?.database(), "telemetry");

        let tls = TestTls::generate()?;
        settings.tls = Some(ClickHouseTls {
            ca_pem: tls.ca_pem.clone(),
            client_pem: Some((tls.client_cert_pem.clone(), tls.client_key_pem.clone())),
        });
        let url = tls.serve_once(true).await?;
        settings.url = url;
        clickhouse_client(&settings)?.ping().await?;

        settings.tls = Some(ClickHouseTls {
            ca_pem: "not a certificate".into(),
            client_pem: None,
        });
        let refused = clickhouse_client(&settings).err();
        assert_eq!(
            refused.as_deref(),
            Some("ClickHouse HTTP error: CLICKHOUSE_TLS_CA holds no PEM certificate")
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_postgres_is_named() {
        ou_testkit::trace_everything();
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_CONNECTION_TIMEOUT_MS", "200"),
            // Warned about, and the default used.
            ("CLICKHOUSE_PORT", "not-a-port"),
        ]);
        let refused = run_migrate(&env, DRY).await;
        assert!(refused.is_err_and(|e| e.starts_with(
            "could not connect to PostgreSQL at 127.0.0.1:1 (DATABASE_HOST, DATABASE_PORT)"
        )));
    }

    /// Whether `request` holds its headers and the body they announce.
    fn request_is_whole(request: &[u8]) -> bool {
        let text = String::from_utf8_lossy(request);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            return false;
        };
        let announced = head
            .lines()
            .filter_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|value| value.trim().to_string())
            })
            .find_map(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        body.len() >= announced
    }

    /// A ClickHouse that answers each of `bodies` once, in turn: its URL.
    async fn fake_clickhouse(bodies: Vec<&'static str>) -> std::io::Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            for body in bodies {
                let (mut socket, _) = listener.accept().await?;
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while !request_is_whole(&request) {
                    let read = socket.read(&mut chunk).await?;
                    request.extend_from_slice(&chunk[..read]);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await?;
                socket.shutdown().await?;
            }
            Ok::<(), std::io::Error>(())
        });
        Ok(url)
    }

    #[tokio::test]
    async fn on_cluster_ddl_carries_clickhouse_distributed_ddl_task_timeout_seconds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Unset: nothing sent, and the client's ten minutes.
        assert_eq!(distributed_ddl_task_timeout(&EnvSource::new()), None);
        assert_eq!(migration_request_timeout(None), Duration::from_secs(600));
        let set =
            EnvSource::from_pairs([("CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS", "3600")]);
        assert_eq!(distributed_ddl_task_timeout(&set), Some(3600));
        // At least 30 minutes, and the wait with two to spare.
        assert_eq!(
            migration_request_timeout(Some(3600)),
            Duration::from_secs(3720)
        );
        assert_eq!(
            migration_request_timeout(Some(180)),
            Duration::from_secs(1800)
        );
        assert_eq!(
            migration_request_timeout(Some(-1)),
            Duration::from_secs(1800)
        );
        let bad =
            EnvSource::from_pairs([("CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS", "3m")]);
        assert_eq!(distributed_ddl_task_timeout(&bad), None);

        // A statement sent through the migrations' client carries the setting.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while !request_is_whole(&request) {
                let read = socket.read(&mut chunk).await?;
                request.extend_from_slice(&chunk[..read]);
            }
            let line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{line}",
                line.len()
            );
            socket.write_all(response.as_bytes()).await?;
            socket.shutdown().await?;
            Ok::<(), std::io::Error>(())
        });
        let client = migration_clickhouse_client(&fake_settings(url), Some(3600))?;
        let sent = client
            .execute("CREATE TABLE t ON CLUSTER 'oneuptime' (a UInt8) ENGINE = Memory")
            .await?;
        server.await??;
        assert!(sent.contains("distributed_ddl_task_timeout=3600"), "{sent}");
        // A host that is late does not end the run.
        assert!(
            sent.contains("distributed_ddl_output_mode=null_status_on_timeout"),
            "{sent}"
        );
        Ok(())
    }

    fn fake_settings(url: String) -> ClickHouseSettings {
        ClickHouseSettings {
            url,
            username: "default".into(),
            password: String::new(),
            database: "oneuptime".into(),
            cluster: "oneuptime".into(),
            sharding_key: None,
            tls: None,
        }
    }

    #[tokio::test]
    async fn a_distributed_ddl_queue_that_has_not_drained_is_warned_of(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        ou_testkit::trace_everything();
        assert_eq!(unfinished_distributed_ddl(&[]), None);
        let rows = [
            json!({"entry": "query-0001", "host": "ch-1", "status": "Active"}),
            json!({"entry": "query-0001", "host": "ch-2", "status": "Inactive"}),
            json!({"entry": "query-0002", "host": "ch-1", "status": "Active"}),
        ];
        assert!(unfinished_distributed_ddl(&rows).is_some_and(|warning| warning.starts_with(
            "ClickHouse distributed DDL queue still has 2 unfinished task(s) across 2 host(s) (ch-1, ch-2) after schema sync."
        )));

        let url = fake_clickhouse(vec![
            "{\"entry\":\"query-0001\",\"host\":\"ch-1\",\"status\":\"Active\"}\n",
            "",
        ])
        .await?;
        let clickhouse = clickhouse_client(&fake_settings(url))?;
        // Unfinished, then drained.
        warn_on_unfinished_distributed_ddl(&clickhouse).await;
        warn_on_unfinished_distributed_ddl(&clickhouse).await;
        // Not read: only said in passing.
        let gone = clickhouse_client(&fake_settings("http://127.0.0.1:1".into()))?;
        warn_on_unfinished_distributed_ddl(&gone).await;
        Ok(())
    }

    /// The settings of a test database and a ClickHouse database of the test's own.
    fn test_env(
        pg: &TestPgDatabase,
        ch: &TestClickHouseDatabase,
        extra: &[(&str, &str)],
    ) -> Result<EnvSource, Box<dyn std::error::Error>> {
        let url = url::Url::parse(pg.url())?;
        let clickhouse = url::Url::parse(&ch.server().base_url)?;
        let mut env = EnvSource::from_pairs([
            (
                "DATABASE_HOST",
                url.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            ("DATABASE_PORT", url.port().unwrap_or(5432).to_string()),
            ("DATABASE_USERNAME", url.username().to_string()),
            (
                "DATABASE_PASSWORD",
                url.password().unwrap_or_default().to_string(),
            ),
            ("DATABASE_NAME", pg.name().to_string()),
            (
                "CLICKHOUSE_HOST",
                clickhouse.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "CLICKHOUSE_PORT",
                clickhouse.port().unwrap_or(8123).to_string(),
            ),
            ("CLICKHOUSE_USER", ch.server().username.clone()),
            ("CLICKHOUSE_PASSWORD", ch.server().password.clone()),
            ("CLICKHOUSE_DATABASE", ch.database().to_string()),
        ]);
        for (key, value) in extra {
            env.set(*key, *value);
        }
        Ok(env)
    }

    /// A PostgreSQL database (empty, or one the baseline is applied to) and
    /// a ClickHouse database name, both the test's own; none without the services.
    async fn services(
        migrated: bool,
    ) -> Result<Option<(TestPgDatabase, TestClickHouseDatabase)>, Box<dyn std::error::Error>> {
        let pg = if migrated {
            let pg = ou_db_pg::testing::fresh_database().await?;
            if let Some(pg) = &pg {
                let pool = pg.connect().await?;
                // The migration makes the job queue's tables: an earlier release has none.
                sqlx::query(
                    "DROP TABLE ou_jobs, ou_job_dead_letters, ou_job_list_items, ou_cron_leases, ou_scheduled_job_runs",
                )
                .execute(&pool)
                .await?;
                pool.close().await;
            }
            pg
        } else {
            TestPgDatabase::create_empty().await?
        };
        Ok(pg.zip(TestClickHouseDatabase::reserve()?))
    }

    /// The rows of `table`, as JSON, oldest first.
    async fn rows(pool: &PgPool, table: &str) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT row_to_json(t) FROM public.\"{table}\" t ORDER BY \"createdAt\", \"_id\""
        )))
        .fetch_all(pool)
        .await
    }

    /// The names of the data migrations that ran.
    async fn data_migrations(pool: &PgPool) -> Result<BTreeSet<String>, sqlx::Error> {
        let names: Vec<String> =
            sqlx::query_scalar("SELECT \"name\" FROM public.\"DataMigrations\" WHERE \"executed\"")
                .fetch_all(pool)
                .await?;
        Ok(names.into_iter().collect())
    }

    /// What the outcome of each startup migration in `report` is.
    fn startup_outcomes(report: &Value) -> Vec<Value> {
        report["startupMigrations"]["migrations"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|migration| migration["outcome"].clone())
            .collect()
    }

    /// What the Node release's migrate job wrote, and the settings it ran
    /// with (`Scripts/RustCodegen/GenerateMigrateFixtures.js`).
    fn node_fixture() -> Result<Value, serde_json::Error> {
        serde_json::from_str(include_str!(
            "../../../crates/ou-setup/fixtures/node_migrate.json"
        ))
    }

    /// `rust` against `node`, every column of `node` but those in `skip`,
    /// ciphertexts as what they read with `secret`.
    fn compare(rust: &Value, node: &Value, secret: &str, skip: &[&str]) {
        let read =
            |value: &Value| ou_crypto::decrypt_strict(value.as_str().unwrap_or_default(), secret);
        for (column, expected) in node.as_object().into_iter().flatten() {
            if skip.contains(&column.as_str()) {
                continue;
            }
            let actual = &rust[column.as_str()];
            let encrypted = expected.as_str().unwrap_or_default();
            if encrypted.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
                assert_eq!(read(actual), read(expected), "{column}");
            } else {
                assert_eq!(actual, expected, "{column}");
            }
        }
    }

    /// The columns that differ between any two installations or runs.
    const OWN: [&str; 10] = [
        "_id",
        "createdAt",
        "updatedAt",
        "startedAt",
        "heartbeatAt",
        "finishedAt",
        "syncedAt",
        "occurredAt",
        "hostName",
        "instanceId",
    ];

    /// The settings the Node release's run `run` had, with `version`.
    fn node_env(
        pg: &TestPgDatabase,
        ch: &TestClickHouseDatabase,
        fixture: &Value,
        run: usize,
        version: &str,
        more: &[(&str, &str)],
    ) -> Result<EnvSource, Box<dyn std::error::Error>> {
        let mut env = test_env(pg, ch, more)?;
        env.set("APP_VERSION", version);
        env.set(
            "ENCRYPTION_SECRET",
            fixture["encryptionSecret"].as_str().unwrap_or_default(),
        );
        env.set("HOST", "oneuptime.fixture.example");
        env.set("HTTP_PROTOCOL", "https");
        let settings = fixture["runs"][run]["settings"].as_object();
        for (key, value) in settings.into_iter().flatten() {
            env.set(key.as_str(), value.as_str().unwrap_or_default());
        }
        Ok(env)
    }

    /// The names of this release's own schema migrations, in the order `oneuptime migrate` applies
    /// them after the baseline.
    fn own_migration_names() -> Vec<String> {
        rust_schema_migrations()
            .into_iter()
            .map(|migration| migration.name)
            .collect()
    }

    /// The Node release's change log entry for the schema migrations a new installation ran, with
    /// this release's own after the Node release's: `oneuptime migrate` applies them after the
    /// baseline, and its entry counts and names them as it does the baseline's
    /// (`record_schema_migrations_ran`). Any other entry is the Node release's as it is.
    fn with_this_releases_own_migrations(node_entry: &Value) -> Value {
        let mut entry = node_entry.clone();
        if entry["kind"] != "migrations-ran" {
            return entry;
        }
        let own = own_migration_names();
        let node_count = entry["metadata"]["migrationCount"]
            .as_u64()
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or_default();
        let count = node_count + own.len();
        let named: Vec<String> = entry["metadata"]["migrations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .chain(own)
            .collect();
        let named = instance_change_names(&named);
        entry["summary"] = json!(migrations_ran_summary(&named, count));
        entry["metadata"]["migrations"] = json!(named);
        entry["metadata"]["migrationCount"] = json!(count);
        entry
    }

    /// The database against what the Node release's run `run` left, and this release's own
    /// schema migrations after the Node release's.
    async fn compare_with_node(pool: &PgPool, fixture: &Value, run: usize) -> TestResult {
        let secret = fixture["encryptionSecret"].as_str().unwrap_or_default();
        let node = &fixture["runs"][run]["rows"];
        for (table, rows_of) in [
            ("GlobalConfig", "globalConfig"),
            ("MigrationRun", "migrationRuns"),
            ("InstanceChangeEvent", "instanceChangeEvents"),
            ("ClickhouseSchemaSync", "clickhouseSchemaSyncs"),
            ("InstanceEncryptionKeyCheck", "instanceEncryptionKeyChecks"),
            ("MigrationFailure", "migrationFailures"),
        ] {
            let written = rows(pool, table).await?;
            let mut left = node[rows_of].as_array().cloned().unwrap_or_default();
            if table == "InstanceChangeEvent" {
                left = left.iter().map(with_this_releases_own_migrations).collect();
            }
            // Node's release did not say that OneUptime made these.
            if matches!(table, "InstanceChangeEvent" | "ClickhouseSchemaSync") {
                for row in &mut left {
                    row["createdByActorType"] = json!("System");
                }
            }
            assert_eq!(written.len(), left.len(), "{table} after run {run}");
            for (rust, node) in written.iter().zip(&left) {
                compare(rust, node, secret, &OWN);
            }
        }
        // Deeper in crates/ou-setup: here, that each is there.
        for (table, rows_of) in [
            ("LlmProvider", "llmProviders"),
            ("Runner", "runners"),
            ("User", "users"),
        ] {
            let written = rows(pool, table).await?;
            let left = node[rows_of].as_array().cloned().unwrap_or_default();
            assert_eq!(written.len(), left.len(), "{table} after run {run}");
            for (rust, node) in written.iter().zip(&left) {
                assert_eq!(rust["name"], node["name"], "{table} after run {run}");
            }
        }
        // This server's own repairs are recorded beside the Node release's.
        let mut names = data_migrations(pool).await?;
        for repair in REPAIRS {
            assert!(names.remove(repair), "{repair} after run {run}");
        }
        assert_eq!(names.len(), node["dataMigrationCount"]);
        let node_names = fixture["runs"][0]["rows"]["dataMigrationNames"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<BTreeSet<_>>();
        assert_eq!(names, node_names);
        Ok(())
    }

    #[tokio::test]
    async fn a_new_installation_is_set_up_as_the_node_release_sets_it_up_and_then_left_alone(
    ) -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let (pg, ch) = ou_testkit::or_skip!(services(false).await?);
        let env = node_env(&pg, &ch, &fixture, 0, "18.8.0", &[])?;

        // A dry run looks, and changes nothing.
        let plan: Value = serde_json::from_str(&run_migrate(&env, DRY).await?)?;
        assert_eq!(plan["dryRun"], true);
        assert_eq!(plan["postgres"]["baseline"]["kind"], "apply");
        assert_eq!(plan["clickhouse"]["clusterFound"], true);
        assert_eq!(plan["clickhouse"]["databaseExists"], false);
        assert_eq!(
            plan["clickhouse"]["missing"].as_array().map(Vec::len),
            Some(81)
        );
        assert_eq!(plan["migratedVersion"], Value::Null);
        // A new database has no key written down, and every data migration
        // but the record of this version comes with the baseline.
        assert_eq!(plan["encryptionKeyCheck"], Value::Null);
        // The record of this version is named as the Node release named it.
        let migrated_by = &fixture["runs"][0]["rows"]["dataMigrations"][0]["name"];
        assert_eq!(
            plan["dataMigrations"],
            json!({"migratedBy": migrated_by, "ran": [], "migratedVersionRecorded": false})
        );
        assert_eq!(
            startup_outcomes(&plan),
            [
                json!("create"),
                json!("create"),
                json!("nothing"),
                json!("created")
            ]
        );

        let report: Value = serde_json::from_str(&run_migrate(&env, WET).await?)?;
        assert_eq!(report["postgres"]["baselineApplied"], true);
        assert_eq!(report["clickhouse"]["databaseCreated"], true);
        assert_eq!(
            report["clickhouse"]["created"].as_array().map(Vec::len),
            Some(81)
        );
        assert_eq!(report.get("notYetPorted"), None);
        assert_eq!(report["settingsFromConfiguration"], "with-the-baseline");
        assert_eq!(report["encryptionKeyCheck"]["verdict"], "matches");
        assert_eq!(report["encryptionKeyCheck"]["wroteCheck"], true);
        assert_eq!(
            report["dataMigrations"]["migratedBy"],
            plan["dataMigrations"]["migratedBy"]
        );
        assert_eq!(report["dataMigrations"]["migratedVersionRecorded"], true);
        assert_eq!(startup_outcomes(&report), startup_outcomes(&plan));
        assert_eq!(report["records"]["schemaMigrationsRan"], true);
        assert_eq!(report["records"]["clickhouseSchemaSync"], true);

        // What the run wrote is what the Node release's wrote, run after
        // run: the LLM provider and the Runner's key changed, then both off.
        let pool = pg.connect().await?;
        let runs = rows(&pool, "MigrationRun").await?;
        assert_eq!(runs[0]["_id"], report["records"]["migrationRun"]);
        compare_with_node(&pool, &fixture, 0).await?;
        for run in 1..3 {
            run_migrate(&node_env(&pg, &ch, &fixture, run, "18.8.0", &[])?, WET).await?;
            compare_with_node(&pool, &fixture, run).await?;
        }
        let jobs: bool = sqlx::query_scalar("SELECT to_regclass('public.ou_jobs') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
        assert!(jobs);

        // Again, as every deploy does: nothing to do, and a run of its own.
        let off = node_env(&pg, &ch, &fixture, 2, "18.8.0", &[])?;
        let again: Value = serde_json::from_str(&run_migrate(&off, WET).await?)?;
        assert_eq!(again["postgres"]["existingDatabase"], true);
        assert_eq!(
            again["clickhouse"]["created"].as_array().map(Vec::len),
            Some(0)
        );
        assert_eq!(again["migratedVersion"], "18.8.0");
        assert_eq!(
            again["settingsFromConfiguration"],
            "by-the-data-migration-step"
        );
        assert_eq!(again["encryptionKeyCheck"]["wroteCheck"], false);
        assert_eq!(
            again["dataMigrations"],
            json!({"ran": [], "migratedVersionRecorded": false})
        );
        assert_eq!(
            startup_outcomes(&again),
            [
                json!("none"),
                json!("off"),
                json!("nothing"),
                json!("has-account")
            ]
        );
        assert_eq!(again["records"]["schemaMigrationsRan"], false);
        assert_eq!(rows(&pool, "MigrationRun").await?.len(), 4);
        assert_eq!(rows(&pool, "InstanceChangeEvent").await?.len(), 1);
        assert_eq!(rows(&pool, "ClickhouseSchemaSync").await?.len(), 4);

        // A later major is warned about; one two majors later is refused,
        // and the refusal recorded.
        let next = node_env(&pg, &ch, &fixture, 2, "19.0.0", &[])?;
        let plan: Value = serde_json::from_str(&run_migrate(&next, DRY).await?)?;
        assert!(plan["majorVersionWarning"]
            .as_str()
            .is_some_and(|w| w.contains("18.8.0 -> 19.0.0")));
        assert_eq!(plan["encryptionKeyCheck"]["verdict"], "matches");
        assert_eq!(plan["dataMigrations"]["ran"], json!([]));
        assert_eq!(plan["startupMigrations"], again["startupMigrations"]);
        let skip = node_env(&pg, &ch, &fixture, 2, "20.0.0", &[])?;
        assert!(run_migrate(&skip, WET).await.is_err_and(|e| e
            .starts_with("Refusing to skip multiple major versions")
            && e.ends_with("run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.")));
        // In a pod, it says what the chart's migrate Job runs.
        let in_pod = node_env(
            &pg,
            &ch,
            &fixture,
            2,
            "20.0.0",
            &[("POD_NAME", "migrate-x")],
        )?;
        assert!(run_migrate(&in_pod, WET).await.is_err_and(|e| e.contains(
            "(v19, v20) with helm upgrade --version, and let its migrate Job finish between steps."
        )));
        let refused = rows(&pool, "MigrationRun").await?;
        assert_eq!(refused.len(), 6);
        assert_eq!(refused[4]["status"], "Failed");
        assert_eq!(refused[4]["phase"], "MajorVersionCheck");
        let allowed = node_env(
            &pg,
            &ch,
            &fixture,
            2,
            "20.0.0",
            &[("ONEUPTIME_ALLOW_MAJOR_SKIP", "true")],
        )?;
        // A column of another type does not stop the run, and the Migrations page lists it.
        let clickhouse = ou_db_ch::testing::client_for(&ch)?;
        let change = "ALTER TABLE ChangeEventV1Local MODIFY COLUMN description String DEFAULT ''";
        clickhouse.execute(change).await?;
        let report: Value = serde_json::from_str(&run_migrate(&allowed, WET).await?)?;
        assert_eq!(report["version"], "20.0.0");
        let syncs = rows(&pool, "ClickhouseSchemaSync").await?;
        let last = syncs.last().ok_or("a sync")?;
        assert_eq!(last["status"], "Done");
        assert_eq!(last["issues"].as_array().map(Vec::len), Some(1));
        let issue = &last["issues"][0];
        assert_eq!(issue["kind"], "ColumnType");
        assert_eq!(issue["table"], "ChangeEventV1");
        assert_eq!(issue["column"], "description");
        assert_eq!(issue["expectedType"], "Nullable(String)");
        assert_eq!(issue["actualType"], "String");
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT \"lastMigratedVersion\" FROM public.\"GlobalConfig\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded.as_deref(), Some("20.0.0"));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_configuration_the_node_release_refuses_stops_the_run_until_it_is_fixed() -> TestResult
    {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        // As a database an earlier release made, or a new one made with
        // this configuration, has it: the migration still to run.
        let pool = pg.connect().await?;
        sqlx::query(
            "DELETE FROM public.\"DataMigrations\" WHERE \"name\" = 'UpdateGlobalConfigFromEnv'",
        )
        .execute(&pool)
        .await?;
        sqlx::query("UPDATE public.\"GlobalConfig\" SET \"version\" = 1")
            .execute(&pool)
            .await?;
        let refused = test_env(&pg, &ch, &[("SMTP_HOST", "[nope]:25")])?;
        let failed = run_migrate(&refused, WET).await;
        assert_eq!(
            failed.err().as_deref(),
            Some("Data migration \"UpdateGlobalConfigFromEnv\" failed; halting the migration chain (every migration after it is skipped until this one succeeds). Underlying error: Hostname [nope] is not in valid format.")
        );
        let runs = rows(&pool, "MigrationRun").await?;
        assert_eq!(runs[0]["status"], "Failed");
        assert_eq!(runs[0]["phase"], "DataMigration");
        assert_eq!(
            runs[0]["errorMessage"],
            "Hostname [nope] is not in valid format."
        );
        let failures = rows(&pool, "MigrationFailure").await?;
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["migrationName"], "UpdateGlobalConfigFromEnv");
        assert!(!data_migrations(&pool)
            .await?
            .contains("UpdateGlobalConfigFromEnv"));

        // A dry run says it is still to run, and then this server's own repairs.
        let left = [["UpdateGlobalConfigFromEnv"].as_slice(), &REPAIRS].concat();
        let plan: Value = serde_json::from_str(&run_migrate(&refused, DRY).await?)?;
        assert_eq!(plan["dataMigrations"]["ran"], json!(left));

        // Fixed, it runs.
        let fixed = test_env(&pg, &ch, &[("SMTP_HOST", "smtp.fixture.example")])?;
        let report: Value = serde_json::from_str(&run_migrate(&fixed, WET).await?)?;
        assert_eq!(report["dataMigrations"]["ran"], json!(left));
        let row: (Option<String>, i32) =
            sqlx::query_as("SELECT \"smtpHost\", \"version\" FROM public.\"GlobalConfig\"")
                .fetch_one(&pool)
                .await?;
        assert_eq!(row, (Some("smtp.fixture.example".to_string()), 2));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_key_that_cannot_read_the_database_stops_the_run() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let first = test_env(&pg, &ch, &[("ENCRYPTION_SECRET", "key-one")])?;
        run_migrate(&first, WET).await?;
        let other = test_env(&pg, &ch, &[("ENCRYPTION_SECRET", "key-two")])?;
        for options in [DRY, WET] {
            assert!(run_migrate(&other, options).await.is_err_and(|e| e
                .starts_with("ENCRYPTION_SECRET is not the key this database was encrypted with")));
        }
        let allowed = test_env(
            &pg,
            &ch,
            &[
                ("ENCRYPTION_SECRET", "key-two"),
                ("ALLOW_ENCRYPTION_SECRET_MISMATCH", "true"),
            ],
        )?;
        let report: Value = serde_json::from_str(&run_migrate(&allowed, WET).await?)?;
        assert_eq!(report["encryptionKeyCheck"]["verdict"], "does-not-match");
        Ok(())
    }

    #[tokio::test]
    async fn valkey_is_connected_to_when_the_server_has_one() -> TestResult {
        ou_testkit::trace_everything();
        let valkey = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
        let valkey = url::Url::parse(&valkey)?;
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let host = valkey.host_str().unwrap_or("127.0.0.1").to_string();
        let port = valkey.port().unwrap_or(6379).to_string();
        // No first admin is configured: the election's key is never touched.
        let env = test_env(&pg, &ch, &[("REDIS_HOST", &host), ("REDIS_PORT", &port)])?;
        let report: Value = serde_json::from_str(&run_migrate(&env, WET).await?)?;
        assert_eq!(startup_outcomes(&report)[3], "not-configured");

        let unreachable = test_env(
            &pg,
            &ch,
            &[("REDIS_HOST", "127.0.0.1"), ("REDIS_PORT", "1")],
        )?;
        assert!(run_migrate(&unreachable, WET).await.is_err_and(
            |e| e.starts_with("could not connect to Valkey (REDIS_HOST, REDIS_PORT): ")
        ));
        // A server that starts goes on without it.
        let tables = ReleaseTables::default();
        let started = migrate_at_start(&unreachable, &tables, Duration::from_secs(5)).await;
        assert!(started.is_ok(), "{started:?}");
        assert_eq!(tables.why_missing(), None);
        let unusable = test_env(&pg, &ch, &[("REDIS_HOST", &host), ("REDIS_DB", "300")])?;
        assert!(run_migrate(&unusable, WET)
            .await
            .is_err_and(|e| e.contains("300")));
        Ok(())
    }

    /// #17777: a server that starts brings PostgreSQL to its release while ClickHouse is away, or
    /// has something wrong with it, and `oneuptime migrate` does not. ClickHouse's tables are said
    /// to be missing until a run brings them there.
    #[tokio::test]
    async fn a_server_that_starts_does_not_need_clickhouse() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(false).await?);
        const RELEASE: (&str, &str) = ("APP_VERSION", "18.8.0");
        let away = test_env(&pg, &ch, &[RELEASE, ("CLICKHOUSE_PORT", "1")])?;
        let broken = test_env(
            &pg,
            &ch,
            &[RELEASE, ("CLICKHOUSE_CLUSTER_NAME", "no_such_cluster")],
        )?;
        let tables = ReleaseTables::default();

        let report = migrate_at_start(&away, &tables, Duration::ZERO).await?;
        let report: Value = serde_json::from_str(&report)?;
        assert_eq!(report["postgres"]["baselineApplied"], true);
        assert_eq!(report["clickhouse"], Value::Null);
        assert_eq!(report["dataMigrations"]["migratedVersionRecorded"], false);
        assert_eq!(startup_outcomes(&report).len(), 4);
        let why = tables
            .why_missing()
            .ok_or("the tables are said to be there")?;
        assert_eq!(report["clickhouseWaits"], json!(why));
        assert!(why.starts_with("ClickHouse at http://"), "{why}");
        // The server opens on PostgreSQL as it is now.
        let shutdown = ou_runtime::ShutdownController::new();
        let opens = wait_for_schema_readiness(&away, shutdown.subscribe()).await;
        assert!(opens.is_ok(), "{opens:?}");

        // It answers, and its tables cannot be made.
        assert!(run_migrate(&broken, WET)
            .await
            .is_err_and(|error| error.contains("no_such_cluster")));
        let others = ReleaseTables::default();
        migrate_at_start(&broken, &others, Duration::from_secs(5)).await?;
        let why = others.why_missing();
        assert!(why.is_some_and(|why| why.contains("no_such_cluster")));
        let again = migrations_at_start::runner(broken, tables.clone());
        assert!(again.run().await.is_err());
        assert!(tables.why_missing().is_some());

        // It is there, and nothing is wrong with it.
        let env = test_env(&pg, &ch, &[RELEASE])?;
        let again = migrations_at_start::runner(env, tables.clone());
        let report: Value = serde_json::from_str(&again.run().await?)?;
        assert_eq!(report["clickhouse"]["databaseCreated"], true);
        assert_eq!(report["clickhouseWaits"], Value::Null);
        assert_eq!(report["dataMigrations"]["migratedVersionRecorded"], true);
        assert_eq!(tables.why_missing(), None);
        Ok(())
    }

    /// #17777: one of the data migrations that need ClickHouse fails as a server starts. Those of
    /// PostgreSQL run all the same, and the rest once it no longer fails.
    #[tokio::test]
    async fn a_start_runs_the_data_migrations_that_do_not_need_clickhouse() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let env = test_env(&pg, &ch, &[])?;
        run_migrate(&env, WET).await?;
        let pool = pg.connect().await?;
        for statement in [
            "CREATE FUNCTION ou_test_fail() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'its projections stay'; END $$",
            r#"CREATE TRIGGER ou_test_fail BEFORE INSERT ON public."DataMigrations" FOR EACH ROW
               WHEN (NEW.name = 'DropReplacedHistogramProjections') EXECUTE FUNCTION ou_test_fail()"#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
        sqlx::query(r#"DELETE FROM public."DataMigrations" WHERE "name" = ANY($1)"#)
            .bind(DATA_MIGRATIONS_RUN_BY_THIS_RELEASE)
            .execute(&pool)
            .await?;
        let all: BTreeSet<String> = DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
            .iter()
            .map(|name| name.to_string())
            .collect();

        let tables = ReleaseTables::default();
        let report = migrate_at_start(&env, &tables, Duration::from_secs(5)).await?;
        let report: Value = serde_json::from_str(&report)?;
        let why = tables.why_missing();
        assert!(why.is_some_and(|why| why.contains("its projections stay")));
        let left: BTreeSet<String> =
            serde_json::from_value(report["dataMigrations"]["left"].clone())?;
        assert!(left.contains("DropReplacedHistogramProjections"));
        let mut ran = data_migrations(&pool).await?;
        ran.retain(|name| all.contains(name));
        assert_eq!(ran, &all - &left);
        assert!(run_migrate(&env, WET)
            .await
            .is_err_and(|error| error.contains("its projections stay")));

        sqlx::query(r#"DROP TRIGGER ou_test_fail ON public."DataMigrations""#)
            .execute(&pool)
            .await?;
        migrations_at_start::runner(env, tables.clone())
            .run()
            .await?;
        assert_eq!(tables.why_missing(), None);
        let ran = data_migrations(&pool).await?;
        assert!(all.is_subset(&ran));
        pool.close().await;
        Ok(())
    }

    /// An incident of a monitor that is turned off, whose recovery would have resolved it.
    async fn incident_the_upgrade_resolves(pool: &PgPool) -> Result<String, sqlx::Error> {
        let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "offline",
                        "incidents": [{ "id": "outage", "autoResolveIncident": true }],
                    },
                }],
            } } },
        }] } });
        let incident = sqlx::query_scalar(
            r#"WITH project AS (
                 INSERT INTO "Project" (version, name, slug)
                 VALUES (1, 'Shop', gen_random_uuid()::text) RETURNING "_id"),
               offline AS (
                 INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOfflineState")
                 SELECT 1, "_id", 'Offline', gen_random_uuid()::text, '#ef4444', 2, TRUE FROM project RETURNING "_id"),
               monitor AS (
                 INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId",
                                        "monitorSteps", "disableActiveMonitoring")
                 SELECT 1, project."_id", 'Checkout', gen_random_uuid()::text, 'API', offline."_id", $1, TRUE
                   FROM project, offline RETURNING "_id"),
               investigating AS (
                 INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
                 SELECT 1, "_id", 'Investigating', gen_random_uuid()::text, '#ef4444', 1, TRUE FROM project RETURNING "_id"),
               resolved AS (
                 INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isResolvedState")
                 SELECT 1, "_id", 'Resolved', gen_random_uuid()::text, '#22c55e', 2, TRUE FROM project),
               severity AS (
                 INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                 SELECT 1, "_id", 'Major', gen_random_uuid()::text, '#ef4444', 1 FROM project RETURNING "_id"),
               measurement AS (
                 INSERT INTO "IncidentMeasurement" (version, "projectId", name, key, unit, "metricName",
                                                    "startAnchorType", "endAnchorType", "endIncidentStateRole",
                                                    "endStateOccurrence")
                 SELECT 1, "_id", 'Open for', 'open-for', 'minutes', 'oneuptime.incident.open-for',
                        'Created At', 'State Role Entered', 'Resolved', 'First' FROM project),
               incident AS (
                 INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId",
                                         "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId",
                                         "createdAt")
                 SELECT 1, project."_id", 'Checkout is down', gen_random_uuid()::text, investigating."_id",
                        severity."_id", 'offline', 'outage', now() - interval '10 minutes'
                   FROM project, investigating, severity RETURNING "_id")
               INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               SELECT incident."_id", monitor."_id" FROM incident, monitor RETURNING "incidentId"::text"#,
        )
        .bind(steps)
        .fetch_one(pool)
        .await?;
        sqlx::query(r#"DELETE FROM public."DataMigrations" WHERE "name" = $1"#)
            .bind("ResolveWhatMonitorsTurnedOffWouldHaveResolved")
            .execute(pool)
            .await?;
        Ok(incident)
    }

    /// Whether `incident` is resolved, and the state of its measurement.
    async fn resolved_and_measured(
        pool: &PgPool,
        incident: &str,
    ) -> Result<(bool, String, bool), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT state."isResolvedState", measured.status,
                      measured."endedAt" IS NOT NULL AND measured."valueInSeconds" BETWEEN 600 AND 900
                 FROM "Incident" incident
                 JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
                 JOIN "IncidentMeasurementValue" measured ON measured."incidentId" = incident."_id"
                WHERE incident."_id"::text = $1"#,
        )
        .bind(incident)
        .fetch_one(pool)
        .await
    }

    /// #21017: an incident that an upgrade resolves counts in the project's times as one that a
    /// person resolves does. ClickHouse has its metrics as the migrations end, and a server that
    /// starts while ClickHouse is away writes them later.
    #[tokio::test]
    async fn an_incident_the_upgrade_resolves_has_its_times() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let env = test_env(&pg, &ch, &[])?;
        run_migrate(&env, WET).await?;
        let pool = pg.connect().await?;
        let measured = (true, "Recorded".to_string(), true);

        let incident = incident_the_upgrade_resolves(&pool).await?;
        run_migrate(&env, WET).await?;
        assert_eq!(resolved_and_measured(&pool, &incident).await?, measured);
        let database = ch.database();
        let written = ch
            .server()
            .execute(&format!(
                "SELECT DISTINCT name FROM `{database}`.MutableMetricItem WHERE primaryEntityId = '{incident}'
                    AND name IN ('oneuptime.incident.time-to-resolve', 'oneuptime.incident.open-for') ORDER BY name"
            ))
            .await?;
        let names: Vec<&str> = written.split_whitespace().collect();
        let expected = [
            "oneuptime.incident.open-for",
            "oneuptime.incident.time-to-resolve",
        ];
        assert_eq!(names, expected);

        let incident = incident_the_upgrade_resolves(&pool).await?;
        let away = test_env(&pg, &ch, &[("CLICKHOUSE_PORT", "1")])?;
        migrate_at_start(&away, &ReleaseTables::default(), Duration::ZERO).await?;
        assert_eq!(resolved_and_measured(&pool, &incident).await?, measured);
        let left: String = sqlx::query_scalar(
            r#"SELECT string_agg("payload"::text, ' ') FROM ou_jobs
                WHERE "payload"->>'jobName' = 'Telemetry:WriteRecordMetricsOfStoppedServer'"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(left.contains(&incident), "{left}");
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_database_of_something_else_is_left_alone() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(false).await?);
        let pool = pg.connect().await?;
        sqlx::query("CREATE TABLE public.orders (id bigint)")
            .execute(&pool)
            .await?;
        pool.close().await;
        let env = test_env(&pg, &ch, &[])?;
        for options in [DRY, WET] {
            assert!(run_migrate(&env, options)
                .await
                .is_err_and(|e| e.contains("not a OneUptime database")));
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_backup_an_upgrade_takes_first_stops_this_releases_migrations_when_it_fails(
    ) -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let pool = pg.connect().await?;
        // Backups set up, with a worker whose every backup fails as it is queued.
        for statement in [
            r#"INSERT INTO "BackupSetting" (version, "destinationType") VALUES (1, 'local')"#,
            "CREATE FUNCTION ou_test_fail() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN NEW.status := 'failed'; NEW.error := 'Disk full.'; RETURN NEW; END $$",
            r#"CREATE TRIGGER ou_test_fail BEFORE INSERT ON "BackupRun" FOR EACH ROW EXECUTE FUNCTION ou_test_fail()"#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
        let own = SqlMigration {
            timestamp: 1_900_000_000_001,
            name: "AddOuTestOwn1900000000001".to_string(),
            sql: "CREATE TABLE public.ou_test_own (id integer)".to_string(),
            non_transactional: false,
        };
        let applied = || {
            sqlx::query_scalar::<_, String>("SELECT name::text FROM public.ou_schema_migrations")
                .fetch_all(&pool)
        };
        let env = test_env(&pg, &ch, &[("APP_VERSION", "11.2.0")])?;

        let refused = run_migrate_with(&env, WET, std::slice::from_ref(&own)).await;

        let refusal = "No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Disk full. The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set SKIP_PRE_UPGRADE_BACKUP=true for this one upgrade to migrate without that backup.";
        assert_eq!(refused, Err(refusal.to_string()));
        assert_eq!(applied().await?, Vec::<String>::new());
        let backups = rows(&pool, "BackupRun").await?;
        assert_eq!(
            backups
                .iter()
                .map(|run| run["runnerState"].clone())
                .collect::<Vec<_>>(),
            [json!({"beforeUpgrade": {
                "toVersion": "11.2.0",
                "pendingMigrationCount": 1,
                "firstPendingMigration": own.name,
                "requestedBy": ou_setup::host_name(),
            }})]
        );
        let runs = rows(&pool, "MigrationRun").await?;
        assert_eq!(
            runs.last().map(|run| [
                run["status"].clone(),
                run["phase"].clone(),
                run["errorMessage"].clone()
            ]),
            Some([json!("Failed"), json!("PreUpgradeBackup"), json!(refusal)])
        );

        // SKIP_PRE_UPGRADE_BACKUP=true migrates without it.
        let skipping = test_env(
            &pg,
            &ch,
            &[
                ("APP_VERSION", "11.2.0"),
                ("SKIP_PRE_UPGRADE_BACKUP", "true"),
            ],
        )?;
        run_migrate_with(&skipping, WET, std::slice::from_ref(&own)).await?;
        assert_eq!(applied().await?, std::slice::from_ref(&own.name));
        assert_eq!(rows(&pool, "BackupRun").await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn datastore_problems_stop_the_run_with_their_reason() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);

        // A ClickHouse that does not answer.
        let no_clickhouse = test_env(&pg, &ch, &[("CLICKHOUSE_PORT", "1")])?;
        assert!(run_migrate(&no_clickhouse, DRY)
            .await
            .is_err_and(|e| e.starts_with("ClickHouse at http://")));
        // Settings no ClickHouse name can hold.
        let bad_name = test_env(&pg, &ch, &[("CLICKHOUSE_DATABASE", "a;b")])?;
        assert!(run_migrate(&bad_name, DRY)
            .await
            .is_err_and(|e| e.contains("a;b")));

        // The job queue's tables cannot be made: something else has the name.
        let pool = pg.connect().await?;
        sqlx::query("CREATE VIEW public.ou_jobs AS SELECT 1 AS id")
            .execute(&pool)
            .await?;
        let env = test_env(&pg, &ch, &[])?;
        assert!(run_migrate(&env, WET)
            .await
            .is_err_and(|e| e.starts_with("creating the job queue's tables failed")));
        sqlx::query("DROP VIEW public.ou_jobs")
            .execute(&pool)
            .await?;

        // A ClickHouse without the cluster, once PostgreSQL is done: the
        // sync is recorded as failed.
        let no_cluster = test_env(&pg, &ch, &[("CLICKHOUSE_CLUSTER_NAME", "no_such_cluster")])?;
        assert!(run_migrate(&no_cluster, WET)
            .await
            .is_err_and(|e| e.contains("no cluster named 'no_such_cluster'")));
        let syncs = rows(&pool, "ClickhouseSchemaSync").await?;
        assert_eq!(syncs.len(), 1);
        assert_eq!(syncs[0]["status"], "Failed");
        assert!(syncs[0]["errorMessage"]
            .as_str()
            .is_some_and(|e| e.contains("no_such_cluster")));
        let runs = rows(&pool, "MigrationRun").await?;
        assert_eq!(
            runs.last().map(|run| run["phase"].clone()),
            Some(json!("ClickhouseSchema"))
        );
        pool.close().await;
        Ok(())
    }

    #[test]
    fn database_migration_wait_timeout_parses_env_and_defaults_to_15_minutes() {
        assert_eq!(
            database_migration_wait_timeout(&EnvSource::new()),
            Duration::from_millis(DEFAULT_DATABASE_MIGRATION_WAIT_TIMEOUT_MS)
        );
        assert_eq!(
            database_migration_wait_timeout(&EnvSource::from_pairs([(
                "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
                "0"
            )])),
            Duration::ZERO
        );
        assert_eq!(
            database_migration_wait_timeout(&EnvSource::from_pairs([(
                "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
                "45000"
            )])),
            Duration::from_secs(45)
        );
        assert_eq!(
            database_migration_wait_timeout(&EnvSource::from_pairs([(
                "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
                "not-a-number"
            )])),
            Duration::from_millis(DEFAULT_DATABASE_MIGRATION_WAIT_TIMEOUT_MS)
        );
    }

    #[tokio::test]
    async fn an_18_7_0_database_upgrades_cleanly_through_bridge_migrations() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let pool = pg.connect().await?;

        // Shape the database identically to a released OneUptime 18.7.0 install:
        // roll back the 2 post-18.7.0 TypeORM migrations, remove the deferred
        // background worker `:Swept` data migration marker, and take away what
        // this release's own migrations made (a test database holds it,
        // unrecorded): 18.7.0 had no `GlobalConfig.blockedEmailDomains`, and
        // `DatabaseServerDiscoverySourceAsNode` rewrites rows, of which it has none.
        for stmt in [
            r#"ALTER TABLE public."EnterpriseLicenseActivity" DROP CONSTRAINT IF EXISTS "FK_f05342f8ee8f9746b8ce5cd542d""#,
            r#"ALTER TABLE public."EnterpriseLicenseAccessLink" DROP CONSTRAINT IF EXISTS "FK_09235788742ff0c9c16ea6df72f""#,
            r#"ALTER TABLE public."EnterpriseLicense" DROP COLUMN IF EXISTS "customerNotifiedExpiresAt""#,
            r#"ALTER TABLE public."EnterpriseLicense" DROP COLUMN IF EXISTS "isLicenseEmailPending""#,
            r#"ALTER TABLE public."EnterpriseLicense" DROP COLUMN IF EXISTS "otherContactEmails""#,
            r#"DROP TABLE IF EXISTS public."EnterpriseLicenseActivity""#,
            r#"DROP TABLE IF EXISTS public."EnterpriseLicenseAccessLink""#,
            r#"ALTER TABLE public."IncidentPostmortemDocument" DROP COLUMN IF EXISTS "mentionedByUserIds""#,
            r#"DELETE FROM public.migrations WHERE name IN ('AddPostmortemMentionedByUserIds1809352000000', 'AddEnterpriseLicenseCustomerAccess1809353779000')"#,
            r#"DELETE FROM public."DataMigrations" WHERE name = 'MergeBackExceptionsSplitByFailedLookups:Swept'"#,
            r#"ALTER TABLE public."GlobalConfig" DROP COLUMN IF EXISTS "blockedEmailDomains""#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(stmt))
                .execute(&pool)
                .await?;
        }
        // An upgrade applies the 2 post-18.7.0 migrations, then this release's own.
        let bridge = [
            "AddPostmortemMentionedByUserIds1809352000000",
            "AddEnterpriseLicenseCustomerAccess1809353779000",
        ];
        let own = own_migration_names();
        let upgrade: Vec<&str> = bridge
            .iter()
            .copied()
            .chain(own.iter().map(String::as_str))
            .collect();
        let has_blocked_email_domains = || {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'GlobalConfig' AND column_name = 'blockedEmailDomains')",
            )
            .fetch_one(&pool)
        };
        assert!(!has_blocked_email_domains().await?);

        // Non-migrating pod refuses to mark ready while those 2 migrations are absent.
        let shutdown = ou_runtime::ShutdownController::new();
        let wait_before = wait_for_schema_readiness_with(
            &pool,
            Baseline::embedded()?,
            &rust_schema_migrations(),
            SchemaWaitPolicy {
                timeout: Duration::from_millis(60),
                poll_interval: Duration::from_millis(15),
                log_interval: Duration::from_secs(60),
            },
            shutdown.subscribe(),
        )
        .await;
        assert!(matches!(
            wait_before,
            Err(SchemaWaitError::TimedOut(ref msg))
                if msg.contains("AddPostmortemMentionedByUserIds1809352000000")
        ));

        let env = test_env(&pg, &ch, &[("APP_VERSION", "18.8.0")])?;

        // Dry run succeeds and plans both post-18.7.0 migrations, then this release's own.
        let planned: Value = serde_json::from_str(&run_migrate(&env, DRY).await?)?;
        assert_eq!(planned["postgres"]["baseline"]["kind"], "alreadyApplied");
        assert_eq!(planned["postgres"]["pending"], json!(upgrade));
        assert!(!has_blocked_email_domains().await?);

        // Wet run upgrades cleanly, creates the tables/columns, and records them in
        // `migrations`, and this release's own in `ou_schema_migrations`.
        let report: Value = serde_json::from_str(&run_migrate(&env, WET).await?)?;
        assert_eq!(report["postgres"]["existingDatabase"], true);
        assert_eq!(report["postgres"]["applied"], json!(upgrade));
        assert_eq!(report["records"]["schemaMigrationsRan"], true);
        assert!(has_blocked_email_domains().await?);
        let recorded = applied_rust_migrations(&mut *pool.acquire().await?).await?;
        assert_eq!(recorded, own.iter().cloned().collect::<BTreeSet<_>>());

        let has_col: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'IncidentPostmortemDocument' AND column_name = 'mentionedByUserIds')",
        )
        .fetch_one(&pool)
        .await?;
        assert!(has_col);
        let has_link_table: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.\"EnterpriseLicenseAccessLink\"') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert!(has_link_table);
        let has_activity_table: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.\"EnterpriseLicenseActivity\"') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert!(has_activity_table);

        // Non-migrating pod now sees the schema as current immediately.
        let wait_after = wait_for_schema_readiness_with(
            &pool,
            Baseline::embedded()?,
            &rust_schema_migrations(),
            SchemaWaitPolicy {
                timeout: Duration::from_secs(5),
                poll_interval: Duration::from_millis(20),
                log_interval: Duration::from_secs(60),
            },
            shutdown.subscribe(),
        )
        .await;
        assert!(wait_after.is_ok(), "{wait_after:?}");

        // Second run is a no-op.
        let again: Value = serde_json::from_str(&run_migrate(&env, WET).await?)?;
        assert_eq!(again["postgres"]["applied"], json!([]));
        pool.close().await;
        Ok(())
    }

    /// The port of a ClickHouse whose only cluster is `default`: the tests' own, which has one
    /// called `oneuptime` too, behind a proxy that asks it for one it does not have instead.
    async fn clickhouse_without_the_usual_cluster(
        ch: &TestClickHouseDatabase,
    ) -> Result<String, Box<dyn std::error::Error>> {
        const USUAL: &[u8] = b"'oneuptime'";
        let server = url::Url::parse(&ch.server().base_url)?;
        let server = (
            server.host_str().unwrap_or("127.0.0.1").to_string(),
            server.port().unwrap_or(8123),
        );
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(clickhouse) = TcpStream::connect(&server).await else {
                    return;
                };
                let (mut asked, mut answers) = client.into_split();
                let (mut answered, mut asks) = clickhouse.into_split();
                tokio::spawn(async move { tokio::io::copy(&mut answered, &mut answers).await });
                tokio::spawn(async move {
                    let mut bytes = vec![0; 1 << 20];
                    while let Ok(length @ 1..) = asked.read(&mut bytes).await {
                        for at in 0..length {
                            if bytes[at..length].starts_with(USUAL) {
                                bytes[at..at + USUAL.len()].copy_from_slice(b"'elsewhere'");
                            }
                        }
                        if asks.write_all(&bytes[..length]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Ok(port.to_string())
    }

    /// Somebody's own ClickHouse, whose cluster has the name they gave it, and a database of 16.x
    /// with a session recorded: every data migration since is still to run (#17447).
    #[tokio::test]
    async fn a_16_x_database_on_a_cluster_of_another_name_goes_through_every_data_migration(
    ) -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let port = clickhouse_without_the_usual_cluster(&ch).await?;
        let env = test_env(
            &pg,
            &ch,
            &[
                ("CLICKHOUSE_HOST", "127.0.0.1"),
                ("CLICKHOUSE_PORT", &port),
                ("CLICKHOUSE_CLUSTER_NAME", "default"),
            ],
        )?;
        run_migrate(&env, WET).await?;
        let pool = pg.connect().await?;
        sqlx::query(r#"DELETE FROM public."DataMigrations" WHERE "name" = ANY($1)"#)
            .bind(DATA_MIGRATIONS_RUN_BY_THIS_RELEASE)
            .execute(&pool)
            .await?;
        let database = ch.database();
        ch.server()
            .execute(&format!(
                "INSERT INTO `{database}`.RumSessionV1Local (projectId, rumApplicationId, sessionId, startTime, endTime, identifiedUserKey, isFinalized, retentionDate) \
                 SELECT 'project', 'application', 'session', now() - INTERVAL 2 HOUR, now() - INTERVAL 1 HOUR, 'person', 1, now() + INTERVAL 30 DAY"
            ))
            .await?;

        let report: Value = serde_json::from_str(&run_migrate(&env, WET).await?)?;
        assert_eq!(
            report["dataMigrations"]["ran"],
            json!(DATA_MIGRATIONS_RUN_BY_THIS_RELEASE)
        );
        // The insert had been copied as it came: ClickHouse merges a session's rows later.
        let copied = ch
            .server()
            .execute(&format!(
                "SELECT DISTINCT sessionId FROM `{database}`.RumProductAnalyticsSessionV1"
            ))
            .await?;
        assert_eq!(copied.trim(), "session");
        // And a server starts on it.
        let shutdown = ou_runtime::ShutdownController::new();
        let start = wait_for_schema_readiness(&env, shutdown.subscribe()).await;
        assert!(start.is_ok(), "{start:?}");
        pool.close().await;
        Ok(())
    }

    /// diagnose.sh (`SCHEMA_WAIT_WORDS`) finds a pod's wait by these words, and
    /// Tests/Ops/DiagnoseRollout.test.js feeds it Node's.
    #[test]
    fn a_wait_for_the_schema_is_said_in_the_words_diagnose_reads() {
        let migrations = SchemaPending::Migrations {
            count: 2,
            names: vec![
                "AddFoo1809230000000".to_string(),
                "AddBar1809230000001".to_string(),
            ],
        };
        assert!(migrations.waiting_line(Duration::from_secs(900)).starts_with(
            "Waiting for 2 schema migration(s) to be applied before starting: AddFoo1809230000000, AddBar1809230000001. This process does not"
        ));
        assert_eq!(
            migrations.still_waiting_line(Duration::from_secs(60)),
            "Still waiting, after 60 s, for 2 schema migration(s): AddFoo1809230000000, AddBar1809230000001."
        );
        assert!(migrations.gave_up_line(Duration::from_secs(900)).starts_with(
            "Gave up after 900 s waiting for 2 schema migration(s) to be applied: AddFoo1809230000000"
        ));
        let empty = SchemaPending::Schema("database is empty".to_string());
        assert!(empty.waiting_line(Duration::from_secs(900)).starts_with(
            "Waiting for the database schema to be created before starting: database is empty. "
        ));
    }

    #[tokio::test]
    async fn wait_for_schema_readiness_waits_for_rust_migrations_and_honors_zero_timeout(
    ) -> TestResult {
        ou_testkit::trace_everything();
        let pg = ou_testkit::or_skip!(ou_db_pg::testing::fresh_database().await?);
        let pool = pg.connect().await?;
        let pending_migration = SqlMigration {
            timestamp: 1_900_000_000_123,
            name: "WaitTestMigration1900000000123".to_string(),
            sql: "SELECT 1".to_string(),
            non_transactional: false,
        };
        let shutdown = ou_runtime::ShutdownController::new();

        // Zero timeout skips waiting (warns and returns Ok).
        let skipped = wait_for_schema_readiness_with(
            &pool,
            Baseline::embedded()?,
            std::slice::from_ref(&pending_migration),
            SchemaWaitPolicy {
                timeout: Duration::ZERO,
                poll_interval: Duration::from_millis(10),
                log_interval: Duration::from_secs(60),
            },
            shutdown.subscribe(),
        )
        .await;
        assert!(skipped.is_ok(), "{skipped:?}");

        // Non-zero timeout fails when migration never appears.
        let timed_out = wait_for_schema_readiness_with(
            &pool,
            Baseline::embedded()?,
            std::slice::from_ref(&pending_migration),
            SchemaWaitPolicy {
                timeout: Duration::from_millis(60),
                poll_interval: Duration::from_millis(15),
                log_interval: Duration::from_secs(60),
            },
            shutdown.subscribe(),
        )
        .await;
        assert!(matches!(
            timed_out,
            Err(SchemaWaitError::TimedOut(ref msg))
                if msg.contains("WaitTestMigration1900000000123")
        ));

        // When migrate job applies the migration while waiting, the pod unblocks.
        let pool_bg = pool.clone();
        let mig_bg = pending_migration.clone();
        assert_eq!(awaited_migrations(), None);
        let applier = tokio::spawn(async move {
            // The pod says which one it waits for, where /status/ready reads it (#18170).
            let mut awaited = None;
            for _ in 0..200 {
                awaited = awaited_migrations();
                if awaited.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let applied = ou_db_pg::run_schema_migrations(&pool_bg, &[mig_bg]).await;
            applied.map(|_| awaited)
        });
        let unblocked = wait_for_schema_readiness_with(
            &pool,
            Baseline::embedded()?,
            &[pending_migration],
            SchemaWaitPolicy {
                timeout: Duration::from_secs(5),
                poll_interval: Duration::from_millis(20),
                log_interval: Duration::from_secs(60),
            },
            shutdown.subscribe(),
        )
        .await;
        let awaited = applier
            .await??
            .map(|awaited| (awaited.what, awaited.pending));
        let name = "WaitTestMigration1900000000123".to_string();
        let one = "1 schema migration to be applied".to_string();
        assert_eq!(awaited, Some((one, Some((1, vec![name])))));
        assert!(unblocked.is_ok(), "{unblocked:?}");
        assert_eq!(awaited_migrations(), None);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn check_encryption_key_at_boot_refuses_mismatched_key() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let good = test_env(&pg, &ch, &[("ENCRYPTION_SECRET", "boot-key-one")])?;
        assert!(check_encryption_key_at_boot(&good).await.is_ok());

        let bad = test_env(&pg, &ch, &[("ENCRYPTION_SECRET", "boot-key-two")])?;
        let refused = check_encryption_key_at_boot(&bad).await;
        assert!(matches!(
            refused,
            Err(KeyCheckBootError::Mismatch(ref msg))
                if msg.starts_with(ou_setup::key_check::ENCRYPTION_SECRET_MISMATCH_PROBLEM)
        ));

        let allowed = test_env(
            &pg,
            &ch,
            &[
                ("ENCRYPTION_SECRET", "boot-key-two"),
                ("ALLOW_ENCRYPTION_SECRET_MISMATCH", "true"),
            ],
        )?;
        assert!(check_encryption_key_at_boot(&allowed).await.is_ok());
        Ok(())
    }

    /// How many rows `table` holds.
    async fn count(pool: &PgPool, table: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.\"{table}\""
        )))
        .fetch_one(pool)
        .await
    }

    #[tokio::test]
    async fn a_process_that_does_not_migrate_runs_the_startup_migrations_at_its_start() -> TestResult
    {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        // The settings of the Node release's first run: a global LLM provider, the bundled
        // global Runner and a first admin.
        let env = node_env(&pg, &ch, &fixture, 0, "18.8.0", &[])?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(pg.url())
            .await?;
        assert_eq!(count(&pool, "User").await?, 0);

        // Two replicas start at once: the lock has them run one after the other, and the
        // second finds the work done.
        let (first, second) = tokio::join!(
            run_startup_migrations_at_boot(&env),
            run_startup_migrations_at_boot(&env)
        );
        for report in [first?, second?] {
            let report: Value = serde_json::from_str(&report)?;
            let names: Vec<&str> = report["startupMigrations"]["migrations"]
                .as_array()
                .ok_or("no migrations")?
                .iter()
                .filter_map(|migration| {
                    assert!(migration.get("error").is_none(), "{migration}");
                    migration["name"].as_str()
                })
                .collect();
            assert_eq!(names, ou_setup::startup::STARTUP_MIGRATIONS);
        }
        let node = &fixture["runs"][0]["rows"];
        for (table, rows_of) in [
            ("LlmProvider", "llmProviders"),
            ("Runner", "runners"),
            ("User", "users"),
        ] {
            let left = node[rows_of].as_array().map_or(0, Vec::len);
            assert_eq!(count(&pool, table).await?, i64::try_from(left)?, "{table}");
        }
        assert_eq!(count(&pool, "User").await?, 1);
        assert_eq!(count(&pool, "MigrationFailure").await?, 0);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_setup_link_holds_the_token_the_servers_sign_up_takes() -> TestResult {
        ou_testkit::trace_everything();
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(pg.url())
            .await?;
        let token = |env: EnvSource, in_server: bool| {
            let pool = pool.clone();
            async move {
                let setup = SetupConfig::from_env(&env);
                known_setup_token(&pool, &env, &setup, in_server).await
            }
        };

        // ENCRYPTION_SECRET as the repository ships it: the server signs with the
        // installation's own key, which only the server loads.
        let shipped = test_env(&pg, &ch, &[("ENCRYPTION_SECRET", "secret")])?;
        assert_eq!(token(shipped.clone(), false).await, None);
        let in_server = token(shipped.clone(), true).await.ok_or("no token")?;
        let installation_key = ou_app::keys::token_signing_key(&pool, &shipped).await?;
        assert_eq!(
            in_server,
            ou_app::identity::setup_token(&shipped, &installation_key)
        );
        assert_eq!(in_server.len(), 32);
        assert!(in_server.bytes().all(|byte| byte.is_ascii_hexdigit()));

        // An ENCRYPTION_SECRET of the operator's own: a migrate job knows the token too.
        let own = test_env(
            &pg,
            &ch,
            &[("ENCRYPTION_SECRET", "an-own-secret-of-this-test")],
        )?;
        let own_key = ou_app::keys::token_signing_key(&pool, &own).await?;
        for in_server in [false, true] {
            assert_eq!(
                token(own.clone(), in_server).await,
                Some(ou_app::identity::setup_token(&own, &own_key))
            );
        }

        // ONEUPTIME_SETUP_TOKEN, trimmed, wins; one the repository ships is no token.
        let configured = test_env(
            &pg,
            &ch,
            &[
                ("ENCRYPTION_SECRET", "secret"),
                ("ONEUPTIME_SETUP_TOKEN", "  a-setup-token-of-our-own  "),
            ],
        )?;
        assert_eq!(
            token(configured, false).await.as_deref(),
            Some("a-setup-token-of-our-own")
        );
        let placeholder = test_env(
            &pg,
            &ch,
            &[
                ("ENCRYPTION_SECRET", "secret"),
                (
                    "ONEUPTIME_SETUP_TOKEN",
                    "please-change-this-to-random-value",
                ),
            ],
        )?;
        assert_eq!(token(placeholder, false).await, None);

        // OneUptime's cloud makes nobody an admin from a link.
        let cloud = test_env(&pg, &ch, &[("BILLING_ENABLED", "true")])?;
        assert_eq!(token(cloud, true).await, None);

        // Once the server has an account, the link is not written again.
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "version") VALUES (uuid_generate_v4(), 'someone@fixture.example', 'someone', 1)"#,
        )
        .execute(&pool)
        .await?;
        assert_eq!(token(shipped, true).await, None);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn schema_pending_lines_lock_policy_warnings_and_boot_error_paths() -> TestResult {
        ou_testkit::trace_everything();
        // 1. describe_pending_names truncation + all SchemaPending formatting variants
        assert_eq!(
            describe_pending_names(6, &["m1", "m2", "m3", "m4", "m5", "m6"].map(String::from)),
            "m1, m2, m3, m4, m5 (and 1 more)"
        );
        // Of a database far behind only the first is known.
        assert_eq!(
            describe_pending_names(31, &["m1".to_string()]),
            "m1 (and 30 more)"
        );
        let schema_p = SchemaPending::Schema("empty".to_string());
        assert_eq!(schema_p.reason(), "empty");
        assert!(schema_p
            .waiting_line(Duration::from_secs(30))
            .contains("to be created"));
        assert!(schema_p
            .still_waiting_line(Duration::from_secs(5))
            .contains("to be created: empty"));
        assert!(schema_p
            .gave_up_line(Duration::from_secs(30))
            .contains("empty"));

        let other_p = SchemaPending::Other("connection refused".to_string());
        assert_eq!(other_p.reason(), "connection refused");
        assert!(other_p
            .waiting_line(Duration::from_secs(30))
            .contains("connection refused"));
        assert!(other_p
            .still_waiting_line(Duration::from_secs(5))
            .contains("connection refused"));
        assert!(other_p
            .gave_up_line(Duration::from_secs(30))
            .contains("connection refused"));

        let mig_p = SchemaPending::Migrations {
            count: 2,
            names: ["a", "b"].map(String::from).to_vec(),
        };
        assert!(mig_p
            .still_waiting_line(Duration::from_secs(10))
            .contains("2 schema migration(s): a, b"));

        // 2. migration_statement_lock_policy logs warnings on malformed settings
        let bad_lock_env = EnvSource::from_pairs([
            ("DATABASE_MIGRATION_LOCK_TIMEOUT_MS", "not-a-number"),
            ("DATABASE_MIGRATION_LOCK_RETRY_MS", "nope"),
        ]);
        let _ = migration_statement_lock_policy(&bad_lock_env);

        // 3. check_encryption_key_at_boot & run_startup_migrations_at_boot unreachable PG errors
        let unreachable_env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_CONNECT_TIMEOUT_MS", "100"),
        ]);
        assert!(matches!(
            check_encryption_key_at_boot(&unreachable_env).await,
            Err(KeyCheckBootError::Transient(_))
        ));
        assert!(run_startup_migrations_at_boot(&unreachable_env)
            .await
            .is_err_and(|e| e.contains("could not connect to PostgreSQL")));

        // 4. check_schema_readiness_once states: Empty, Foreign, Interrupted, Ready+zero-timeout, Unreachable
        let baseline = Baseline::embedded()?;
        let empty_db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let empty_pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(empty_db.url())
            .await?;
        assert!(matches!(
            check_schema_readiness_once(&empty_pool, baseline, &[]).await,
            Err(SchemaPending::Schema(ref msg)) if msg.contains("empty")
        ));

        // Still-waiting log line emitted when poll_interval < log_interval < timeout
        let shutdown = ou_runtime::ShutdownController::new();
        let wait_err = wait_for_schema_readiness_with(
            &empty_pool,
            baseline,
            &[],
            SchemaWaitPolicy {
                timeout: Duration::from_millis(75),
                poll_interval: Duration::from_millis(10),
                log_interval: Duration::from_millis(15),
            },
            shutdown.subscribe(),
        )
        .await;
        assert!(matches!(wait_err, Err(SchemaWaitError::TimedOut(_))));

        // Foreign table
        sqlx::query("CREATE TABLE unrelated_app_table (id INT)")
            .execute(&empty_pool)
            .await?;
        assert!(matches!(
            check_schema_readiness_once(&empty_pool, baseline, &[]).await,
            Err(SchemaPending::Other(ref msg)) if msg.contains("not a OneUptime database")
        ));
        sqlx::query("DROP TABLE unrelated_app_table")
            .execute(&empty_pool)
            .await?;

        // Interrupted baseline
        sqlx::query(
            r#"CREATE TABLE public.ou_baseline_progress (
                fingerprint TEXT PRIMARY KEY,
                next_statement BIGINT NOT NULL
            )"#,
        )
        .execute(&empty_pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.ou_baseline_progress (fingerprint, next_statement)
               VALUES ('abc', 5)"#,
        )
        .execute(&empty_pool)
        .await?;
        assert!(matches!(
            check_schema_readiness_once(&empty_pool, baseline, &[]).await,
            Err(SchemaPending::Schema(ref msg)) if msg.contains("still in progress")
        ));
        empty_pool.close().await;

        // Closed pool -> acquire error maps to SchemaPending::Other
        assert!(matches!(
            check_schema_readiness_once(&empty_pool, baseline, &[]).await,
            Err(SchemaPending::Other(ref msg)) if msg.contains("could not connect to PostgreSQL")
        ));

        // 5. Migrated DB: zero-timeout ready + startup migrations without Valkey + non-zero wait timeout
        let (pg, ch) = ou_testkit::or_skip!(services(true).await?);
        let ready_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(pg.url())
            .await?;
        let _ = ou_db_pg::run_release_migrations(&ready_pool).await?;
        let ready_out = wait_for_schema_readiness_with(
            &ready_pool,
            baseline,
            &rust_schema_migrations(),
            SchemaWaitPolicy {
                timeout: Duration::ZERO,
                poll_interval: Duration::from_millis(10),
                log_interval: Duration::from_millis(10),
            },
            ou_runtime::ShutdownController::new().subscribe(),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(ready_out, "database schema is current");

        // Missing an unported baseline data migration hits PgError::DataMigrationsBehind branch.
        // All embedded 18.7.6 data migrations are now run by this release (#16309), so build a
        // synthetic baseline carrying an unported data migration name to exercise the branch.
        let unported_baseline = ou_db_pg::Baseline::parse(
            "SELECT 1;",
            "1717605043663\tInitialMigration1717605043663\n",
            "CustomUnportedBaselineMigration\n",
            r#"{"_id": "00000000-0000-0000-0000-000000000000", "version": 1}"#,
        )?;
        assert!(matches!(
            check_schema_readiness_once(&ready_pool, &unported_baseline, &[]).await,
            Err(SchemaPending::Other(ref msg)) if msg.contains("baseline data migration(s) pending")
        ));

        // plan_with_bridge validation errors (duplicate migration name & online DDL violation)
        let (_bridge_db, bridge_pool) =
            ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let _ = ou_db_pg::run_release_migrations(&bridge_pool).await?;
        // Remove the most recent historical TypeORM bridge migration row so pending_bridge is non-empty
        if let Some(last_bridge) = ou_db_pg::baseline::BRIDGE_TYPEORM_MIGRATIONS.last() {
            sqlx::query(r#"DELETE FROM "migrations" WHERE "name" = $1"#)
                .bind(last_bridge.name)
                .execute(&bridge_pool)
                .await?;
            let dup = vec![
                SqlMigration {
                    timestamp: 100,
                    name: "DupMig100".to_string(),
                    sql: "SELECT 1;".to_string(),
                    non_transactional: false,
                },
                SqlMigration {
                    timestamp: 100,
                    name: "DupMig100".to_string(),
                    sql: "SELECT 1;".to_string(),
                    non_transactional: false,
                },
            ];
            assert!(matches!(
                plan_with_bridge(&bridge_pool, baseline, &dup).await,
                Err(PgError::InvalidMigrationList(_))
            ));
            let bad_ddl = vec![SqlMigration {
                timestamp: 100,
                name: "BadDdl100".to_string(),
                sql: r#"CREATE INDEX "idx_bad" ON "Project" ("_id");"#.to_string(),
                non_transactional: false,
            }];
            assert!(matches!(
                plan_with_bridge(&bridge_pool, baseline, &bad_ddl).await,
                Err(PgError::OnlineDdlViolation { .. })
            ));
        }
        bridge_pool.close().await;

        // The startup migrations of a server run while its Valkey is away (#17777). Port 1
        // answers nowhere, also where CI runs a Valkey on 6379.
        let bad_valkey_env = test_env(
            &pg,
            &ch,
            &[
                ("REDIS_HOST", "127.0.0.1"),
                ("REDIS_PORT", "1"),
                ("REDIS_CONNECT_TIMEOUT_MS", "500"),
            ],
        )?;
        let started = run_startup_migrations_at_boot(&bad_valkey_env).await;
        assert!(started.is_ok(), "{started:?}");

        // run_migrate with non-zero DATABASE_MIGRATION_WAIT_TIMEOUT_MS hits lock_policy.wait_timeout override
        let wait_mig_env = test_env(&pg, &ch, &[("DATABASE_MIGRATION_WAIT_TIMEOUT_MS", "5000")])?;
        let _ = run_migrate(&wait_mig_env, WET).await?;

        // run_migrate requiring TLS against plaintext local PostgreSQL hits describe_postgres_tls_error
        let ca = TestCa::new("Test PG Root").map_err(|e| e.to_string())?;
        let ca_pem = ca.pem();
        let tls_fail_env = test_env(
            &pg,
            &ch,
            &[
                ("DATABASE_SSL_CA", ca_pem.as_str()),
                ("DATABASE_SSL_REJECT_UNAUTHORIZED", "true"),
                ("DATABASE_CONNECT_TIMEOUT_MS", "1000"),
            ],
        )?;
        assert!(run_migrate(&tls_fail_env, DRY).await.is_err());

        ready_pool.close().await;
        Ok(())
    }
}
