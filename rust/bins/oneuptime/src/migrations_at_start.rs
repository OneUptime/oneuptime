//! The migrations of a server that applies them as it starts
//! (`RUN_DATABASE_MIGRATIONS_ON_BOOT`).
//!
//! PostgreSQL's must succeed before the server opens. ClickHouse's need not (#17777): while
//! ClickHouse is away, or its migrations fail, the server checks, opens incidents and pages
//! without it, and runs the migrations again until they get through. Until then nothing is
//! written to ClickHouse's tables, or read from them ([`ReleaseTables`]).

use std::time::Duration;

use ou_app::datastore_wait::DatastoreWait;
use ou_app::{BootStep, MigrationsRunner};
use ou_config::EnvSource;
use ou_db_ch::ReleaseTables;
use ou_runtime::faults::caught;
use ou_setup::key_check::ENCRYPTION_SECRET_MISMATCH_PROBLEM;

use crate::datastores::{until_clickhouse_is_there, Fatal, CLICKHOUSE_HAS};
use crate::migrate::{migrate_at_start, run_migrate, MigrateOptions};

/// How soon migrations that failed run again: twice as long after each time, up to the longest.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

/// Runs all migrations, each of which must succeed: `tables` are this release's then. OneUptime
/// Health's "Run the migrations again" runs it too.
pub(crate) fn runner(env: EnvSource, tables: ReleaseTables) -> MigrationsRunner {
    MigrationsRunner::new(move || {
        let (env, tables) = (env.clone(), tables.clone());
        Box::pin(async move {
            let options = MigrateOptions {
                dry_run: false,
                allow_major_skip: false,
                in_server: true,
            };
            let report = run_migrate(&env, options).await?;
            tables.are_there();
            Ok(report)
        })
    })
}

/// The boot step that applies the migrations. When it goes on without ClickHouse, `runner` runs
/// in the background until it gets through.
pub(crate) fn boot_step(
    env: EnvSource,
    tables: ReleaseTables,
    runner: MigrationsRunner,
    wait: DatastoreWait,
    fatal: Fatal,
) -> BootStep {
    BootStep::new("the database migrations", move || {
        let (env, tables, runner) = (env.clone(), tables.clone(), runner.clone());
        let fatal = fatal.clone();
        async move {
            let report = migrate_at_start(&env, &tables, wait.time_for(CLICKHOUSE_HAS)).await;
            if let (Err(error), Some(fatal)) = (&report, &fatal) {
                if error.starts_with(ENCRYPTION_SECRET_MISMATCH_PROBLEM) {
                    fatal.send_replace(Some(error.clone()));
                }
            }
            if report.is_ok() && tables.why_missing().is_some() {
                tokio::spawn(bring_clickhouse_along(env, tables, runner));
            }
            report
        }
    })
}

/// Runs `runner` once ClickHouse answers, and again until ClickHouse's tables are this release's.
async fn bring_clickhouse_along(env: EnvSource, tables: ReleaseTables, runner: MigrationsRunner) {
    let mut pause = FIRST_PAUSE;
    loop {
        until_clickhouse_is_there(&env).await;
        let ran = caught(runner.run()).await;
        if let Err(error) = ran.unwrap_or_else(|panicked| Err(panicked.to_string())) {
            tracing::error!(
                %error,
                retry_in_s = pause.as_secs(),
                "ClickHouse's tables could not be brought to this release, and are not used until they are. Checks, incidents and paging go on. It is tried again."
            );
            tokio::time::sleep(pause).await;
            pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
        }
        // This run brought them there, or somebody's in OneUptime Health did.
        if tables.why_missing().is_none() {
            tracing::info!("ClickHouse's tables are this release's, and are used from now on.");
            return;
        }
    }
}
