//! OneUptime Health's ping of PostgreSQL, ClickHouse and Valkey, and what the
//! datastore's finding says when it does not answer (#14399, Node's
//! `DatastoreErrorReadings.ts` and `DatastoreErrors.ts`): a changed password, a
//! host name that does not resolve, `max_connections` used up and OneUptime's
//! own pool held by slow queries each need another fix.
//!
//! A pool full while the ping waits is the `postgres` finding, as in Node,
//! and PostgreSQL's health is then read through a connection of the check's
//! own (`postgres_health::read_postgres_health_outside_pool`). Node also said
//! `postgres-pool-exhausted` when queries waited for a connection of the pool
//! as the check began and as it ended, while PostgreSQL answered, with how
//! many waited (#12767). That cannot apply on this server: sqlx's pool keeps
//! no count of the queries that wait for one of its connections, and the
//! finding's words are that count (#15684).

use std::fmt;
use std::future::Future;
use std::time::Duration;

use ou_config::setup::InstallKind;
use sqlx::{Connection, PgConnection, PgPool};

use crate::datastore_failure::{Datastore, DatastoreFailure, DatastoreFailureKind};
use crate::health_catalogue::{catalogue, finding, HealthFinding};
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

/// Asks PostgreSQL through OneUptime's pool. A pool with no idle connection -
/// all are in use, or it has none, as once PostgreSQL went away - waits for
/// one, and tries a connection that is refused again and again, so its ping
/// says only that it got no answer. So meanwhile a connection of the check's
/// own asks PostgreSQL beside it, as Node's doctor connection did, and says
/// why PostgreSQL does not answer, or that it does while the pool is full.
pub(crate) async fn ping_postgres(pool: &PgPool) -> Result<(), PingFailure> {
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
    let (asked, outside) = tokio::join!(
        ping(
            sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool),
            DatastoreFailure::of_postgres,
        ),
        outside
    );
    let failure = match asked {
        Ok(_) => return Ok(()),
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
