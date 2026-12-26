//! OneUptime Health's ping of PostgreSQL, ClickHouse and Valkey, and what the
//! datastore's finding says when it does not answer (#14399, Node's
//! `DatastoreErrorReadings.ts` and `DatastoreErrors.ts`): a changed password, a
//! host name that does not resolve, `max_connections` used up and OneUptime's
//! own pool held by slow queries each need another fix.
//!
//! A pool full while the ping waits past its deadline is the `postgres`
//! finding, as in Node, and PostgreSQL's health is then read through a
//! connection of the check's own
//! (`postgres_health::read_postgres_health_outside_pool`). A pool full as the
//! ping began and as it ended, while the ping got a connection in time, is
//! `postgres-pool-exhausted` (#12767, #15684): worth a look, with how long the
//! ping's own query waited for its connection.
//!
//! Node said how many queries waited for a connection, node-postgres'
//! `waitingCount`, as its check began and as it ended. sqlx's pool keeps no
//! such count: it says how many connections it has open (`size`) and how many
//! of them are idle (`num_idle`), and nothing of the queries queued for one.
//! So this server says the pool was full - every connection it may open in
//! use, none idle - as the ping began and as it ended, and how long a new
//! query, the ping's own, waited for one: that one difference from Node's
//! words.

use std::fmt;
use std::future::Future;
use std::time::{Duration, Instant};

use ou_config::setup::InstallKind;
use sqlx::{Connection, PgConnection, PgPool};

use crate::datastore_failure::{Datastore, DatastoreFailure, DatastoreFailureKind};
use crate::health_catalogue::{catalogue, finding, length_of_time, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// How long a datastore may take to answer (`INSTALLATION_HEALTH_PING_DEADLINE_IN_MS`).
const PING_DEADLINE: Duration = Duration::from_secs(3);

/// How long a connection of the check's own to PostgreSQL may take: it
/// answers before the ping's deadline (`POSTGRES_DOCTOR_CONNECTION_TIMEOUT_IN_MS`).
pub(crate) const OWN_CONNECTION_DEADLINE: Duration = Duration::from_millis(2_500);

/// Why a datastore did not answer its ping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PingFailure {
    /// It took longer than [`PING_DEADLINE`].
    Slow,
    /// PostgreSQL answers, and OneUptime's pool has no connection to ask it on.
    PoolFull {
        /// The connections this process may open.
        max: u32,
    },
    /// Its error.
    Failed(DatastoreFailure),
}

impl fmt::Display for PingFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Slow => write!(f, "no answer within {} s", PING_DEADLINE.as_secs()),
            Self::PoolFull { max } => write!(f, "all {max} connections of the pool are in use"),
            Self::Failed(failure) => write!(f, "{}", failure.error),
        }
    }
}

/// Asks a datastore something it answers at once.
pub(crate) async fn ping<T, E>(
    ask: impl Future<Output = Result<T, E>>,
    why: impl Fn(&E) -> DatastoreFailure,
) -> Result<T, PingFailure> {
    within(PING_DEADLINE, ask, why).await
}

/// What `ask` answers within `deadline`, or why not.
async fn within<T, E>(
    deadline: Duration,
    ask: impl Future<Output = Result<T, E>>,
    why: impl Fn(&E) -> DatastoreFailure,
) -> Result<T, PingFailure> {
    match tokio::time::timeout(deadline, ask).await {
        Ok(answer) => answer.map_err(|err| PingFailure::Failed(why(&err))),
        Err(_) => Err(PingFailure::Slow),
    }
}

/// How long the ping waits, once it gave back its connection, for a query
/// queued behind it to take that connection: a query that waited takes it at
/// once, and the pool is full again.
const RETURNED_CONNECTION_TAKEN_WITHIN: Duration = Duration::from_millis(100);

/// Whether OneUptime's pool is full: every connection this process may open
/// is open, and none of them is idle, so a new query waits for one.
fn is_pool_full(pool: &PgPool) -> bool {
    pool.num_idle() == 0 && pool.size() >= pool.options().get_max_connections()
}

/// OneUptime's pool as the ping of PostgreSQL saw it, when PostgreSQL answered
/// it in time: full as the ping began and as it ended, and how long its own
/// query waited for a connection (#15684). Node counted the queries that
/// waited (`waitingCount`); sqlx counts none, so a new query's wait, the
/// ping's own, stands for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FullPool {
    /// The connections this process may open.
    pub max: u32,
    /// How long the ping's query waited for a connection.
    pub waited: Duration,
}

