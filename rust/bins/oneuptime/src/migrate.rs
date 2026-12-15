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

use ou_cache::{CacheMode, DistributedLock, ValkeyCacheBackend};
use ou_config::setup::SetupConfig;
use ou_config::{ClickHouseSettings, DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::{
    apply_clickhouse_baseline, plan_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient,
    ClickHouseConfig, ClusterTarget,
};
use ou_db_pg::{
    plan_schema_migrations, run_schema_migrations_then, Baseline, BaselineStep, MigrationOptions,
    SchemaMigrationReport, SqlMigration,
};
use ou_http_kit::process_extra_certificates_pem;
use ou_jobs::PgJobQueue;
use ou_setup::change_event::record_schema_migrations_ran;
use ou_setup::clickhouse_sync::record_clickhouse_schema_sync;
use ou_setup::data_migrations::{
    plan_data_migrations, run_data_migrations, DataMigrationStep, GlobalConfigUpdate,
    DATA_MIGRATION_LOCK_WAIT,
};
use ou_setup::global_config::{baseline_for, messaging_values, read_capacity_seed, CapacitySeed};
use ou_setup::key_check::check_at_boot;
use ou_setup::migrated_version::{parse_version_parts, read_migrated_version};
use ou_setup::pre_upgrade_backup::{
    before_applying, BackupOptions, PreUpgradeBackupSettings, SystemEffects,
};
use ou_setup::run_record::{RunPhase, RunRecorder};
use ou_setup::startup::{
    plan_startup_migrations, run_startup_migrations, StartupStep, STARTUP_MIGRATION_LOCK_WAIT,
};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::time::Duration;

/// Where the upgrade guide is.
pub const UPGRADING_DOCS_URL: &str = "https://oneuptime.com/docs/installation/upgrading";

/// The tasks of ClickHouse's distributed DDL queue that are not finished
/// (`warnOnUnfinishedDistributedDdl`).
const UNFINISHED_DISTRIBUTED_DDL: &str = "SELECT entry, host, status FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 200";

/// How `oneuptime migrate` was asked to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrateOptions {
    /// Look, and change nothing.
    pub dry_run: bool,
    /// Let an upgrade skip a major version (`--allow-major-skip`, or
    /// `ONEUPTIME_ALLOW_MAJOR_SKIP`).
    pub allow_major_skip: bool,
}

/// What one run reads.
struct Run<'a> {
    pool: &'a PgPool,
    env: &'a EnvSource,
    config: &'a DatastoreConfig,
    setup: &'a SetupConfig,
    version: &'a str,
    allow_major_skip: bool,
    recorder: &'a RunRecorder,
    /// The backup an upgrade takes before this release's own schema
    /// migrations (#12908).
    backup: &'a BackupOptions,
    /// This release's own schema migrations, which apply after the Node
    /// baseline.
    schema_migrations: &'a [SqlMigration],
}

/// Ordered registry of PostgreSQL schema migrations owned by the Rust server
/// and applied after the frozen baseline (`rust/crates/ou-db-pg/baseline/`).
///
/// Each migration is recorded in `ou_schema_migrations`, checked against
/// `ou_db_pg::validate_online_ddl`, and applied under the PostgreSQL schema
/// migration advisory lock. Append new migrations here in ascending
/// millisecond-timestamp order; see `Docs/migrations/README.md`.
pub fn rust_schema_migrations() -> Vec<SqlMigration> {
    Vec::new()
}

/// Runs `oneuptime migrate` with the settings in `env`; the report, as JSON.
pub async fn run_migrate(env: &EnvSource, options: MigrateOptions) -> Result<String, String> {
    let migrations = rust_schema_migrations();
    run_migrate_with(env, options, &migrations).await
}

