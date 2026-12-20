//! The datastores the server waits for as it starts (#14399): one attempt to
//! reach each, with the server's settings, and the boot steps that ask until
//! it answers ([`DatastoreWait`]).
//!
//! Meanwhile `/status/live` answers, `/status/ready` names the one it waits
//! for and why, and the log says what to check. Every role waits for
//! PostgreSQL and Valkey; ClickHouse too, but where it starts without it, as
//! Node's `BootStatus` waited ([`waits_for_clickhouse`]).

use std::future::Future;
use std::time::Duration;

use ou_app::datastore_wait::{Datastore, DatastoreFailure, DatastoreWait, HintOptions, WaitEnded};
use ou_app::datastores::valkey_endpoint_label;
use ou_app::{BootProgress, BootStep};
use ou_cache::{ValkeyCacheBackend, ValkeyTls};
use ou_config::{AppConfig, AppRole, DatastoreConfig, EnvSource};
use ou_runtime::StartupGate;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};
use tokio::sync::watch;

use crate::migrate::{clickhouse_client, postgres_options};

/// How long one attempt to reach Valkey or ClickHouse may take.
const ATTEMPT_WAIT: Duration = Duration::from_secs(5);

/// Where the server hears of a boot that cannot go on.
pub(crate) type Fatal = Option<watch::Sender<Option<String>>>;

/// Whether this process waits for ClickHouse as it starts: every role but
/// those that keep working without it - ingest, which buffers what it takes
/// in, and the status pages - and where `CLICKHOUSE_CONNECT_NON_FATAL` is
/// true (Node's `AppRole.isClickhouseConnectNonFatal`). One that applies the
/// migrations as it starts waits for it all the same: they bring ClickHouse's
/// tables to this release's too.
pub(crate) fn waits_for_clickhouse(config: &AppConfig, env: &EnvSource) -> bool {
    if config.run_database_migrations_on_boot {
        return true;
    }
    let mut warnings = Vec::new();
    let non_fatal = env.parse_bool("CLICKHOUSE_CONNECT_NON_FATAL", false, false, &mut warnings);
    !(non_fatal || matches!(config.role, AppRole::Ingest | AppRole::StatusPage))
}

/// The boot step that waits for PostgreSQL.
pub(crate) fn postgres_step(env: &EnvSource, wait: DatastoreWait, fatal: Fatal) -> BootStep {
    let settings = DatastoreConfig::from_env(env).postgres;
    let target = format!("{}:{}", settings.host, settings.port);
    let limit = Duration::from_millis(settings.connect_timeout_ms.max(1));
    let options = postgres_options(&settings);
    step(Datastore::Postgres, target, wait, fatal, move || {
        ask_postgres(options.clone(), limit)
    })
}

/// The boot step that waits for ClickHouse.
pub(crate) fn clickhouse_step(env: &EnvSource, wait: DatastoreWait, fatal: Fatal) -> BootStep {
    let settings = DatastoreConfig::from_env(env).clickhouse;
    let target = valkey_endpoint_label(&settings.url);
    step(Datastore::ClickHouse, target, wait, fatal, move || {
        let settings = settings.clone();
        async move {
            let client = clickhouse_client(&settings)
                .map_err(|err| DatastoreFailure::of_message(Datastore::ClickHouse, &err))?;
            // Outside OneUptime's database, which the migrations may yet make.
            let ask = client.execute_on_server("SELECT 1");
            match tokio::time::timeout(ATTEMPT_WAIT, ask).await {
                Ok(answer) => answer
                    .map(drop)
                    .map_err(|err| DatastoreFailure::of_clickhouse(&err)),
                Err(_) => Err(no_answer(Datastore::ClickHouse)),
            }
        }
    })
}

