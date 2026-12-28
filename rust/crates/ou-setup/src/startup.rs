//! The startup migrations, as the Node release's migrate job runs them
//! (`Workers/Utils/StartupMigration.ts`): in its order
//! (`Workers/StartupMigrations/Index.ts`), one at a time under the startup
//! migration lock, each at every run. One that fails is logged and
//! recorded where OneUptime Health lists it, and the others run; one that
//! runs forgets its recorded failures. Nothing here stops the run.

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
use ou_db_pg::migration_lock_wait::LockWaits;
use ou_db_pg::migration_progress::{
    MigrationProgress, MIGRATION_HEARTBEAT_INTERVAL, STARTUP_MIGRATION,
};
use ou_db_pg::{AdvisoryLockPolicy, STARTUP_MIGRATION_ADVISORY_LOCK_ID};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Connection, PgPool};
use std::time::Duration;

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
    /// The server's setup token, when this process knows it
    /// ([`FirstAdminStep::setup_token`]).
    pub setup_token: Option<&'a str>,
}

impl std::fmt::Debug for StartupStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupStep")
            .field("version", &self.version)
            .field("lock_wait", &self.lock_wait)
            .field("election", &self.election.is_some())
            .field("setup_token", &self.setup_token.is_some())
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
                setup_token: step.setup_token,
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
async fn plan_one(
    pool: Option<&PgPool>,
    step: &StartupStep<'_>,
    name: &str,
) -> Result<Value, String> {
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

/// Says what each startup migration would do, and changes nothing: in the
/// database of `pool`, or in a new one (none), which holds nothing they
/// write yet.
pub async fn plan_startup_migrations(
    pool: Option<&PgPool>,
    step: &StartupStep<'_>,
) -> StartupReport {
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
    let waits = LockWaits::of_pool(pool).await;
    for (index, name) in STARTUP_MIGRATIONS.into_iter().enumerate() {
        let progress = MigrationProgress::start(
            STARTUP_MIGRATION,
            name,
            index + 1,
            STARTUP_MIGRATIONS.len(),
            &waits,
            MIGRATION_HEARTBEAT_INTERVAL,
        );
        match run_one(pool, step, name).await {
            Ok(outcome) => {
                progress.finished();
                clear_migration_failures(pool, name, MigrationFailureType::StartupMigration).await;
                report.migrations.push(StartupMigrationReport {
                    name,
                    outcome: Some(outcome),
                    error: None,
                });
            }
            Err(message) => {
                drop(progress);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, node_fixture, node_settings, refuse, TestResult};
    use ou_cache::LocalCacheBackend;

    /// The rows of `table`, in the order of their ids.
    async fn rows(pool: &PgPool, table: &str) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT row_to_json(t) FROM \"{table}\" t ORDER BY \"_id\""
        )))
        .fetch_all(pool)
        .await
    }

    /// A slug without the random digits it ends with.
    fn slug_stem(slug: &Value) -> String {
        let slug = slug.as_str().unwrap_or_default();
        slug.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string()
    }

    /// What an encrypted value reads with `secret`.
    fn read(value: &Value, secret: &str) -> Option<String> {
        ou_crypto::decrypt_strict(value.as_str().unwrap_or_default(), secret)
    }

    /// Whether `row`'s password hash holds `password`.
    fn holds(row: &Value, password: &str, secret: &str) -> bool {
        ou_crypto::verify_password(
            password,
            row["password"].as_str().unwrap_or_default(),
            row["passwordSalt"].as_str(),
            secret,
        )
        .unwrap_or(false)
    }

    /// `rust` against `node`, column by column. What is random in each is
    /// compared as what it holds: the ids of accounts, the times, the
    /// digits slugs end with, ciphertexts (read with the key) and password
    /// hashes (checked with the password).
    fn compare(rust: &Value, node: &Value, secret: &str, password: &str) {
        for (column, expected) in node.as_object().into_iter().flatten() {
            let actual = &rust[column.as_str()];
            match column.as_str() {
                "createdAt" | "updatedAt" => assert!(actual.is_string(), "{column}"),
                "_id" if node["email"].is_string() => assert!(actual.is_string(), "{column}"),
                "slug" => assert_eq!(slug_stem(actual), slug_stem(expected), "{column}"),
                "apiKey" | "key" => {
                    assert_eq!(read(actual, secret), read(expected, secret), "{column}")
                }
                "password" => {
                    assert!(holds(rust, password, secret), "{column}");
                    assert!(holds(node, password, secret), "{column}");
                }
                "passwordSalt" => assert_eq!(
                    actual.as_str().map(str::len),
                    expected.as_str().map(str::len),
                    "{column}"
                ),
                _ => assert_eq!(actual, expected, "{column}"),
            }
        }
    }

    /// The outcome of each startup migration in `report`.
    fn outcomes(report: &StartupReport) -> Vec<Value> {
        report
            .migrations
            .iter()
            .map(|migration| migration.outcome.clone().unwrap_or(Value::Null))
            .collect()
    }

    #[tokio::test]
    async fn the_startup_migrations_leave_what_the_node_release_leaves() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let secret = fixture["encryptionSecret"].as_str().unwrap_or_default();
        let password = fixture["firstAdminPassword"].as_str().unwrap_or_default();
        let election = LocalCacheBackend::new(16);
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let expected = [
            json!(["create", "create", "nothing", "created"]),
            json!(["update", "update", "nothing", "has-account"]),
            json!(["remove", "remove", "nothing", "has-account"]),
        ];
        for (run, expected) in expected.iter().enumerate() {
            let config = node_settings(&fixture, run);
            let step = StartupStep {
                config: &config,
                version: "18.8.0",
                lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
                election: Some(&election),
                setup_token: None,
            };
            // A dry run says what the run then does.
            if run == 0 {
                let new = plan_startup_migrations(None, &step).await;
                assert_eq!(json!(outcomes(&new)), *expected);
            }
            let planned = plan_startup_migrations(Some(&pool), &step).await;
            assert_eq!(json!(outcomes(&planned)), *expected, "run {run}");
            let log = ou_testkit::CapturedLog::default();
            let listening = log.listen();
            let report = run_startup_migrations(&pool, &step).await;
            drop(listening);
            assert_eq!(json!(outcomes(&report)), *expected, "run {run}");
            // Each says that it starts and that it is done, in the words the doctor reads.
            let mut said = log.lines();
            said.retain(|line| line.contains(" startup migration "));
            assert_eq!(said.len(), 2 * STARTUP_MIGRATIONS.len(), "{said:?}");
            let first = "startup migration SeedGlobalLlmProviderFromEnv (1 of 4)";
            assert!(said[0].contains(&format!("Applying {first}.")), "{said:?}");
            assert!(
                said[1].contains(&format!("Applied {first} in ")),
                "{said:?}"
            );
            assert_eq!(report.lock_error, None);

            let node = &fixture["runs"][run]["rows"];
            for (table, rows_of) in [
                ("LlmProvider", "llmProviders"),
                ("Runner", "runners"),
                ("User", "users"),
            ] {
                let written = rows(&pool, table).await?;
                let left = node[rows_of].as_array().cloned().unwrap_or_default();
                assert_eq!(written.len(), left.len(), "{table} after run {run}");
                for (rust, node) in written.iter().zip(&left) {
                    compare(rust, node, secret, password);
                }
            }
        }

        // Nothing configured, nothing left: nothing to do.
        let config = node_settings(&fixture, 2);
        let step = StartupStep {
            config: &config,
            version: "18.8.0",
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: None,
            setup_token: None,
        };
        let report = run_startup_migrations(&pool, &step).await;
        assert_eq!(
            json!(outcomes(&report)),
            json!(["none", "off", "nothing", "has-account"])
        );
        assert!(format!("{step:?}").contains("election: false"));
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn one_that_fails_is_recorded_and_the_others_run() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let config = node_settings(&fixture, 0);
        let step = StartupStep {
            config: &config,
            version: "18.8.0",
            lock_wait: STARTUP_MIGRATION_LOCK_WAIT,
            election: None,
            setup_token: None,
        };
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        refuse(&pool, "LlmProvider", "INSERT").await?;
        let report = run_startup_migrations(&pool, &step).await;
        assert_eq!(
            json!(outcomes(&report)),
            json!([null, "create", "nothing", "created"])
        );
        let error = report.migrations[0].error.clone().unwrap_or_default();
        assert!(error.contains("refused by the test"), "{error}");
        let failures: Vec<Value> =
            sqlx::query_scalar("SELECT row_to_json(f) FROM \"MigrationFailure\" f")
                .fetch_all(&pool)
                .await?;
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["migrationName"], "SeedGlobalLlmProviderFromEnv");
        assert_eq!(failures[0]["migrationType"], "StartupMigration");

        // Once it runs, its failure is forgotten.
        crate::test_support::allow(&pool, "LlmProvider", "INSERT").await?;
        let again = run_startup_migrations(&pool, &step).await;
        assert_eq!(
            json!(outcomes(&again)),
            json!(["create", "unchanged", "nothing", "has-account"])
        );
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM \"MigrationFailure\"")
            .fetch_one(&pool)
            .await?;
        assert_eq!(left, 0);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn another_process_running_them_is_waited_for_until_the_wait_runs_out() -> TestResult {
        ou_testkit::trace_everything();
        let fixture = node_fixture()?;
        let config = node_settings(&fixture, 0);
        let step = StartupStep {
            config: &config,
            version: "18.8.0",
            lock_wait: Duration::from_millis(200),
            election: None,
            setup_token: None,
        };
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let mut holder = pool.acquire().await?.detach();
        acquire_advisory_lock(
            &mut holder,
            STARTUP_MIGRATION_ADVISORY_LOCK_ID,
            AdvisoryLockPolicy::migrations(),
        )
        .await?;
        let report = run_startup_migrations(&pool, &step).await;
        assert!(report.migrations.is_empty());
        assert!(report.lock_error.as_deref().is_some_and(|err| err.starts_with(
            "Gave up after 0 s waiting for another OneUptime process to finish the startup migrations: it still holds the startup migration lock (Postgres session "
        )));
        let _ = holder.close().await;

        // A database that cannot be asked: none runs, and the dry run says why.
        pool.close().await;
        let closed = run_startup_migrations(&pool, &step).await;
        assert!(closed
            .lock_error
            .as_deref()
            .is_some_and(|err| err.contains("closed")));
        let planned = plan_startup_migrations(Some(&pool), &step).await;
        assert_eq!(
            json!(outcomes(&planned)),
            json!([null, null, "nothing", null])
        );
        assert!(planned.migrations[0].error.is_some());
        assert!(format!("{step:?}").contains("StartupStep"));
        Ok(())
    }
}