impl FullPool {
    /// `postgres-pool-exhausted`: worth a look, at what holds the connections.
    pub(crate) fn finding(&self, install_kind: InstallKind) -> HealthFinding {
        // Said in whole seconds, as long as it may have been: a wait shorter
        // than a second is "up to 1 second".
        let seconds = self.waited.as_secs_f64().ceil().max(1.0);
        finding(
            "postgres-pool-exhausted",
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .admin_path(catalogue().admin_path("postgres"))
        .value("max", self.max.to_string())
        .plural("waited", length_of_time(seconds))
        .build()
    }
}

/// Asks PostgreSQL through OneUptime's pool, and says whether the pool was
/// full as the ping began and as it ended while it got a connection in time
/// ([`FullPool`]). A pool with no idle connection - all are in use, or it has
/// none, as once PostgreSQL went away - waits for one, and tries a connection
/// that is refused again and again, so its ping says only that it got no
/// answer. So meanwhile a connection of the check's own asks PostgreSQL beside
/// it, as Node's doctor connection did, and says why PostgreSQL does not
/// answer, or that it does while the pool is full.
pub(crate) async fn ping_postgres(pool: &PgPool) -> Result<Option<FullPool>, PingFailure> {
    let max = pool.options().get_max_connections();
    let asks_outside = pool.num_idle() == 0;
    let is_full = asks_outside && pool.size() >= max;
    let outside = async {
        if !asks_outside {
            return None;
        }
        let options = pool.connect_options();
        let own = async {
            let mut connection = PgConnection::connect_with(&options).await?;
            sqlx::query("SELECT 1").execute(&mut connection).await?;
            connection.close().await
        };
        Some(within(OWN_CONNECTION_DEADLINE, own, DatastoreFailure::of_postgres).await)
    };
    // The ping's own query: how long it waited for a connection, then its answer.
    let ask = async {
        let asked_at = Instant::now();
        let mut connection = pool.acquire().await?;
        let waited = asked_at.elapsed();
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&mut *connection)
            .await?;
        // Given back at once, so a query queued behind the ping takes it.
        connection.return_to_pool().await;
        Ok::<Duration, sqlx::Error>(waited)
    };
    let (asked, outside) = tokio::join!(ping(ask, DatastoreFailure::of_postgres), outside);
    let failure = match asked {
        Ok(waited) if is_full => {
            return Ok(still_full_after_the_ping(pool)
                .await
                .then_some(FullPool { max, waited }));
        }
        Ok(_) => return Ok(None),
        Err(failure) => failure,
    };
    let is_untold = match &failure {
        PingFailure::Slow => true,
        PingFailure::Failed(failure) => failure.kind == DatastoreFailureKind::Unreachable,
        PingFailure::PoolFull { .. } => false,
    };
    match outside {
        // PostgreSQL answers, and every connection of the pool was in use.
        Some(Ok(())) if is_full => Err(PingFailure::PoolFull { max }),
        // Why PostgreSQL turned the check's own connection away.
        Some(Err(own)) if is_untold => Err(own),
        _ => Err(failure),
    }
}