/// Waits for the Valkey at `url`, which `gate` names meanwhile.
pub(crate) async fn wait_for_valkey(
    url: &str,
    tls: &ValkeyTls,
    wait: DatastoreWait,
    gate: &StartupGate,
) -> Result<(), String> {
    let target = valkey_endpoint_label(url);
    let name = Datastore::Valkey.name();
    gate.set_waiting_for(format!("{name} ({target})"));
    wait.until_it_answers(
        Datastore::Valkey,
        &target,
        HintOptions::of_valkey_url(url),
        || async {
            let connect = ValkeyCacheBackend::connect_with_tls(url, tls);
            match tokio::time::timeout(ATTEMPT_WAIT, connect).await {
                Ok(connected) => connected
                    .map(drop)
                    .map_err(|err| DatastoreFailure::of_valkey(&err)),
                Err(_) => Err(no_answer(Datastore::Valkey)),
            }
        },
        |cause| gate.set_waiting_for(format!("{name} ({target}): {cause}")),
    )
    .await
    .map_err(WaitEnded::into_message)
}

/// The step that asks `attempt` until `datastore`, at `target`, answers. What
/// waiting cannot help - a failure that cannot be placed, after three more
/// tries, or the end of the time `DATASTORE_BOOT_WAIT_TIMEOUT_MS` gives - ends
/// the process, as Node's boot ended, and Docker or Kubernetes starts it again.
fn step<F, Fut>(
    datastore: Datastore,
    target: String,
    wait: DatastoreWait,
    fatal: Fatal,
    attempt: F,
) -> BootStep
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), DatastoreFailure>> + Send + 'static,
{
    let name = format!("{} ({target})", datastore.name());
    let waited_for = name.clone();
    BootStep::saying(name, move |progress: BootProgress| {
        let (attempt, target, fatal) = (attempt.clone(), target.clone(), fatal.clone());
        let waited_for = waited_for.clone();
        async move {
            let answered = wait
                .until_it_answers(
                    datastore,
                    &target,
                    HintOptions::default(),
                    attempt,
                    |cause| {
                        progress.waits_for(format!("{waited_for}: {cause}"));
                    },
                )
                .await;
            match answered {
                Ok(()) => Ok(format!("{waited_for} answers")),
                Err(ended) => {
                    let message = ended.into_message();
                    if let Some(fatal) = &fatal {
                        fatal.send_replace(Some(message.clone()));
                    }
                    Err(message)
                }
            }
        }
    })
}

async fn ask_postgres(options: PgConnectOptions, limit: Duration) -> Result<(), DatastoreFailure> {
    let ask = async {
        let mut connection = PgConnection::connect_with(&options).await?;
        sqlx::query("SELECT 1").execute(&mut connection).await?;
        connection.close().await
    };
    match tokio::time::timeout(limit, ask).await {
        Ok(answer) => answer.map_err(|err| DatastoreFailure::of_postgres(&err)),
        Err(_) => Err(no_answer(Datastore::Postgres)),
    }
}

fn no_answer(datastore: Datastore) -> DatastoreFailure {
    DatastoreFailure::of_message(datastore, "it did not answer in time")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(role: AppRole, pairs: &[(&str, &str)]) -> Result<bool, Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs(pairs.iter().copied());
        let config = AppConfig::from_env(&env, Some(role), Some(3000))?;
        Ok(waits_for_clickhouse(&config, &env))
    }

    /// As Node's BootStatus waited: every role but ingest and the status
    /// pages, unless CLICKHOUSE_CONNECT_NON_FATAL says not to, and every one
    /// that applies the migrations.
    #[test]
    fn clickhouse_is_waited_for_where_node_waited_for_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let no_migrations = [("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false")];
        for role in [
            AppRole::All,
            AppRole::Api,
            AppRole::TelemetryWriter,
            AppRole::Worker,
            AppRole::CriticalWorker,
        ] {
            assert!(waits(role, &no_migrations)?, "{role:?}");
            assert!(
                !waits(
                    role,
                    &[
                        ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
                        ("CLICKHOUSE_CONNECT_NON_FATAL", "true"),
                    ]
                )?,
                "{role:?}"
            );
        }
        for role in [AppRole::Ingest, AppRole::StatusPage] {
            assert!(!waits(role, &no_migrations)?, "{role:?}");
            assert!(
                waits(role, &[("RUN_DATABASE_MIGRATIONS_ON_BOOT", "true")])?,
                "{role:?}"
            );
        }
        Ok(())
    }
}
