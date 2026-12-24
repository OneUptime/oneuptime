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
use ou_db_pg::pooler::ask_as_the_server_does;
use ou_runtime::StartupGate;
use sqlx::postgres::PgConnectOptions;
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
    let env = env.clone();
    step(Datastore::Postgres, target, wait, fatal, move || {
        // With the password its file holds by now.
        let settings = DatastoreConfig::from_env(&env).postgres;
        ask_postgres(postgres_options(&settings), limit)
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

/// Asks PostgreSQL as the server will: a pooler that keeps no prepared statements fails here,
/// with what to set.
pub(crate) async fn ask_postgres(
    options: PgConnectOptions,
    limit: Duration,
) -> Result<(), DatastoreFailure> {
    match tokio::time::timeout(limit, ask_as_the_server_does(&options)).await {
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
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use ou_app::boot::{self, BootPolicy};
    use ou_testkit::{or_skip, TestPgDatabase, TestPgRole};
    use tokio::net::TcpListener;
    use url::Url;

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

    #[tokio::test]
    async fn clickhouse_step_succeeds_fails_fatal_and_ask_postgres_times_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        // 1. ClickHouse answers 200 OK -> boot opens cleanly.
        let ok_listener = TcpListener::bind("127.0.0.1:0").await?;
        let ok_port = ok_listener.local_addr()?.port();
        let ok_server = tokio::spawn(async move {
            let _ = axum::serve(
                ok_listener,
                Router::new().route("/", post(|| async { (StatusCode::OK, "1\n") })),
            )
            .await;
        });
        let ok_env = EnvSource::from_pairs([
            ("CLICKHOUSE_HOST", "127.0.0.1".to_string()),
            ("CLICKHOUSE_PORT", ok_port.to_string()),
            ("DATASTORE_BOOT_WAIT_TIMEOUT_MS", "2000".to_string()),
        ]);
        let (fatal_tx, fatal_rx) = watch::channel(None);
        let ok_step = clickhouse_step(&ok_env, DatastoreWait::from_env(&ok_env), Some(fatal_tx));
        let boot = boot::start(
            vec![ok_step],
            BootPolicy {
                first_retry: Duration::from_millis(10),
                longest_retry: Duration::from_millis(20),
            },
            "OneUptime".to_string(),
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            while boot.waiting_for().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert!(fatal_rx.borrow().is_none());
        ok_server.abort();

        // 2. ClickHouse connection refused -> hits DatastoreFailure::of_clickhouse + fatal channel in 50ms.
        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed_listener.local_addr()?.port();
        drop(closed_listener);
        let err_env = EnvSource::from_pairs([
            ("CLICKHOUSE_HOST", "127.0.0.1".to_string()),
            ("CLICKHOUSE_PORT", closed_port.to_string()),
            ("DATASTORE_BOOT_WAIT_TIMEOUT_MS", "50".to_string()),
        ]);
        let (err_fatal_tx, mut err_fatal_rx) = watch::channel(None);
        let err_step = clickhouse_step(
            &err_env,
            DatastoreWait::from_env(&err_env),
            Some(err_fatal_tx),
        );
        let _err_boot = boot::start(
            vec![err_step],
            BootPolicy {
                first_retry: Duration::from_millis(10),
                longest_retry: Duration::from_millis(20),
            },
            "OneUptime".to_string(),
        );
        tokio::time::timeout(
            Duration::from_secs(5),
            err_fatal_rx.wait_for(Option::is_some),
        )
        .await??;
        assert!(err_fatal_rx.borrow().is_some());

        // 3. Invalid ClickHouse URL hits client creation failure branch on attempt 1 immediately.
        let bad_env = EnvSource::from_pairs([
            ("CLICKHOUSE_HOST", "invalid host with spaces".to_string()),
            ("DATASTORE_BOOT_WAIT_TIMEOUT_MS", "50".to_string()),
        ]);
        let (bad_fatal_tx, _bad_fatal_rx) = watch::channel(None);
        let bad_step = clickhouse_step(
            &bad_env,
            DatastoreWait::from_env(&bad_env),
            Some(bad_fatal_tx),
        );
        let bad_boot = boot::start(
            vec![bad_step],
            BootPolicy {
                first_retry: Duration::from_millis(10),
                longest_retry: Duration::from_millis(20),
            },
            "OneUptime".to_string(),
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if bad_boot.waiting_for().is_some_and(|msg| msg.contains(": ")) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;

        // 4. ask_postgres against a silent TCP peer times out and returns no_answer.
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let silent_port = silent.local_addr()?.port();
        let silent_task = tokio::spawn(async move {
            let _held = silent.accept().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let pg_opts = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(silent_port)
            .username("postgres");
        let pg_err = ask_postgres(pg_opts, Duration::from_millis(30))
            .await
            .err()
            .ok_or("expected postgres timeout")?;
        assert_eq!(pg_err, no_answer(Datastore::Postgres));
        silent_task.abort();

        Ok(())
    }

    /// A server that starts while PostgreSQL's password is rotated takes the new one once its
    /// file holds it (#17484).
    #[tokio::test]
    async fn the_wait_for_postgresql_takes_the_password_its_file_comes_to_hold(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let role = or_skip!(TestPgRole::create("the-second-password").await?);
        let db = or_skip!(TestPgDatabase::create_empty().await?);
        let url = Url::parse(db.url())?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("password");
        std::fs::write(&file, "the-first-password")?;
        let mut env = EnvSource::from_pairs([
            ("DATABASE_HOST", url.host_str().unwrap_or_default()),
            ("DATABASE_PORT", &url.port().unwrap_or(5432).to_string()),
            ("DATABASE_USERNAME", role.name()),
            ("DATABASE_PASSWORD_FILE", &file.to_string_lossy()),
            ("DATABASE_NAME", db.name()),
        ]);
        env.expand_secret_files()?;
        let step = postgres_step(&env, DatastoreWait::from_env(&env), None);
        let boot = boot::start(vec![step], BootPolicy::default(), "OneUptime".to_string());
        let pause = || tokio::time::sleep(Duration::from_millis(20));
        tokio::time::timeout(Duration::from_secs(60), async {
            while !boot.waiting_for().is_some_and(|why| why.contains(": ")) {
                pause().await;
            }
            std::fs::write(&file, "the-second-password")?;
            while boot.waiting_for().is_some() {
                pause().await;
            }
            Ok(())
        })
        .await?
    }
}