/// Whether the pool is full again once the ping gave back its connection: a
/// query queued behind the ping takes it within
/// [`RETURNED_CONNECTION_TAKEN_WITHIN`], and with none queued it stays idle.
async fn still_full_after_the_ping(pool: &PgPool) -> bool {
    let deadline = Instant::now() + RETURNED_CONNECTION_TAKEN_WITHIN;
    loop {
        if is_pool_full(pool) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl PingFailure {
    /// Whether a full disk explains PostgreSQL not answering so
    /// (`STOPPED_BY_DISK_ERRORS`): nothing listens, nothing answers, it is
    /// starting or recovering, its disk is full, or it said something else.
    /// A pool that is full, a password refused or a host that does not
    /// resolve is not a disk's doing.
    pub(crate) fn is_explained_by_disk(&self) -> bool {
        match self {
            Self::Slow => true,
            Self::PoolFull { .. } => false,
            Self::Failed(failure) => matches!(
                failure.kind,
                DatastoreFailureKind::Refused
                    | DatastoreFailureKind::Unreachable
                    | DatastoreFailureKind::Starting
                    | DatastoreFailureKind::DiskFull
                    | DatastoreFailureKind::Unknown
            ),
        }
    }

    /// The finding of `datastore`, which did not answer: what happened, with
    /// its error's first line, and the fix for that on this install
    /// (`datastoreErrorFinding`). Something to fix, whatever the reason.
    pub(crate) fn finding(
        &self,
        datastore: Datastore,
        admin_path: &str,
        install_kind: InstallKind,
    ) -> HealthFinding {
        let catalogue = catalogue();
        let check = check_of(datastore);
        let mut built =
            finding(check, InstallationHealthLevel::Fix, install_kind).admin_path(admin_path);
        let (kind, fix) = match self {
            Self::Slow => {
                return built
                    .words(catalogue.sentence("slowPing"))
                    .fix(catalogue.sentence("slowPingFix"))
                    .value("datastore", datastore.name())
                    .plural(
                        "seconds",
                        catalogue.plural("seconds", PING_DEADLINE.as_secs()),
                    )
                    .build();
            }
            Self::PoolFull { max } => {
                built = built.value("max", max.to_string());
                (POOL_EXHAUSTED, format!("datastoreError.{POOL_EXHAUSTED}"))
            }
            Self::Failed(failure) => {
                let error = failure.error.trim().trim_end_matches('.');
                built = built
                    .value("datastore", datastore.name())
                    .value("error", if error.is_empty() { "-" } else { error });
                let kind = failure.kind.key();
                let fix = if failure.kind == DatastoreFailureKind::TooManyConnections {
                    format!("datastoreTooManyClients.{check}")
                } else {
                    format!("datastoreError.{kind}")
                };
                (kind, fix)
            }
        };
        built = built.words(catalogue.word(&format!("datastoreError.{kind}")));
        let fix = catalogue.install_words(&fix, install_kind);
        if fix.is_empty() {
            return built.build();
        }
        if !fix.contains("{{settings}}") {
            return built.fix(&fix).build();
        }
        // A fix that names settings this install has none of: what was always said.
        let settings =
            catalogue.install_words(&format!("datastoreSettings.{check}.{kind}"), install_kind);
        if settings.is_empty() {
            return built.build();
        }
        built.fix(&fix).value("settings", settings).build()
    }
}

/// The key of a pool that is full, in the catalogue.
const POOL_EXHAUSTED: &str = "pool-exhausted";

/// The datastore's `InstallationHealthCheck`, and its finding.
const fn check_of(datastore: Datastore) -> &'static str {
    match datastore {
        Datastore::Postgres => "postgres",
        Datastore::ClickHouse => "clickhouse",
        Datastore::Valkey => "valkey",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// A pool full as the ping began and as it ended, its own query waiting
    /// for a connection while PostgreSQL answers, is `postgres-pool-exhausted`
    /// (#12767, #15684), against a real PostgreSQL (`OU_TEST_PG_URL`; skipped
    /// without it): of a pool of two, one connection is held throughout and
    /// the other taken in turn by a query that keeps coming back, so the ping
    /// waits for its turn and the query queued behind it takes the connection
    /// the ping gives back. A pool with a connection to spare says nothing.
    #[tokio::test]
    async fn a_pool_full_as_the_ping_began_and_ended_is_worth_a_look(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let options = (*pool.connect_options()).clone();

        let roomy = PgPoolOptions::new()
            .max_connections(2)
            .connect_lazy_with(options.clone());
        assert_eq!(ping_postgres(&roomy).await, Ok(None));
        roomy.close().await;

        let full = PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(10))
            .connect_lazy_with(options);
        let held = full.acquire().await?;
        let stop = Arc::new(AtomicBool::new(false));
        let busy = {
            let full = full.clone();
            let stop = Arc::clone(&stop);
            tokio::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    let _ = sqlx::query("SELECT pg_sleep(0.2)").execute(&full).await;
                }
            })
        };
        // Until the query that keeps coming back holds the other connection.
        let filled_by = Instant::now() + Duration::from_secs(10);
        while !is_pool_full(&full) && Instant::now() < filled_by {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(is_pool_full(&full), "the pool never filled");

        let seen = ping_postgres(&full).await;
        stop.store(true, Ordering::SeqCst);
        busy.await?;
        drop(held);
        full.close().await;

        let Ok(Some(full_pool)) = seen else {
            return Err(
                format!("expected the pool full as the ping began and ended: {seen:?}").into(),
            );
        };
        assert_eq!(full_pool.max, 2);
        assert!(
            full_pool.waited > Duration::ZERO && full_pool.waited < PING_DEADLINE,
            "{:?}",
            full_pool.waited
        );
        let found = full_pool.finding(InstallKind::DockerCompose);
        assert_eq!(
            (found.id.as_str(), found.level),
            ("postgres-pool-exhausted", InstallationHealthLevel::Warn)
        );
        assert_eq!(
            found.sentence,
            "OneUptime's PostgreSQL pool was full as this check began and as it ended: all 2 connections this process may open were in use, and a new query waited up to 1 second for one."
        );
        assert!(found
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("DATABASE_MAX_OPEN_CONNECTIONS")));
        Ok(())
    }

    /// The wait is said in whole seconds, as long as it may have been.
    #[test]
    fn a_full_pool_says_its_wait_in_whole_seconds_rounded_up() {
        let said = |waited: Duration| {
            FullPool { max: 50, waited }
                .finding(InstallKind::Kubernetes)
                .sentence
        };
        assert!(said(Duration::from_millis(40))
            .ends_with("and a new query waited up to 1 second for one."));
        assert!(said(Duration::from_millis(1_400))
            .ends_with("and a new query waited up to 2 seconds for one."));
        assert!(said(Duration::from_millis(3_000)).contains("all 50 connections"));
    }

    fn of(datastore: Datastore, message: &str, install: InstallKind) -> HealthFinding {
        PingFailure::Failed(DatastoreFailure::of_message(datastore, message)).finding(
            datastore,
            "/admin/health",
            install,
        )
    }

    #[test]
    fn a_changed_password_names_the_settings_of_this_install() {
        let refused = "WRONGPASS invalid username-password pair or user is disabled.";
        let found = of(Datastore::Valkey, refused, InstallKind::DockerCompose);
        assert_eq!(found.id, "valkey");
        assert_eq!(
            found.sentence,
            "Valkey authentication failed: it turned down the user name or password OneUptime connects with (WRONGPASS invalid username-password pair or user is disabled)."
        );
        assert_eq!(
            found.fix_sentence.as_deref(),
            Some("Set VALKEY_USERNAME, VALKEY_PASSWORD in config.env to the user name and password Valkey holds, then run npm start.")
        );
        let found = of(Datastore::Valkey, refused, InstallKind::Kubernetes);
        assert!(found
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("valkey.auth.password")));
    }

    #[test]
    fn each_kind_of_failure_has_its_words_and_its_fix_on_every_install() {
        use DatastoreFailureKind as Kind;
        for datastore in [
            Datastore::Postgres,
            Datastore::ClickHouse,
            Datastore::Valkey,
        ] {
            for kind in [
                Kind::Refused,
                Kind::Unreachable,
                Kind::HostNotFound,
                Kind::Tls,
                Kind::Authentication,
                Kind::DatabaseMissing,
                Kind::TooManyConnections,
                Kind::Starting,
                Kind::DiskFull,
                Kind::Unknown,
            ] {
                for install in [
                    InstallKind::DockerCompose,
                    InstallKind::DockerComposeQuickstart,
                    InstallKind::Kubernetes,
                    InstallKind::Unknown,
                ] {
                    let failure = DatastoreFailure {
                        kind,
                        in_short: "it failed",
                        reason: "it failed".to_string(),
                        code: None,
                        error: "it failed".to_string(),
                    };
                    let found =
                        PingFailure::Failed(failure).finding(datastore, "/admin/health", install);
                    for said in [
                        found.sentence.as_str(),
                        found.fix_sentence.as_deref().unwrap_or_default(),
                    ] {
                        assert!(
                            !said.is_empty() && !said.contains("{{"),
                            "{datastore:?} {kind:?} {install:?}: {said}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_full_pool_and_a_slow_answer_say_which() {
        let full = PingFailure::PoolFull { max: 20 }.finding(
            Datastore::Postgres,
            "/admin/health",
            InstallKind::DockerCompose,
        );
        assert!(full
            .sentence
            .contains("all 20 connections this process may open"));
        assert!(full
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("DATABASE_MAX_OPEN_CONNECTIONS in config.env")));

        let slow =
            PingFailure::Slow.finding(Datastore::ClickHouse, "/admin/health", InstallKind::Unknown);
        assert_eq!(
            slow.sentence,
            "ClickHouse took more than 3 seconds to answer a ping."
        );
    }
}