/// [`run_migrate`], with `schema_migrations` as this release's own.
async fn run_migrate_with(
    env: &EnvSource,
    options: MigrateOptions,
    schema_migrations: &[SqlMigration],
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
    let version = env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let backup = BackupOptions::new(&backup, &version);
    let allow_major_skip =
        options.allow_major_skip || is_major_skip_allowed(env.get("ONEUPTIME_ALLOW_MAJOR_SKIP"));

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_millis(config.postgres.connect_timeout_ms))
        .connect_with(postgres_options(&config.postgres))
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
    let recorder = RunRecorder::begin_job(&version);
    let run = Run {
        pool: &pool,
        env,
        config: &config,
        setup: &setup,
        version: &version,
        allow_major_skip,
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

/// The connection options of the PostgreSQL in `settings`, with the TLS the
/// Node release would use.
pub fn postgres_options(settings: &PostgresSettings) -> PgConnectOptions {
    let options = PgConnectOptions::new()
        .host(&settings.host)
        .port(settings.port)
        .username(&settings.username)
        .password(&settings.password)
        .database(&settings.database)
        .application_name("oneuptime-migrate");
    let Some(tls) = &settings.tls else {
        return options.ssl_mode(PgSslMode::Disable);
    };
    let mut options = options.ssl_mode(if tls.verify {
        PgSslMode::VerifyFull
    } else {
        PgSslMode::Require
    });
    // Without a CA of its own, the server's certificate chains to this process's
    // roots, as Node checks it: sqlx trusts the certificates of the file
    // NODE_EXTRA_CA_CERTS names beside the web PKI's.
    let ca = tls.ca_pem.as_ref().map(|ca| ca.as_bytes().to_vec());
    if let Some(ca) = ca.or_else(process_extra_certificates_pem) {
        options = options.ssl_root_cert_from_pem(ca);
    }
    if let Some(cert) = &tls.cert_pem {
        options = options.ssl_client_cert_from_pem(cert.as_bytes());
    }
    if let Some(key) = &tls.key_pem {
        options = options.ssl_client_key_from_pem(key.as_bytes());
    }
    options
}

/// A client of the ClickHouse in `settings`, patient enough for `ON CLUSTER` DDL.
pub fn clickhouse_client(settings: &ClickHouseSettings) -> Result<ClickHouseClient, String> {
    let mut config = ClickHouseConfig::new(settings.url.clone());
    config.database = settings.database.clone();
    config.username = settings.username.clone();
    config.password = settings.password.clone();
    config.request_timeout = Duration::from_secs(600);
    config.tls_ca_pem = settings.tls.as_ref().map(|tls| tls.ca_pem.clone());
    config.tls_client_pem = settings.tls.as_ref().and_then(|tls| tls.client_pem.clone());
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
        let clickhouse = clickhouse_client(settings)?;
        let target = ClusterTarget::new(
            &settings.database,
            &settings.cluster,
            settings.sharding_key.as_deref(),
        )
        .map_err(say)?;
        Ok(Self {
            messaging,
            capacity,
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
    fn data_step<'a>(&'a self, version: &'a str, names: &'a [&'a str]) -> DataMigrationStep<'a> {
        DataMigrationStep {
            version,
            schema_migrations: names,
            global_config: GlobalConfigUpdate {
                messaging: self.messaging.as_ref().map_err(String::as_str),
                capacity: &self.capacity,
            },
            lock_wait: DATA_MIGRATION_LOCK_WAIT,
        }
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
    // (PreUpgradeBackup, #12908).
    recorder.use_pool(pool).await;
    recorder.enter_phase(RunPhase::PostgresSchema).await;
    let effects = SystemEffects::default();
    let take_backup = before_applying(pool, run.backup, &effects, Some(recorder));
    let postgres = run_schema_migrations_then(
        pool,
        &prepared.baseline,
        run.schema_migrations,
        MigrationOptions::default(),
        &take_backup,
    )
    .await
    .map_err(say)?;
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

    // The lock sign-ups take, which the first admin's election takes too.
    let valkey = connect_valkey(run.env).await?;

    // ClickHouse.
    recorder.enter_phase(RunPhase::ClickhouseSchema).await;
    let synced = apply_clickhouse_baseline(
        &prepared.clickhouse,
        prepared.clickhouse_baseline,
        &prepared.target,
    )
    .await
    .map_err(|err| format!("ClickHouse at {}: {err}", run.config.clickhouse.url));
    let clickhouse_schema_sync =
        record_clickhouse_schema_sync(pool, run.version, synced.as_ref().err().map(String::as_str))
            .await;
    let clickhouse = synced?;

    // The data migrations.
    recorder.enter_phase(RunPhase::DataMigration).await;
    let names = prepared.schema_migration_names();
    let data =
        run_data_migrations(pool, recorder, &prepared.data_step(run.version, &names)).await?;
    warn_on_unfinished_distributed_ddl(&prepared.clickhouse).await;

    // The startup migrations.
    recorder.enter_phase(RunPhase::StartupMigration).await;
    let startup = run_startup_migrations(
        pool,
        &StartupStep {
            config: setup,
            version: run.version,
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: valkey.as_ref().map(|valkey| valkey as &dyn DistributedLock),
        },
    )
    .await;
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
    let postgres = plan_schema_migrations(pool, &prepared.baseline, run.schema_migrations)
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
    let data = plan_data_migrations(existing, &prepared.data_step(run.version, &names)).await;
    let startup = plan_startup_migrations(
        existing,
        &StartupStep {
            config: setup,
            version: run.version,
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: None,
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

/// The Valkey the server's sign-ups take their locks on (`REDIS_*` or
/// `VALKEY_*`), as Migrate.ts connects to it; none when the server has
/// none set, as then no sign-up runs meanwhile.
async fn connect_valkey(env: &EnvSource) -> Result<Option<ValkeyCacheBackend>, String> {
    match CacheMode::from_env(env).map_err(say)? {
        CacheMode::Valkey { url, tls } => ValkeyCacheBackend::connect_with_tls(&url, &tls)
            .await
            .map(Some)
            .map_err(|err| format!("could not connect to Valkey (REDIS_HOST, REDIS_PORT): {err}")),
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
    let distinct = |column: &str| -> usize {
        rows.iter()
            .map(|row| row.get(column).map(Value::to_string))
            .collect::<BTreeSet<_>>()
            .len()
    };
    Some(format!(
        "ClickHouse distributed DDL queue still has {} unfinished task(s) across {} host(s) after schema sync. The queued DDL will keep executing in the background; until it drains, some hosts may lag the new schema. If this count does not go down, the DDL queue is wedged — see HelmChart/Docs/Clickhouse.md (\"Distributed DDL task ... is not finished on N of M hosts\") for diagnosis and remediation.",
        distinct("entry"),
        distinct("host")
    ))
}

/// `ONEUPTIME_ALLOW_MAJOR_SKIP`, as the Node release reads it.
pub fn is_major_skip_allowed(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("true" | "1" | "yes")
    )
}

/// Whether this runs in a Kubernetes pod, as Node's `isRunningInKubernetes`
/// reads it: the chart's POD_NAME, or the API server's address every pod
/// is handed.
pub fn is_running_in_kubernetes(env: &EnvSource) -> bool {
    ["POD_NAME", "KUBERNETES_SERVICE_HOST"]
        .iter()
        .any(|key| env.get_non_empty(key).is_some())
}

/// Refuses an upgrade from `migrated` to `target` that skips a major
/// version, unless allowed; a warning for one that takes the next major.
/// What it says to run is the Helm chart's in a Kubernetes pod
/// (`on_kubernetes`), and npm run upgrade's anywhere else, in the words of
/// Node's `MigratedVersion.checkMajorVersionJump`.
pub fn check_major_version_jump(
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
    use ou_config::{ClickHouseTls, PostgresTls};
    use ou_db_ch::tls::testing::TestTls;
    use ou_http_kit::testing::{run_again, TestCa};
    use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
    use sqlx::ConnectOptions;
    use std::ffi::OsString;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DRY: MigrateOptions = MigrateOptions {
        dry_run: true,
        allow_major_skip: false,
    };

    const WET: MigrateOptions = MigrateOptions {
        dry_run: false,
        allow_major_skip: false,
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

    /// Set in the child: the certificates the root certificate must hold
    /// without DATABASE_SSL_CA, as PEM, or none.
    const CHILD_EXTRA: &str = "OU_MIGRATE_POSTGRES_ROOTS_CHILD_EXTRA";

    /// Without DATABASE_SSL_CA, PostgreSQL's TLS trusts the certificates of the
    /// file NODE_EXTRA_CA_CERTS names beside the public CAs, as Node's does; with
    /// it, that CA. A process reads the file once, so each case is a child's.
    #[tokio::test]
    async fn postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let root = |ca_pem: Option<String>| {
            let tls = PostgresTls {
                ca_pem,
                cert_pem: None,
                key_pem: None,
                verify: true,
            };
            postgres_options(&settings(Some(tls)))
                .to_url_lossy()
                .query_pairs()
                .find(|(name, _)| name == "sslrootcert")
                .map(|(_, pem)| pem.split_whitespace().collect::<String>())
        };
        if let Some(extra) = std::env::var_os(CHILD_EXTRA) {
            let extra = extra.into_string().map_err(|_| "not text")?;
            let expected =
                Some(extra.split_whitespace().collect()).filter(|pem: &String| !pem.is_empty());
            assert_eq!(root(None), expected);
            assert_eq!(root(Some("OWN".into())), Some("OWN".to_string()));
            return Ok(());
        }
        let test =
            "migrate::tests::postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names";
        let ca = TestCa::new("Internal PostgreSQL Root")?;
        let file = ca.pem_file()?;
        let extra = ("NODE_EXTRA_CA_CERTS", OsString::from(file.path()));
        run_again(test, &[(CHILD_EXTRA, OsString::from(ca.pem())), extra], &[]).await?;
        run_again(
            test,
            &[(CHILD_EXTRA, OsString::new())],
            &["NODE_EXTRA_CA_CERTS"],
        )
        .await?;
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
            "ClickHouse distributed DDL queue still has 2 unfinished task(s) across 2 host(s) after schema sync."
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
            ou_db_pg::testing::fresh_database().await?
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

    /// The database against what the Node release's run `run` left.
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
            let left = node[rows_of].as_array().cloned().unwrap_or_default();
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
        let names = data_migrations(pool).await?;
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
        let report: Value = serde_json::from_str(&run_migrate(&allowed, WET).await?)?;
        assert_eq!(report["version"], "20.0.0");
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

        // A dry run says it is still to run.
        let plan: Value = serde_json::from_str(&run_migrate(&refused, DRY).await?)?;
        assert_eq!(
            plan["dataMigrations"]["ran"],
            json!(["UpdateGlobalConfigFromEnv"])
        );

        // Fixed, it runs.
        let fixed = test_env(&pg, &ch, &[("SMTP_HOST", "smtp.fixture.example")])?;
        let report: Value = serde_json::from_str(&run_migrate(&fixed, WET).await?)?;
        assert_eq!(
            report["dataMigrations"]["ran"],
            json!(["UpdateGlobalConfigFromEnv"])
        );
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
        let unusable = test_env(&pg, &ch, &[("REDIS_HOST", &host), ("REDIS_DB", "300")])?;
        assert!(run_migrate(&unusable, WET)
            .await
            .is_err_and(|e| e.contains("300")));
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
    fn rust_schema_migrations_are_ordered_unique_and_online_ddl_safe() {
        let migrations = rust_schema_migrations();
        let mut seen = BTreeSet::new();
        let mut last_ts = i64::MIN;
        for migration in &migrations {
            assert!(
                !migration.name.trim().is_empty(),
                "migration name must not be empty"
            );
            assert!(
                seen.insert(migration.name.as_str()),
                "duplicate Rust schema migration name: {}",
                migration.name
            );
            assert!(
                migration.timestamp >= last_ts,
                "Rust schema migration {} ({}) is out of timestamp order (previous {last_ts})",
                migration.name,
                migration.timestamp
            );
            last_ts = migration.timestamp;
            let violations = ou_db_pg::validate_online_ddl(&migration.sql);
            assert!(
                violations.is_empty(),
                "Rust schema migration {} violates OnlineDdl rules: {violations:?}",
                migration.name
            );
        }
    }
}
