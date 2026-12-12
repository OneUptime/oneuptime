//! The startup migrations, as the Node release's migrate job runs them
//! (`Workers/Utils/StartupMigration.ts`): in its order
//! (`Workers/StartupMigrations/Index.ts`), one at a time under the startup
//! migration lock, each at every run. One that fails is logged and
//! recorded where OneUptime Health lists it, and the others run; one that
//! runs forgets its recorded failures. Nothing here stops the run.

use crate::data_migrations::format_migration_duration;
use crate::failure_log::{
    clear_migration_failures, record_migration_failure, MigrationFailureType,
};
use crate::first_admin::{create_first_admin_from_configuration, plan_first_admin, FirstAdminStep};
use crate::global_runner::{plan_bundled_global_runner, seed_bundled_global_runner};
use crate::llm_provider::{plan_global_llm_provider, seed_global_llm_provider};
use crate::lock_error_message;
use ou_cache::DistributedLock;
use ou_config::setup::SetupConfig;
use ou_db_pg::migration_lock::{acquire_advisory_lock, release_advisory_lock};
use ou_db_pg::{AdvisoryLockPolicy, STARTUP_MIGRATION_ADVISORY_LOCK_ID};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Connection, PgPool};
use std::time::{Duration, Instant};

/// How long a run waits for another process's startup migrations
/// (`STARTUP_MIGRATION_LOCK_TIMEOUT_MS`).
pub const STARTUP_MIGRATION_LOCK_WAIT: Duration = Duration::from_secs(2 * 60);

/// The startup migrations, in the order the Node release runs them.
pub const STARTUP_MIGRATIONS: [&str; 4] = [
    "SeedGlobalLlmProviderFromEnv",
    "SeedBundledGlobalRunner",
    "SeedHelpAndSupportFromConfiguration",
    "CreateFirstAdminFromConfiguration",
];

/// What the startup migrations read.
#[derive(Clone, Copy)]
pub struct StartupStep<'a> {
    /// The settings.
    pub config: &'a SetupConfig,
    /// The version that runs, for the failures it records.
    pub version: &'a str,
    /// How long it waits for another process's startup migrations.
    pub lock_wait: Duration,
    /// The lock other processes' sign-ups take, when the server has one.
    pub election: Option<&'a dyn DistributedLock>,
}

impl std::fmt::Debug for StartupStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupStep")
            .field("version", &self.version)
            .field("lock_wait", &self.lock_wait)
            .field("election", &self.election.is_some())
            .finish_non_exhaustive()
    }
}

/// What one startup migration did, or would do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StartupMigrationReport {
    /// Its name.
    pub name: &'static str,
    /// What it did, when it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Value>,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the startup migrations did.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupReport {
    /// Each, in order.
    pub migrations: Vec<StartupMigrationReport>,
    /// Why they did not run: the lock could not be taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_error: Option<String>,
}

/// Runs the startup migration `name`.
async fn run_one(pool: &PgPool, step: &StartupStep<'_>, name: &str) -> Result<Value, String> {
    let config = step.config;
    match name {
        "SeedGlobalLlmProviderFromEnv" => {
            seed_global_llm_provider(pool, &config.llm_provider, &config.encryption)
                .await
                .map(|action| json!(action))
        }
        "SeedBundledGlobalRunner" => {
            seed_bundled_global_runner(pool, &config.global_runner, &config.encryption)
                .await
                .map(|action| json!(action))
        }
        "CreateFirstAdminFromConfiguration" => {
            let first_admin = FirstAdminStep {
                settings: &config.first_admin,
                secret: &config.encryption.secret,
                accounts_url: &config.accounts_url,
                election: step.election,
            };
            create_first_admin_from_configuration(pool, &first_admin)
                .await
                .map(|outcome| json!(outcome))
        }
        // SeedHelpAndSupportFromConfiguration: help and support are an
        // Enterprise Edition setting, which the migrate job does not load,
        // so it does nothing there.
        _ => Ok(json!("nothing")),
    }
}

/// What the startup migration `name` would do, changing nothing.
async fn plan_one(pool: &PgPool, step: &StartupStep<'_>, name: &str) -> Result<Value, String> {
    let config = step.config;
    match name {
        "SeedGlobalLlmProviderFromEnv" => {
            plan_global_llm_provider(pool, &config.llm_provider, &config.encryption)
                .await
                .map(|action| json!(action))
        }
        "SeedBundledGlobalRunner" => {
            plan_bundled_global_runner(pool, &config.global_runner, &config.encryption)
                .await
                .map(|action| json!(action))
        }
        "CreateFirstAdminFromConfiguration" => plan_first_admin(pool, &config.first_admin)
            .await
            .map(|outcome| json!(outcome)),
        _ => Ok(json!("nothing")),
    }
}

/// Says what each startup migration would do, and changes nothing.
pub async fn plan_startup_migrations(pool: &PgPool, step: &StartupStep<'_>) -> StartupReport {
    let mut report = StartupReport::default();
    for name in STARTUP_MIGRATIONS {
        let planned = plan_one(pool, step, name).await;
        report.migrations.push(StartupMigrationReport {
            name,
            outcome: planned.as_ref().ok().cloned(),
            error: planned.err(),
        });
    }
    report
}

/// Runs the startup migrations as the Node release's migrate job does.
pub async fn run_startup_migrations(pool: &PgPool, step: &StartupStep<'_>) -> StartupReport {
    let mut report = StartupReport::default();
    let policy = AdvisoryLockPolicy {
        wait_timeout: step.lock_wait,
        ..AdvisoryLockPolicy::migrations()
    };
    let mut lock = match pool.acquire().await {
        Ok(conn) => conn.detach(),
        Err(err) => return lock_failed(report, err.to_string()),
    };
    if let Err(err) =
        acquire_advisory_lock(&mut lock, STARTUP_MIGRATION_ADVISORY_LOCK_ID, policy).await
    {
        let _ = lock.close().await;
        let message =
            lock_error_message(&err, "the startup migration lock", "the startup migrations");
        return lock_failed(report, message);
    }
    let total = STARTUP_MIGRATIONS.len();
    for (index, name) in STARTUP_MIGRATIONS.into_iter().enumerate() {
        let place = format!("({} of {total})", index + 1);
        tracing::info!("Applying startup migration {name} {place}.");
        let started = Instant::now();
        match run_one(pool, step, name).await {
            Ok(outcome) => {
                tracing::info!(
                    "Applied startup migration {name} {place} in {}.",
                    format_migration_duration(started.elapsed())
                );
                clear_migration_failures(pool, name, MigrationFailureType::StartupMigration).await;
                report.migrations.push(StartupMigrationReport {
                    name,
                    outcome: Some(outcome),
                    error: None,
                });
            }
            Err(message) => {
                tracing::error!("Startup Migration Failed: {name}");
                tracing::error!("{message}");
                record_migration_failure(
                    pool,
                    name,
                    MigrationFailureType::StartupMigration,
                    &message,
                    step.version,
                )
                .await;
                report.migrations.push(StartupMigrationReport {
                    name,
                    outcome: None,
                    error: Some(message),
                });
            }
        }
    }
    release_advisory_lock(&mut lock, STARTUP_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = lock.close().await;
    report
}

/// The startup migrations did not run: the lock could not be taken.
fn lock_failed(mut report: StartupReport, err: String) -> StartupReport {
    tracing::error!("Failed to acquire Postgres advisory lock for startup migrations:");
    tracing::error!("{err}");
    report.lock_error = Some(err);
    report
}
