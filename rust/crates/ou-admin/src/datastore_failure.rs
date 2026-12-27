//! Why PostgreSQL, Valkey or ClickHouse did not answer, in words someone can
//! act on (#14399, Node's `DatastoreFailure.ts`).
//!
//! One that is still starting, one that is not there, one reached with a
//! wrong password and one that needs TLS all look the same as "could not
//! connect". Here a failed attempt is sorted into what it is, and each comes
//! with the setting to check. The server says it as it starts
//! ([`waiting_line`]), in the line `npm run doctor` and the Helm chart's
//! diagnose.sh read, and OneUptime Health says it in the datastore's finding.
//!
//! It reads the codes the clients give - PostgreSQL's SQLSTATE, the error of a
//! socket, the prefix of a Valkey error reply, ClickHouse's error code - and
//! the words of the errors that carry none. One it cannot place is
//! [`DatastoreFailureKind::Unknown`]: a bug, or a migration that fails, is no
//! datastore that is away.

use std::error::Error;
use std::io::ErrorKind;
use std::time::Duration;

use ou_cache::CacheError;
use ou_db_ch::ClickHouseError;
use ou_db_pg::pooler::{is_prepared_statement_lost, KEEPS_NO_PREPARED_STATEMENTS};
use ou_db_pg::tls::tls_error;
use ou_log_redaction::scrub_secrets_from_message;

/// At most this much of an error is said: the log has the rest.
const MAX_LINE_CHARS: usize = 300;
/// The errors inside an error that are read, at most.
const MAX_ERRORS_READ: usize = 12;

/// A datastore the server needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datastore {
    /// PostgreSQL.
    Postgres,
    /// Valkey.
    Valkey,
    /// ClickHouse.
    ClickHouse,
}

impl Datastore {
    /// Its name, as the wait line and the findings say it (`DATASTORE_NAMES`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Valkey => "Valkey",
            Self::ClickHouse => "ClickHouse",
        }
    }
}

/// What a failed attempt to reach a datastore was (`DatastoreFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatastoreFailureKind {
    /// Nothing listens at its host and port.
    Refused,
    /// A timeout, a connection closed, a network that cannot be reached.
    Unreachable,
    /// Its host name does not resolve.
    HostNotFound,
    /// TLS could not be set up.
    Tls,
    /// This server refused its certificate.
    Certificate(CertificateFault),
    /// It turned down the user name or the password.
    Authentication,
    /// It has no database by the name OneUptime uses.
    DatabaseMissing,
    /// It has as many clients as it allows.
    TooManyConnections,
    /// A connection pooler in front of it keeps no prepared statements.
    NoPreparedStatements,
    /// It is starting up or recovering.
    Starting,
    /// It cannot write to its disk.
    DiskFull,
    /// None of these.
    Unknown,
}

/// What is wrong with the certificate of a datastore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateFault {
    /// No CA this server trusts signed it.
    Signer,
    /// It is for another host.
    Name,
    /// It has expired, or is not valid yet.
    Dates,
    /// The CA that signed it has expired, or is not valid yet.
    DatesOfCa,
    /// The CA that signed it may not sign for servers.
    RightsOfCa,
    /// The CA that signed it may not sign for a name it holds.
    NamesOfCa,
    /// It is not made for a server.
    Usage,
}

impl DatastoreFailureKind {
    /// Its key in the health catalogue (`InstallationHealthDatastoreErrorKind`).
    pub const fn key(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::HostNotFound => "host-not-found",
            Self::Tls | Self::Certificate(_) => "tls",
            Self::Authentication => "authentication",
            Self::DatabaseMissing => "database-missing",
            Self::TooManyConnections => "too-many-connections",
            Self::Starting => "starting",
            Self::DiskFull => "disk-full",
            // Health says its error, which names what to set.
            Self::NoPreparedStatements | Self::Unknown => "unknown",
        }
    }

    const fn reason(self) -> &'static str {
        match self {
            Self::Refused => "connection refused",
            Self::Unreachable => "no connection",
            Self::HostNotFound => "host name not found",
            Self::Tls | Self::Certificate(_) => "TLS failed",
            Self::Authentication => "authentication failed",
            Self::DatabaseMissing => "database does not exist",
            Self::TooManyConnections => "too many connections",
            Self::NoPreparedStatements => {
                "the connection pooler in front of it does not keep prepared statements"
            }
            Self::Starting => "still starting",
            Self::DiskFull => "disk full",
            Self::Unknown => "unexpected error",
        }
    }

    const fn is_of_tls(self) -> bool {
        matches!(self, Self::Tls | Self::Certificate(_))
    }
}

/// Why a datastore did not answer (`DatastoreFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreFailure {
    /// What it was.
    pub kind: DatastoreFailureKind,
    /// What went wrong, in this server's own words alone: for an answer that anybody may read.
    pub in_short: &'static str,
    /// What went wrong, in a few words, with what the datastore's client said where those are
    /// not enough: "authentication failed".
    pub reason: String,
    /// The code it came with, when there is one: WRONGPASS, 28P01, ECONNREFUSED.
    pub code: Option<String>,
    /// The first line of its error, without a secret.
    pub error: String,
}

impl DatastoreFailure {
    /// Why PostgreSQL did not answer.
    pub fn of_postgres(error: &sqlx::Error) -> Self {
        let chain =
            tls_error(error).map_or_else(|| messages_of(error), |refusal| vec![refusal.in_full()]);
        let code = match error {
            sqlx::Error::Database(refusal) => refusal.code().map(|code| code.to_string()),
            _ => None,
        };
        let found = match error {
            sqlx::Error::Database(_) => code.as_deref().and_then(|code| of_sqlstate(code, &chain)),
            sqlx::Error::Io(cause) => of_io(cause),
            sqlx::Error::PoolTimedOut => Some(Found::with(
                DatastoreFailureKind::Unreachable,
                "no answer in time",
                None,
            )),
            sqlx::Error::Tls(_) => chain.last().map(|said| {
                let found = of_words(said).filter(|found| found.kind.is_of_tls());
                found.unwrap_or_else(|| Found::of_tls(said))
            }),
            _ => None,
        };
        let mut failure = Self::sorted(Datastore::Postgres, found, &chain);
        if failure.kind == DatastoreFailureKind::NoPreparedStatements {
            failure.error = KEEPS_NO_PREPARED_STATEMENTS.to_string();
        }
        failure
    }

    /// Why ClickHouse did not answer.
    pub fn of_clickhouse(error: &ClickHouseError) -> Self {
        let chain = messages_of(error);
        Self::sorted(Datastore::ClickHouse, None, &chain)
    }

    /// Why Valkey did not answer.
    pub fn of_valkey(error: &CacheError) -> Self {
        let chain = messages_of(error);
        Self::sorted(Datastore::Valkey, None, &chain)
    }

    /// Why `datastore` did not answer, from what its client said of it.
    pub fn of_message(datastore: Datastore, message: &str) -> Self {
        Self::sorted(datastore, None, &[message.to_string()])
    }

    /// `found`, else what the errors' words say, else one that cannot be placed.
    fn sorted(datastore: Datastore, found: Option<Found>, chain: &[String]) -> Self {
        let found = found.or_else(|| {
            chain.iter().find_map(|message| {
                let of_clickhouse = (datastore == Datastore::ClickHouse)
                    .then(|| of_clickhouse_message(message))
                    .flatten();
                of_clickhouse.or_else(|| of_words(message))
            })
        });
        // The innermost says what happened: those around it, what was tried.
        let error = chain
            .iter()
            .rev()
            .map(|message| first_line(message))
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        match found {
            Some(found) => Self {
                kind: found.kind,
                in_short: found.reason,
                reason: match &found.detail {
                    Some(detail) => {
                        format!(
                            "{}: {}",
                            found.reason,
                            without_sentences(&first_line(detail))
                        )
                    }
                    None => found.reason.to_string(),
                },
                code: found.code,
                error: if error.is_empty() {
                    found.reason.to_string()
                } else {
                    error
                },
            },
            None => {
                let kind = DatastoreFailureKind::Unknown;
                let line = without_sentences(&error);
                Self {
                    kind,
                    in_short: kind.reason(),
                    reason: if line.is_empty() {
                        kind.reason().to_string()
                    } else {
                        format!("{}: {line}", kind.reason())
                    },
                    code: None,
                    error,
                }
            }
        }
    }

    /// Whether waiting can help: the datastore is away, still starting, full,
    /// or turns this process away (`isWorthWaitingFor`).
    pub fn is_worth_waiting_for(&self) -> bool {
        self.kind != DatastoreFailureKind::Unknown
    }

    /// Whether TLS to the datastore cannot be made as it and the settings are: this server
    /// refuses its certificate, or they have no cipher in common. A connection that was only cut
    /// off may stand the next time.
    pub fn is_tls_refused(&self) -> bool {
        self.kind.is_of_tls() && self.code.as_deref() != Some(CUT_OFF)
    }

    /// Whether it is expected of a datastore whose container is still starting,
    /// rather than a setting or a disk to look at (`isTransientStartupFailure`).
    pub fn is_transient_at_startup(&self) -> bool {
        matches!(
            self.kind,
            DatastoreFailureKind::Starting
                | DatastoreFailureKind::Refused
                | DatastoreFailureKind::Unreachable
                | DatastoreFailureKind::HostNotFound
                | DatastoreFailureKind::TooManyConnections
        )
    }

    /// "authentication failed (WRONGPASS)": the reason and its code.
    pub fn describe(&self) -> String {
        match &self.code {
            Some(code) => format!("{} ({code})", self.reason),
            None => self.reason.clone(),
        }
    }
}

/// Which settings a hint names (`DatastoreHintOptions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HintOptions {
    /// Valkey is reached through its Sentinels (`VALKEY_SENTINELS`).
    pub is_sentinel: bool,
    /// Valkey is reached by the name Compose gives its own, which it starts
    /// only with the `ha` profile or a scale tier's (#17210).
    pub is_bundled: bool,
}

impl HintOptions {
    /// The hint options of the Valkey at `url`: through Sentinels where its
    /// scheme says so (`ou_cache::CacheMode`), or Compose's own by its name.
    pub fn of_valkey_url(url: &str) -> Self {
        let is_sentinel =
            url.starts_with("redis-sentinel://") || url.starts_with("rediss-sentinel://");
        let host = url::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
        Self {
            is_sentinel,
            is_bundled: !is_sentinel && matches!(host.as_deref(), Some("valkey" | "redis")),
        }
    }
}

/// The line the server logs while it waits for `datastore` at `target` as it
/// starts: which one, why it did not answer, what to check, and when it is
/// tried again (`DatastoreWait.ts`). `npm run doctor`
/// (`Scripts/Install/DatastoreWaitLine.js`) and the Helm chart's diagnose.sh
/// read it: the cause ends at the first ". ", and never holds one.
pub fn waiting_line(
    datastore: Datastore,
    target: &str,
    failure: &DatastoreFailure,
    retry: Duration,
    options: HintOptions,
) -> String {
    format!(
        "Waiting for {} at {target}: {}.{} Trying again in {} s.",
        datastore.name(),
        failure.describe(),
        with_hint(datastore, failure, options),
        retry.as_secs()
    )
}

/// " " and the setting to check, or "" when there is none, to end a sentence
/// about `failure` with.
pub fn with_hint(datastore: Datastore, failure: &DatastoreFailure, options: HintOptions) -> String {
    if let DatastoreFailureKind::Certificate(fault) = failure.kind {
        return format!(" {}", certificate_to_check(datastore, fault, options));
    }
    match setting_to_check(datastore, failure.kind, options) {
        "" => String::new(),
        hint => format!(" {hint}"),
    }
}

/// What to do about a certificate of `datastore` that is refused, with the one setting it is
/// about. What waits for the certificate to be made anew has a way out until then: the
/// datastore's own certificate, named as its CA, is trusted for itself.
fn certificate_to_check(
    datastore: Datastore,
    fault: CertificateFault,
    options: HintOptions,
) -> String {
    use CertificateFault as Fault;
    let name = datastore.name();
    let (host, ca) = match datastore {
        Datastore::Postgres => (
            "DATABASE_HOST in config.env (Helm: externalPostgres.host)",
            "DATABASE_SSL_CA in config.env (Helm: externalPostgres.ssl.ca)",
        ),
        Datastore::Valkey => (
            if options.is_sentinel {
                "VALKEY_SENTINELS in config.env (Helm: externalValkey.sentinel.nodes)"
            } else {
                "VALKEY_HOST in config.env (Helm: externalValkey.host)"
            },
            "VALKEY_TLS_CA in config.env (Helm: externalValkey.tls.ca)",
        ),
        Datastore::ClickHouse => (
            "CLICKHOUSE_HOST in config.env (Helm: externalClickhouse.host)",
            "CLICKHOUSE_TLS_CA in config.env (Helm: externalClickhouse.tls.ca)",
        ),
    };
    match fault {
        Fault::Signer => format!("Check {ca}: it has to hold the CA that signed {name}'s certificate, or that certificate itself if it is self-signed."),
        Fault::Name => format!("Check {host}: it has to be a name or an address that {name}'s certificate holds."),
        Fault::Dates => format!("Check the dates of {name}'s certificate, and renew it if this server's clock is right."),
        Fault::DatesOfCa => format!("Check the dates of the CA that signed {name}'s certificate, and renew it. Until then, put {name}'s own certificate in {ca}."),
        Fault::RightsOfCa => format!("Check that the CA that signed {name}'s certificate is marked as one (basicConstraints CA:TRUE), and make it anew if not. Until then, put {name}'s own certificate in {ca}."),
        Fault::NamesOfCa => format!("Check the names the CA that signed {name}'s certificate may sign for (nameConstraints), and make either anew if {name}'s is not one of them. Until then, put {name}'s own certificate in {ca}."),
        Fault::Usage => format!("Check what {name}'s certificate may be used for (extendedKeyUsage and keyUsage), and make one for a server (serverAuth)."),
    }
}

/// The setting to check, as a sentence; "" when there is none (`getHint`).
/// config.env's names, with the Helm chart's values in brackets.
pub const fn setting_to_check(
    datastore: Datastore,
    kind: DatastoreFailureKind,
    options: HintOptions,
) -> &'static str {
    use DatastoreFailureKind as Kind;
    match (datastore, kind) {
        (_, Kind::Starting | Kind::Unknown)
        | (Datastore::Valkey | Datastore::ClickHouse, Kind::NoPreparedStatements) => "",
        (Datastore::Postgres, Kind::Refused | Kind::Unreachable) => "Check that PostgreSQL is running, and DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port).",
        (Datastore::Postgres, Kind::HostNotFound) => "Check DATABASE_HOST in config.env (Helm: externalPostgres.host).",
        (Datastore::Postgres, Kind::Tls | Kind::Certificate(_)) => "Check DATABASE_SSL_ENABLED, DATABASE_SSL_CA, DATABASE_SSL_CERT, DATABASE_SSL_KEY and DATABASE_SSL_REJECT_UNAUTHORIZED in config.env (Helm: externalPostgres.ssl).",
        (Datastore::Postgres, Kind::Authentication) => "Check DATABASE_USERNAME and DATABASE_PASSWORD in config.env (Helm: postgresql.auth.postgresPassword, or externalPostgres.username and externalPostgres.password or its existingSecret).",
        (Datastore::Postgres, Kind::DatabaseMissing) => "Check DATABASE_NAME in config.env (Helm: externalPostgres.database), or create the database.",
        (Datastore::Postgres, Kind::TooManyConnections) => "Check PostgreSQL's max_connections against DATABASE_MAX_OPEN_CONNECTIONS: raise the first, or lower the second.",
        (Datastore::Postgres, Kind::NoPreparedStatements) => "Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly with DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port).",
        (Datastore::Postgres, Kind::DiskFull) => "Check the free space on PostgreSQL's disk, and grow its volume if it is full (Helm: postgresql.primary.persistence.size).",
        (Datastore::Valkey, Kind::Refused | Kind::Unreachable) if options.is_sentinel => "Check that Valkey and its Sentinels are running, and VALKEY_SENTINELS and VALKEY_SENTINEL_NAME in config.env (Helm: externalValkey.sentinel).",
        (Datastore::Valkey, Kind::HostNotFound) if options.is_sentinel => "Check VALKEY_SENTINELS in config.env (Helm: externalValkey.sentinel.nodes).",
        (Datastore::Valkey, Kind::Refused | Kind::Unreachable) => "Check that Valkey is running, and VALKEY_HOST and VALKEY_PORT in config.env (Helm: externalValkey.host and externalValkey.port).",
        (Datastore::Valkey, Kind::HostNotFound) if options.is_bundled => "Check VALKEY_HOST in config.env, or REDIS_HOST, its older name: empty it to run OneUptime without Valkey, or add ha to COMPOSE_PROFILES to start the Valkey Compose comes with (Helm: externalValkey.host).",
        (Datastore::Valkey, Kind::HostNotFound) => "Check VALKEY_HOST in config.env (Helm: externalValkey.host).",
        (Datastore::Valkey, Kind::Tls | Kind::Certificate(_)) => "Check VALKEY_TLS_ENABLED, VALKEY_TLS_CA, VALKEY_TLS_CERT and VALKEY_TLS_KEY in config.env (Helm: externalValkey.tls).",
        (Datastore::Valkey, Kind::Authentication) => "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).",
        (Datastore::Valkey, Kind::DatabaseMissing) => "Check VALKEY_DB in config.env (Helm: externalValkey.database).",
        (Datastore::Valkey, Kind::TooManyConnections) => "Check Valkey's maxclients, and raise it.",
        (Datastore::Valkey, Kind::DiskFull) => "Check the free space on Valkey's disk, and that Valkey may write its snapshot there (Helm: valkey.master.persistence.size).",
        (Datastore::ClickHouse, Kind::Refused | Kind::Unreachable) => "Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port).",
        (Datastore::ClickHouse, Kind::HostNotFound) => "Check CLICKHOUSE_HOST in config.env (Helm: externalClickhouse.host).",
        (Datastore::ClickHouse, Kind::Tls | Kind::Certificate(_)) => "Check CLICKHOUSE_IS_HOST_HTTPS, CLICKHOUSE_TLS_ENABLED, CLICKHOUSE_TLS_CA, CLICKHOUSE_TLS_CERT and CLICKHOUSE_TLS_KEY in config.env (Helm: externalClickhouse.isHostHttps and externalClickhouse.tls).",
        (Datastore::ClickHouse, Kind::Authentication) => "Check CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env (Helm: clickhouse.auth.password, or externalClickhouse.username and externalClickhouse.password or its existingSecret).",
        (Datastore::ClickHouse, Kind::DatabaseMissing) => "Check CLICKHOUSE_DATABASE in config.env (Helm: externalClickhouse.database).",
        (Datastore::ClickHouse, Kind::TooManyConnections) => "Check ClickHouse's max_concurrent_queries (CLICKHOUSE_MAX_CONCURRENT_QUERIES), and raise it.",
        (Datastore::ClickHouse, Kind::DiskFull) => "Check the free space on ClickHouse's disk, and grow its volume if it is full (Helm: clickhouse.persistence.size).",
    }
}

/// A failure that was placed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    kind: DatastoreFailureKind,
    reason: &'static str,
    /// What the error itself says that `reason` does not.
    detail: Option<String>,
    code: Option<String>,
}

impl Found {
    fn of(kind: DatastoreFailureKind, code: Option<&str>) -> Self {
        Self::with(kind, kind.reason(), code)
    }

    fn with(kind: DatastoreFailureKind, reason: &'static str, code: Option<&str>) -> Self {
        Self {
            kind,
            reason,
            detail: None,
            code: code.map(str::to_string),
        }
    }

    /// TLS failed, for what `message` says at its end.
    fn of_tls(message: &str) -> Self {
        let said = message.rsplit(": ").next().map(str::to_string);
        Self {
            detail: said.filter(|said| !said.is_empty()),
            ..Self::of(DatastoreFailureKind::Tls, None)
        }
    }
}

/// The messages of `error` and the errors inside it, outermost first.
fn messages_of(error: &(dyn Error + 'static)) -> Vec<String> {
    std::iter::successors(Some(error), |&error| error.source())
        .take(MAX_ERRORS_READ)
        .map(ToString::to_string)
        .collect()
}

/// A socket's error, by its kind.
fn of_io(cause: &std::io::Error) -> Option<Found> {
    use DatastoreFailureKind::{Refused, Unreachable};
    let found = match cause.kind() {
        ErrorKind::ConnectionRefused => Found::of(Refused, Some("ECONNREFUSED")),
        ErrorKind::TimedOut => Found::with(Unreachable, "connection timed out", Some("ETIMEDOUT")),
        ErrorKind::HostUnreachable => {
            Found::with(Unreachable, "host unreachable", Some("EHOSTUNREACH"))
        }
        ErrorKind::NetworkUnreachable => {
            Found::with(Unreachable, "network unreachable", Some("ENETUNREACH"))
        }
        ErrorKind::ConnectionReset => {
            Found::with(Unreachable, "connection closed", Some("ECONNRESET"))
        }
        ErrorKind::ConnectionAborted => {
            Found::with(Unreachable, "connection closed", Some("ECONNABORTED"))
        }
        ErrorKind::BrokenPipe => Found::with(Unreachable, "connection closed", Some("EPIPE")),
        ErrorKind::UnexpectedEof => Found::with(Unreachable, "connection closed", None),
        _ => return None,
    };
    Some(found)
}

/// PostgreSQL's SQLSTATE codes, and PgBouncer's, which uses the same
/// (`POSTGRES_SQLSTATES`).
fn of_sqlstate(code: &str, chain: &[String]) -> Option<Found> {
    use DatastoreFailureKind as Kind;
    let found = match code {
        // 28000 is also pg_hba.conf turning this client away.
        "28000"
            if chain
                .iter()
                .any(|message| has(message, "no pg_hba.conf entry")) =>
        {
            Found::with(Kind::Authentication, NOT_IN_PG_HBA, Some(code))
        }
        "28P01" | "28000" => Found::of(Kind::Authentication, Some(code)),
        "3D000" => Found::of(Kind::DatabaseMissing, Some(code)),
        "53300" => Found::of(Kind::TooManyConnections, Some(code)),
        _ if is_prepared_statement_lost(code) => Found::of(Kind::NoPreparedStatements, Some(code)),
        "53100" => Found::of(Kind::DiskFull, Some(code)),
        "57P03" => Found::of(Kind::Starting, Some(code)),
        "57P01" | "57P02" => {
            Found::with(Kind::Unreachable, "PostgreSQL is shutting down", Some(code))
        }
        // Class 08, connection exception: PgBouncer answers most of its errors
        // with it, and its words say more than the class does.
        _ if code.len() == 5 && code.starts_with("08") => {
            let of_words = chain.iter().find_map(|message| of_words(message));
            let mut found = of_words
                .unwrap_or_else(|| Found::with(Kind::Unreachable, "connection failed", None));
            found.code.get_or_insert_with(|| code.to_string());
            found
        }
        _ => return None,
    };
    Some(found)
}

const NOT_IN_PG_HBA: &str = "not allowed by pg_hba.conf";

/// Why ClickHouse turned a request down, by the code in its answer:
/// "Code: 516. DB::Exception: ... (AUTHENTICATION_FAILED)" (`CLICKHOUSE_CODES`).
fn of_clickhouse_message(message: &str) -> Option<Found> {
    use DatastoreFailureKind as Kind;
    let (_, rest) = message.split_once("Code: ")?;
    let (code, _) = rest.split_once('.')?;
    let found = match code.parse::<u32>().ok()? {
        // AUTHENTICATION_FAILED, UNKNOWN_USER, WRONG_PASSWORD, REQUIRED_PASSWORD
        516 | 192 | 193 | 194 => Found::of(Kind::Authentication, None),
        // IP_ADDRESS_NOT_ALLOWED
        195 => Found::with(Kind::Authentication, "this address is not allowed", None),
        // UNKNOWN_DATABASE
        81 => Found::of(Kind::DatabaseMissing, None),
        // TOO_MANY_SIMULTANEOUS_QUERIES, NO_FREE_CONNECTION
        202 | 203 => Found::of(Kind::TooManyConnections, None),
        // NO_ZOOKEEPER, KEEPER_EXCEPTION
        225 | 999 => Found::with(Kind::Starting, "its Keeper is not ready", None),
        // TABLE_IS_READ_ONLY
        242 => Found::of(Kind::Starting, None),
        // NOT_ENOUGH_SPACE
        243 => Found::of(Kind::DiskFull, None),
        // TIMEOUT_EXCEEDED, SOCKET_TIMEOUT
        159 | 209 => Found::with(Kind::Unreachable, "no answer in time", None),
        // NETWORK_ERROR
        210 => Found::with(Kind::Unreachable, "network error", None),
        // ALL_CONNECTION_TRIES_FAILED
        279 => Found::with(Kind::Unreachable, "no replica answers", None),
        _ => return None,
    };
    Some(Found {
        code: Some(clickhouse_error_name(message).unwrap_or_else(|| format!("Code {code}"))),
        ..found
    })
}

/// The name of a ClickHouse error, in capitals in brackets: the last such in
/// its message, before "(version ...)".
fn clickhouse_error_name(message: &str) -> Option<String> {
    message
        .split('(')
        .filter_map(|part| part.split_once(')').map(|(name, _)| name))
        .rfind(|name| {
            name.contains('_')
                && name.starts_with(|c: char| c.is_ascii_uppercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
        .map(str::to_string)
}

/// Words that say what happened, for the errors that carry no code
/// (`MESSAGE_PATTERNS`), and for a socket's error told in words.
struct Words {
    /// Any of these, in lower case.
    any_of: &'static [&'static str],
    /// What it is.
    kind: DatastoreFailureKind,
    /// How it is said, where not as its kind is.
    reason: Option<&'static str>,
    /// The code it is said with.
    code: Option<&'static str>,
}

/// The code of a connection that was closed.
const CUT_OFF: &str = "ECONNRESET";

const NOT_SIGNED: &str = "TLS failed: no CA this server trusts signed its certificate";
const CA_MAY_NOT_SIGN: &str =
    "TLS failed: the CA that signed its certificate may not sign for servers";

/// The row for what `ou-tls` says of a certificate it refuses.
const fn certificate(
    any_of: &'static [&'static str],
    fault: CertificateFault,
    reason: &'static str,
    code: &'static str,
) -> Words {
    Words {
        any_of,
        kind: DatastoreFailureKind::Certificate(fault),
        reason: Some(reason),
        code: Some(code),
    }
}

const WORDS: &[Words] = &[
    Words {
        any_of: &["wrongpass"],
        kind: DatastoreFailureKind::Authentication,
        reason: None,
        code: Some("WRONGPASS"),
    },
    Words {
        any_of: &["noauth"],
        kind: DatastoreFailureKind::Authentication,
        reason: None,
        code: Some("NOAUTH"),
    },
    Words {
        any_of: &["no pg_hba.conf entry"],
        kind: DatastoreFailureKind::Authentication,
        reason: Some(NOT_IN_PG_HBA),
        code: None,
    },
    Words {
        any_of: &[
            "invalid password",
            "invalid username-password pair",
            "authentication failed",
        ],
        kind: DatastoreFailureKind::Authentication,
        reason: None,
        code: None,
    },
    Words {
        any_of: &["loading "],
        kind: DatastoreFailureKind::Starting,
        reason: None,
        code: Some("LOADING"),
    },
    Words {
        any_of: &["misconf"],
        kind: DatastoreFailureKind::DiskFull,
        reason: Some("it cannot save to disk"),
        code: Some("MISCONF"),
    },
    Words {
        any_of: &["no space left on device", "could not extend file"],
        kind: DatastoreFailureKind::DiskFull,
        reason: None,
        code: None,
    },
    Words {
        any_of: &["masterdown"],
        kind: DatastoreFailureKind::Starting,
        reason: None,
        code: Some("MASTERDOWN"),
    },
    Words {
        any_of: &[
            "the database system is starting up",
            "the database system is not yet accepting connections",
            "the database system is in recovery mode",
        ],
        kind: DatastoreFailureKind::Starting,
        reason: None,
        code: None,
    },
    Words {
        any_of: &[
            "max number of clients reached",
            "too many clients",
            "too many connections",
            "no more connections allowed",
            "remaining connection slots are reserved",
        ],
        kind: DatastoreFailureKind::TooManyConnections,
        reason: None,
        code: None,
    },
    Words {
        any_of: &["\" does not exist", "db index is out of range"],
        kind: DatastoreFailureKind::DatabaseMissing,
        reason: None,
        code: None,
    },
    Words {
        any_of: &["temporary failure in name resolution"],
        kind: DatastoreFailureKind::HostNotFound,
        reason: Some("host name lookup failed"),
        code: Some("EAI_AGAIN"),
    },
    Words {
        any_of: &[
            "failed to lookup address",
            "name or service not known",
            "nodename nor servname",
        ],
        kind: DatastoreFailureKind::HostNotFound,
        reason: None,
        code: Some("ENOTFOUND"),
    },
    Words {
        any_of: &["connection refused"],
        kind: DatastoreFailureKind::Refused,
        reason: None,
        code: Some("ECONNREFUSED"),
    },
    Words {
        any_of: &["no route to host"],
        kind: DatastoreFailureKind::Unreachable,
        reason: Some("host unreachable"),
        code: Some("EHOSTUNREACH"),
    },
    Words {
        any_of: &["network is unreachable"],
        kind: DatastoreFailureKind::Unreachable,
        reason: Some("network unreachable"),
        code: Some("ENETUNREACH"),
    },
    // What is said of a CA's certificate holds the words for the server's own.
    certificate(
        &["certificate has expired, the ca's"],
        CertificateFault::DatesOfCa,
        "TLS failed: the CA that signed its certificate has expired",
        "CERT_HAS_EXPIRED",
    ),
    certificate(
        &["certificate has expired"],
        CertificateFault::Dates,
        "TLS failed: its certificate has expired",
        "CERT_HAS_EXPIRED",
    ),
    certificate(
        &["clock is incorrect, the ca's"],
        CertificateFault::DatesOfCa,
        "TLS failed: the CA that signed its certificate is not valid yet",
        "CERT_NOT_YET_VALID",
    ),
    certificate(
        &["certificate is not yet valid"],
        CertificateFault::Dates,
        "TLS failed: its certificate is not valid yet",
        "CERT_NOT_YET_VALID",
    ),
    certificate(
        &["does not match certificate's altnames"],
        CertificateFault::Name,
        "TLS failed: its certificate is for another host",
        "ERR_TLS_CERT_ALTNAME_INVALID",
    ),
    certificate(
        &["self-signed certificate in certificate chain"],
        CertificateFault::Signer,
        NOT_SIGNED,
        "SELF_SIGNED_CERT_IN_CHAIN",
    ),
    certificate(
        &["self-signed certificate"],
        CertificateFault::Signer,
        "TLS failed: its certificate is self-signed, and is not the CA this server was given",
        "DEPTH_ZERO_SELF_SIGNED_CERT",
    ),
    certificate(
        &["unable to verify the first certificate"],
        CertificateFault::Signer,
        NOT_SIGNED,
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    ),
    certificate(
        &["unable to get local issuer certificate"],
        CertificateFault::Signer,
        NOT_SIGNED,
        "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    ),
    certificate(
        &["unable to get issuer certificate"],
        CertificateFault::Signer,
        NOT_SIGNED,
        "UNABLE_TO_GET_ISSUER_CERT",
    ),
    certificate(
        &["invalid ca certificate"],
        CertificateFault::RightsOfCa,
        CA_MAY_NOT_SIGN,
        "INVALID_CA",
    ),
    certificate(
        &["unsuitable certificate purpose, the ca's"],
        CertificateFault::RightsOfCa,
        CA_MAY_NOT_SIGN,
        "INVALID_PURPOSE",
    ),
    certificate(
        &["unsuitable certificate purpose"],
        CertificateFault::Usage,
        "TLS failed: its certificate is not made for a server",
        "INVALID_PURPOSE",
    ),
    Words {
        any_of: &["subtree violation"],
        kind: DatastoreFailureKind::Certificate(CertificateFault::NamesOfCa),
        reason: Some(
            "TLS failed: the CA that signed its certificate may not sign for the names in it",
        ),
        code: None,
    },
    Words {
        any_of: &["no common cipher"],
        kind: DatastoreFailureKind::Tls,
        reason: Some("TLS failed: it and this server have no TLS cipher in common"),
        code: None,
    },
    Words {
        any_of: &["no common tls version"],
        kind: DatastoreFailureKind::Tls,
        reason: Some("TLS failed: it speaks neither TLS 1.2 nor 1.3"),
        code: None,
    },
    Words {
        any_of: &["before the tls handshake was done"],
        kind: DatastoreFailureKind::Tls,
        reason: Some("the connection was closed during the TLS handshake"),
        code: Some(CUT_OFF),
    },
    Words {
        any_of: &[
            "certificate",
            // OpenSSL's words for some that it refuses.
            "signature digest algorithm too weak",
            "path length constraint exceeded",
            "unhandled critical extension",
            "name constraint",
            "unsupported or invalid name",
            "tls failed",
            "tls could not be set up",
            "does not speak tls",
            "the tls connection",
            "diffie-hellman key",
            "does not support ssl",
            "server does not support tls",
            "ssl is not enabled",
            "tls handshake",
            "handshake failure",
            "invalidcontenttype",
            "corrupt message",
            "received fatal alert",
        ],
        kind: DatastoreFailureKind::Tls,
        reason: None,
        code: None,
    },
    Words {
        any_of: &[
            "server login has been failing",
            "pgbouncer cannot connect to server",
            "server conn crashed",
        ],
        kind: DatastoreFailureKind::Unreachable,
        reason: Some("PgBouncer cannot reach PostgreSQL"),
        code: None,
    },
    Words {
        any_of: &[
            "connection reset",
            "broken pipe",
            "connection closed",
            "connection was closed",
            "closed the connection",
            "unexpected end of file",
            "unexpected eof",
        ],
        kind: DatastoreFailureKind::Unreachable,
        reason: Some("connection closed"),
        code: None,
    },
    Words {
        any_of: &["timed out", "timeout", "did not answer"],
        kind: DatastoreFailureKind::Unreachable,
        reason: Some("no answer in time"),
        code: None,
    },
];

fn of_words(message: &str) -> Option<Found> {
    let lower = message.to_lowercase();
    let words = WORDS
        .iter()
        .find(|words| words.any_of.iter().any(|word| lower.contains(word)))?;
    let reason = match (words.kind, words.reason) {
        (DatastoreFailureKind::Tls, None) => return Some(Found::of_tls(message)),
        (kind, reason) => reason.unwrap_or(kind.reason()),
    };
    let mut found = Found::with(words.kind, reason, words.code);
    if words.kind == DatastoreFailureKind::Certificate(CertificateFault::Name) {
        found.detail = names_in(message);
    }
    Some(found)
}

/// Which host a certificate does not name, and which it does, in Node's words: of "Host: db. is
/// not in the cert's altnames: DNS:other", with no ". " in it.
fn names_in(message: &str) -> Option<String> {
    let (_, said) = message.split_once("certificate's altnames: ")?;
    let said = said.strip_prefix("Host: ").unwrap_or(said);
    let said = said.split(" (ERR_TLS").next()?;
    Some(said.replacen(". is not", " is not", 1))
}

fn has(message: &str, words: &str) -> bool {
    message.to_lowercase().contains(words)
}

/// The first line of a message that has words, without a secret, and cut short.
fn first_line(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let scrubbed = scrub_secrets_from_message(line);
    if scrubbed.chars().count() > MAX_LINE_CHARS {
        let short: String = scrubbed.chars().take(MAX_LINE_CHARS - 1).collect();
        format!("{short}\u{2026}")
    } else {
        scrubbed
    }
}

/// A line with no ". " in it, which ends the cause in [`waiting_line`].
fn without_sentences(line: &str) -> String {
    line.trim_end_matches('.').replace(". ", "; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `message`, as `datastore`'s client says it, is sorted into.
    fn sorted(datastore: Datastore, message: &str) -> (DatastoreFailureKind, String) {
        let failure = DatastoreFailure::of_message(datastore, message);
        (failure.kind, failure.describe())
    }

    #[test]
    fn each_clients_errors_are_sorted_into_what_they_are() {
        use DatastoreFailureKind as Kind;
        for (datastore, message, kind, cause) in [
            (
                Datastore::Valkey,
                "cache backend error: Authentication Error: WRONGPASS invalid username-password pair or user is disabled.",
                Kind::Authentication,
                "authentication failed (WRONGPASS)",
            ),
            (
                Datastore::Valkey,
                "cache backend error: IO Error: Connection refused (os error 111)",
                Kind::Refused,
                "connection refused (ECONNREFUSED)",
            ),
            (
                Datastore::Valkey,
                "cache backend error: Unknown Error: LOADING Valkey is loading the dataset in memory",
                Kind::Starting,
                "still starting (LOADING)",
            ),
            (
                Datastore::Valkey,
                "cache backend error: Unknown Error: MISCONF Valkey is configured to save RDB snapshots, but it's currently unable to persist to disk.",
                Kind::DiskFull,
                "it cannot save to disk (MISCONF)",
            ),
            (Datastore::Valkey, "it did not answer", Kind::Unreachable, "no answer in time"),
            (
                Datastore::ClickHouse,
                "ClickHouse HTTP error: HTTP 403 Forbidden: Code: 516. DB::Exception: default: Authentication failed: password is incorrect, or there is no user with such name. (AUTHENTICATION_FAILED) (version 25.8.1.1)",
                Kind::Authentication,
                "authentication failed (AUTHENTICATION_FAILED)",
            ),
            (
                Datastore::ClickHouse,
                "ClickHouse HTTP error: HTTP 404 Not Found: Code: 81. DB::Exception: Database oneuptime does not exist. (UNKNOWN_DATABASE)",
                Kind::DatabaseMissing,
                "database does not exist (UNKNOWN_DATABASE)",
            ),
            (
                Datastore::ClickHouse,
                "ClickHouse HTTP error: HTTP 500: Code: 999. DB::Exception: Session expired",
                Kind::Starting,
                "its Keeper is not ready (Code 999)",
            ),
            (
                Datastore::ClickHouse,
                "ClickHouse HTTP error: error sending request for url (http://clickhouse:8123/ping): client error (Connect): dns error: failed to lookup address information: Name or service not known",
                Kind::HostNotFound,
                "host name not found (ENOTFOUND)",
            ),
            (
                Datastore::Postgres,
                "failed to lookup address information: Temporary failure in name resolution",
                Kind::HostNotFound,
                "host name lookup failed (EAI_AGAIN)",
            ),
        ] {
            assert_eq!(
                sorted(datastore, message),
                (kind, cause.to_string()),
                "{message}"
            );
        }
    }

    /// What TLS found is said of every datastore, not only that it failed (#17370), with the
    /// setting it is about. The words are `ou-tls`'s, after those each client puts before them.
    #[test]
    fn what_is_wrong_with_a_certificate_is_said_of_every_datastore() {
        for (found, cause, check) in [
            (
                "certificate has expired (CERT_HAS_EXPIRED)",
                "its certificate has expired (CERT_HAS_EXPIRED)",
                "Check the dates of ",
            ),
            (
                "certificate has expired, the CA's (CERT_HAS_EXPIRED)",
                "the CA that signed its certificate has expired (CERT_HAS_EXPIRED)",
                "Check the dates of the CA ",
            ),
            (
                "certificate is not yet valid or the system clock is incorrect (CERT_NOT_YET_VALID)",
                "its certificate is not valid yet (CERT_NOT_YET_VALID)",
                "Check the dates of ",
            ),
            (
                "certificate is not yet valid or the system clock is incorrect, the CA's (CERT_NOT_YET_VALID)",
                "the CA that signed its certificate is not valid yet (CERT_NOT_YET_VALID)",
                "Check the dates of the CA ",
            ),
            (
                "Hostname/IP does not match certificate's altnames: Host: db.example.com. is not in the cert's altnames: DNS:other.example.com (ERR_TLS_CERT_ALTNAME_INVALID)",
                "its certificate is for another host: db.example.com is not in the cert's altnames: DNS:other.example.com (ERR_TLS_CERT_ALTNAME_INVALID)",
                "_HOST in config.env (Helm: ",
            ),
            (
                "Hostname/IP does not match certificate's altnames: IP: 10.0.0.7 is not in the cert's list: 10.0.0.8 (ERR_TLS_CERT_ALTNAME_INVALID)",
                "its certificate is for another host: IP: 10.0.0.7 is not in the cert's list: 10.0.0.8 (ERR_TLS_CERT_ALTNAME_INVALID)",
                "_HOST in config.env (Helm: ",
            ),
            (
                "unable to verify the first certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)",
                "no CA this server trusts signed its certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)",
                "_CA in config.env (Helm: ",
            ),
            (
                "self-signed certificate (DEPTH_ZERO_SELF_SIGNED_CERT)",
                "its certificate is self-signed, and is not the CA this server was given (DEPTH_ZERO_SELF_SIGNED_CERT)",
                "_CA in config.env (Helm: ",
            ),
            (
                "self-signed certificate in certificate chain (SELF_SIGNED_CERT_IN_CHAIN)",
                "no CA this server trusts signed its certificate (SELF_SIGNED_CERT_IN_CHAIN)",
                "_CA in config.env (Helm: ",
            ),
            (
                "unsuitable certificate purpose, the CA's (INVALID_PURPOSE)",
                "the CA that signed its certificate may not sign for servers (INVALID_PURPOSE)",
                "is marked as one (basicConstraints CA:TRUE)",
            ),
            (
                "unsuitable certificate purpose (INVALID_PURPOSE)",
                "its certificate is not made for a server (INVALID_PURPOSE)",
                "make one for a server (serverAuth)",
            ),
            (
                "permitted subtree violation",
                "the CA that signed its certificate may not sign for the names in it",
                "may sign for (nameConstraints)",
            ),
            (
                "no common cipher, or no site under this name: the server refused every TLS cipher offered (alert 40, handshake failure) (ERR_SSL_SSL/TLS_ALERT_HANDSHAKE_FAILURE)",
                "it and this server have no TLS cipher in common",
                "_TLS_CA, ",
            ),
            (
                "EE certificate key too weak",
                "EE certificate key too weak",
                "_TLS_CA, ",
            ),
            (
                "CA signature digest algorithm too weak",
                "CA signature digest algorithm too weak",
                "_TLS_CA, ",
            ),
            (
                "path length constraint exceeded",
                "path length constraint exceeded",
                "_TLS_CA, ",
            ),
            (
                "TLS could not be set up: key values mismatch",
                "key values mismatch",
                "_TLS_CA, ",
            ),
        ] {
            for (datastore, before) in [
                (Datastore::Postgres, ""),
                (Datastore::Valkey, "cache backend error: TLS Error: "),
                (
                    Datastore::ClickHouse,
                    "ClickHouse HTTP error: error sending request for url (https://clickhouse:8443/): client error (Connect): ",
                ),
            ] {
                let failure = DatastoreFailure::of_message(datastore, &format!("{before}{found}"));
                assert_eq!(failure.kind.key(), "tls", "{found}");
                assert_eq!(failure.describe(), format!("TLS failed: {cause}"));
                assert!(failure.is_worth_waiting_for() && failure.is_tls_refused());
                assert!(!failure.is_transient_at_startup());
                let hint = with_hint(datastore, &failure, HintOptions::default());
                let check = match datastore {
                    Datastore::Postgres => check.replace("_TLS_CA", "_SSL_CA"),
                    Datastore::Valkey | Datastore::ClickHouse => check.to_string(),
                };
                assert!(hint.starts_with(" Check ") && hint.contains(&check), "{hint}");
                // The doctor reads the line to its end.
                let line = waiting_line(
                    datastore,
                    "datastore.example.com:1234",
                    &failure,
                    Duration::from_secs(5),
                    HintOptions::default(),
                );
                let read = ou_ops::doctor::services::datastore_wait_of(&[line]);
                assert_eq!(
                    read.map(|wait| (wait.cause, format!(" {}", wait.check))),
                    Some((failure.describe(), hint))
                );
            }
        }
    }

    /// A datastore that hangs up in the middle of the handshake may be starting: an update does
    /// not stop for it, and the settings of TLS are still what to look at.
    #[test]
    fn a_handshake_that_was_cut_off_is_no_refusal() {
        let cut_off = DatastoreFailure::of_message(
            Datastore::Valkey,
            "cache backend error: TLS Error: the server closed the connection before the TLS handshake was done (ECONNRESET)",
        );
        assert_eq!(cut_off.kind, DatastoreFailureKind::Tls);
        assert!(!cut_off.is_tls_refused());
        assert_eq!(
            cut_off.describe(),
            "the connection was closed during the TLS handshake (ECONNRESET)"
        );
        // Neither is a name that does not resolve.
        let gone = DatastoreFailure::of_message(Datastore::Valkey, "name or service not known");
        assert!(!gone.is_tls_refused());
    }

    #[test]
    fn a_sockets_error_is_sorted_by_its_kind() {
        let refused = sqlx::Error::Io(std::io::Error::from(ErrorKind::ConnectionRefused));
        let failure = DatastoreFailure::of_postgres(&refused);
        assert_eq!(failure.describe(), "connection refused (ECONNREFUSED)");
        assert!(failure.is_worth_waiting_for() && failure.is_transient_at_startup());

        // With TLS 1.3 a server says what it has against a client only after the handshake.
        let said = "the server ended the TLS connection (alert 116, certificate required)";
        let told = std::io::Error::new(ErrorKind::InvalidData, said);
        let failure = DatastoreFailure::of_postgres(&sqlx::Error::Io(told));
        assert_eq!(failure.describe(), format!("TLS failed: {said}"));
        assert_eq!(failure.kind, DatastoreFailureKind::Tls);

        let late = DatastoreFailure::of_postgres(&sqlx::Error::PoolTimedOut);
        assert_eq!(late.describe(), "no answer in time");
        assert_eq!(late.kind, DatastoreFailureKind::Unreachable);
    }

    #[test]
    fn postgresqls_codes_say_what_it_refused() {
        let of = |code: &str, message: &str| {
            of_sqlstate(code, &[message.to_string()]).map(|found| (found.kind, found.reason))
        };
        use DatastoreFailureKind as Kind;
        assert_eq!(
            of(
                "28P01",
                "password authentication failed for user \"oneuptime\""
            ),
            Some((Kind::Authentication, "authentication failed"))
        );
        assert_eq!(
            of("28000", "no pg_hba.conf entry for host \"172.18.0.9\""),
            Some((Kind::Authentication, NOT_IN_PG_HBA))
        );
        assert_eq!(
            of("08P01", "server login has been failing, try again later"),
            Some((Kind::Unreachable, "PgBouncer cannot reach PostgreSQL"))
        );
        assert_eq!(
            of("08006", "something else"),
            Some((Kind::Unreachable, "connection failed"))
        );
        // What a pooler that keeps no prepared statements answers (#17259).
        for (code, message) in [
            ("42P05", "prepared statement \"sqlx_s_1\" already exists"),
            ("26000", "prepared statement \"sqlx_s_1\" does not exist"),
        ] {
            assert_eq!(
                of(code, message).map(|(kind, _)| kind),
                Some(Kind::NoPreparedStatements)
            );
        }
        // A statement that fails is no datastore that is away.
        assert_eq!(of("42P01", "relation \"Probe\" does not exist"), None);
    }

    /// In short it says what went wrong and nothing its client said: no host, user or database.
    #[test]
    fn in_short_a_failure_holds_only_this_servers_words() {
        for (message, in_short) in [
            (
                "password authentication failed for user \"shop\"",
                "authentication failed",
            ),
            (
                "database \"shop\" does not exist",
                "database does not exist",
            ),
            ("TLS failed: no key for db.example.com", "TLS failed"),
            (
                "db.example.com does not match certificate's altnames: DNS:other.example.com",
                "TLS failed: its certificate is for another host",
            ),
            ("it did not answer in time", "no answer in time"),
            ("the plan of shop broke", "unexpected error"),
        ] {
            let failure = DatastoreFailure::of_message(Datastore::Postgres, message);
            assert_eq!(failure.in_short, in_short, "{message}");
        }
    }

    #[test]
    fn one_that_cannot_be_placed_says_its_first_line_and_is_not_waited_for() {
        let failure = DatastoreFailure::of_message(
            Datastore::Postgres,
            "\nThe plan broke. Look at it: password=hunter2\nat line 3",
        );
        assert_eq!(failure.kind, DatastoreFailureKind::Unknown);
        assert!(!failure.is_worth_waiting_for());
        assert!(!failure.error.contains("hunter2"), "{}", failure.error);
        assert_eq!(failure.in_short, "unexpected error");
        // Its cause holds no ". ", which would end it in the wait line.
        assert!(!failure.reason.contains(". "), "{}", failure.reason);
        assert!(failure
            .reason
            .starts_with("unexpected error: The plan broke; Look at it:"));
    }

    /// The doctor's own pattern (`Scripts/Install/DatastoreWaitLine.js`) reads
    /// the line: Tests/Ops/DatastoreWaitLine.test.js holds these lines too.
    #[test]
    fn the_wait_line_reads_as_the_doctor_reads_it() {
        let wrong_password = DatastoreFailure::of_message(Datastore::Valkey, "WRONGPASS no");
        assert_eq!(
            waiting_line(
                Datastore::Valkey,
                "valkey:6379",
                &wrong_password,
                Duration::from_secs(20),
                HintOptions::default()
            ),
            "Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s."
        );
        let starting =
            DatastoreFailure::of_message(Datastore::Postgres, "the database system is starting up");
        assert_eq!(
            waiting_line(
                Datastore::Postgres,
                "postgres:5432",
                &starting,
                Duration::from_secs(5),
                HintOptions::default()
            ),
            "Waiting for PostgreSQL at postgres:5432: still starting. Trying again in 5 s."
        );
        let pooler = DatastoreFailure {
            kind: DatastoreFailureKind::NoPreparedStatements,
            in_short: DatastoreFailureKind::NoPreparedStatements.reason(),
            reason: DatastoreFailureKind::NoPreparedStatements
                .reason()
                .to_string(),
            code: Some("42P05".to_string()),
            error: KEEPS_NO_PREPARED_STATEMENTS.to_string(),
        };
        assert_eq!(
            waiting_line(
                Datastore::Postgres,
                "pooler.example.com:6432",
                &pooler,
                Duration::from_secs(5),
                HintOptions::default()
            ),
            "Waiting for PostgreSQL at pooler.example.com:6432: the connection pooler in front of it does not keep prepared statements (42P05). Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly with DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port). Trying again in 5 s."
        );
        // A server that waits until its pooler is set right, and says so each round.
        assert!(pooler.is_worth_waiting_for() && !pooler.is_transient_at_startup());
        // Valkey through its Sentinels names theirs, as Node's getHint did.
        let refused = DatastoreFailure::of_message(Datastore::Valkey, "Connection refused");
        let sentinels = HintOptions::of_valkey_url(
            "redis-sentinel://valkey-a:26379/0?sentinelServiceName=mymaster",
        );
        assert!(sentinels.is_sentinel);
        assert!(!HintOptions::of_valkey_url("redis://valkey:6379/0").is_sentinel);

        // A name nothing starts any more (#17210): both ways out.
        let gone = DatastoreFailure::of_message(
            Datastore::Valkey,
            "IO Error: failed to lookup address information: Temporary failure in name resolution",
        );
        for (url, says) in [
            ("redis://valkey:6379/0", "Check VALKEY_HOST in config.env, or REDIS_HOST, its older name: empty it to run OneUptime without Valkey, or add ha to COMPOSE_PROFILES to start the Valkey Compose comes with (Helm: externalValkey.host)."),
            ("redis://:secret@REDIS:6379/0", "Check VALKEY_HOST in config.env, or REDIS_HOST, its older name: empty it to run OneUptime without Valkey, or add ha to COMPOSE_PROFILES to start the Valkey Compose comes with (Helm: externalValkey.host)."),
            ("rediss://valkey.example.com:6379/0", "Check VALKEY_HOST in config.env (Helm: externalValkey.host)."),
        ] {
            assert_eq!(
                with_hint(Datastore::Valkey, &gone, HintOptions::of_valkey_url(url)),
                format!(" {says}")
            );
        }
        let line = waiting_line(
            Datastore::Valkey,
            "valkey:6379",
            &gone,
            Duration::from_secs(10),
            HintOptions::of_valkey_url("redis://valkey:6379/0"),
        );
        let read = ou_ops::doctor::services::datastore_wait_of(&[line]);
        assert_eq!(
            read.map(|wait| (wait.cause, ou_ops::doctor::services::compose_check_of(&wait.check))),
            Some((
                "host name lookup failed (EAI_AGAIN)".to_string(),
                "Check VALKEY_HOST in config.env, or REDIS_HOST, its older name: empty it to run OneUptime without Valkey, or add ha to COMPOSE_PROFILES to start the Valkey Compose comes with.".to_string()
            ))
        );
        assert_eq!(
            waiting_line(
                Datastore::Valkey,
                "valkey-a:26379",
                &refused,
                Duration::from_secs(10),
                sentinels
            ),
            "Waiting for Valkey at valkey-a:26379: connection refused (ECONNREFUSED). Check that Valkey and its Sentinels are running, and VALKEY_SENTINELS and VALKEY_SENTINEL_NAME in config.env (Helm: externalValkey.sentinel). Trying again in 10 s."
        );
    }

    /// `oneuptime doctor` reads the server's own lines as `npm run doctor`
    /// does (#14924): which datastore it waits for, what to check, and which
    /// migration it applies, whatever the logger put before or after them.
    #[test]
    fn oneuptime_doctor_reads_the_server_s_wait_and_migration_lines() {
        use ou_db_pg::migration_lock_wait::{waiting_clause, LockHolder};
        use ou_db_pg::migration_progress::{
            applied_line, applying_line, place_of, still_applying_line, SCHEMA_MIGRATION,
        };
        use ou_ops::doctor::services::{
            compose_check_of, datastore_wait_of, lines_since_datastore_wait,
            migration_in_progress_of,
        };

        let wrong_password = DatastoreFailure::of_message(Datastore::Valkey, "WRONGPASS no");
        let waiting = waiting_line(
            Datastore::Valkey,
            "valkey:6379",
            &wrong_password,
            Duration::from_secs(20),
            HintOptions::default(),
        );
        let logged = |line: &str| {
            format!(
                "2026-12-17T10:00:00.000000Z  WARN ou_app::startup: {line} operator_notice=true"
            )
        };
        let wait = datastore_wait_of(&[
            logged(&waiting),
            "Postgres pool: 50 connections.".to_string(),
        ]);
        assert_eq!(
            wait.as_ref().map(|wait| (
                wait.datastore.as_str(),
                wait.address.as_str(),
                wait.cause.as_str(),
                wait.retry_seconds
            )),
            Some((
                "Valkey",
                "valkey:6379",
                "authentication failed (WRONGPASS)",
                20
            ))
        );
        assert_eq!(
            wait.map(|wait| compose_check_of(&wait.check)),
            Some("Check VALKEY_PASSWORD in config.env.".to_string())
        );
        let starting =
            DatastoreFailure::of_message(Datastore::Postgres, "the database system is starting up");
        let postgres_starting = waiting_line(
            Datastore::Postgres,
            "postgres:5432",
            &starting,
            Duration::from_secs(5),
            HintOptions::default(),
        );
        assert_eq!(
            datastore_wait_of(&[logged(&postgres_starting)]).map(|wait| wait.check),
            Some(String::new())
        );

        let place = place_of(3, 12);
        let name = "AddFooIndex1809230000000";
        let started = logged(&applying_line(SCHEMA_MIGRATION, name, &place));
        let still_with = |waits: Option<&str>| {
            let so_far = Duration::from_secs(270);
            logged(&still_applying_line(
                SCHEMA_MIGRATION,
                name,
                &place,
                so_far,
                waits,
            ))
        };
        let still = still_with(None);
        let done = logged(&applied_line(
            SCHEMA_MIGRATION,
            name,
            &place,
            Duration::from_secs(282),
        ));
        let progress = migration_in_progress_of(&[started.clone(), still.clone()]);
        assert_eq!(
            progress.map(|found| (found.kind, found.name, found.place, found.waits_for_lock)),
            Some((
                "schema".to_string(),
                name.to_string(),
                " (3 of 12)".to_string(),
                false
            ))
        );
        // One that waits for a lock is told apart, whoever holds it (#18170).
        let psql = LockHolder {
            pid: 4321,
            application: Some("psql".to_string()),
            ..LockHolder::default()
        };
        for holders in [vec![psql], Vec::new()] {
            let waits = still_with(Some(&waiting_clause(&holders)));
            let progress = migration_in_progress_of(&[started.clone(), waits.clone()]);
            assert!(
                progress.is_some_and(|found| found.waits_for_lock),
                "{waits}"
            );
        }
        assert_eq!(
            migration_in_progress_of(&[started.clone(), still, done]),
            None
        );
        // Cut short by a wait for PostgreSQL: the wait is what it does now.
        let log = [started, logged(&postgres_starting)];
        assert_eq!(
            migration_in_progress_of(lines_since_datastore_wait(&log)),
            None
        );
    }

    #[test]
    fn setting_to_check_io_sqlstate_and_clickhouse_codes_cover_every_branch() {
        use DatastoreFailureKind as Kind;
        let all_kinds = [
            Kind::Starting,
            Kind::Unknown,
            Kind::Refused,
            Kind::Unreachable,
            Kind::HostNotFound,
            Kind::Tls,
            Kind::Certificate(CertificateFault::Signer),
            Kind::Authentication,
            Kind::DatabaseMissing,
            Kind::TooManyConnections,
            Kind::DiskFull,
        ];
        for ds in [
            Datastore::Postgres,
            Datastore::Valkey,
            Datastore::ClickHouse,
        ] {
            for kind in all_kinds {
                for (is_sentinel, is_bundled) in [(false, false), (true, false), (false, true)] {
                    let options = HintOptions {
                        is_sentinel,
                        is_bundled,
                    };
                    assert_eq!(
                        setting_to_check(ds, kind, options).is_empty(),
                        matches!(kind, Kind::Starting | Kind::Unknown)
                    );
                }
            }
        }

        for (io_kind, expected_code) in [
            (ErrorKind::ConnectionRefused, Some("ECONNREFUSED")),
            (ErrorKind::TimedOut, Some("ETIMEDOUT")),
            (ErrorKind::HostUnreachable, Some("EHOSTUNREACH")),
            (ErrorKind::NetworkUnreachable, Some("ENETUNREACH")),
            (ErrorKind::ConnectionReset, Some("ECONNRESET")),
            (ErrorKind::ConnectionAborted, Some("ECONNABORTED")),
            (ErrorKind::BrokenPipe, Some("EPIPE")),
            (ErrorKind::UnexpectedEof, None),
        ] {
            let err = std::io::Error::new(io_kind, "boom");
            let found = of_io(&err);
            assert_eq!(
                found.as_ref().and_then(|f| f.code.as_deref()),
                expected_code
            );
        }
        assert!(of_io(&std::io::Error::other("other")).is_none());

        for (sqlstate, msg, expected_kind) in [
            (
                "28000",
                "no pg_hba.conf entry for host",
                Kind::Authentication,
            ),
            ("28P01", "password failed", Kind::Authentication),
            ("3D000", "db missing", Kind::DatabaseMissing),
            ("53300", "too many clients", Kind::TooManyConnections),
            ("53100", "disk full", Kind::DiskFull),
            ("57P03", "starting", Kind::Starting),
            ("57P01", "shutting down", Kind::Unreachable),
        ] {
            let found = of_sqlstate(sqlstate, &[msg.to_string()]);
            assert_eq!(found.map(|f| f.kind), Some(expected_kind));
        }
        assert!(of_sqlstate("99999", &[]).is_none());

        for (code_msg, expected_kind) in [
            (
                "Code: 516. DB::Exception: (AUTHENTICATION_FAILED)",
                Kind::Authentication,
            ),
            (
                "Code: 195. DB::Exception: (IP_ADDRESS_NOT_ALLOWED)",
                Kind::Authentication,
            ),
            (
                "Code: 81. DB::Exception: (UNKNOWN_DATABASE)",
                Kind::DatabaseMissing,
            ),
            (
                "Code: 202. DB::Exception: (TOO_MANY_SIMULTANEOUS_QUERIES)",
                Kind::TooManyConnections,
            ),
            ("Code: 225. DB::Exception: (NO_ZOOKEEPER)", Kind::Starting),
            (
                "Code: 242. DB::Exception: (TABLE_IS_READ_ONLY)",
                Kind::Starting,
            ),
            (
                "Code: 243. DB::Exception: (NOT_ENOUGH_SPACE)",
                Kind::DiskFull,
            ),
            (
                "Code: 159. DB::Exception: (TIMEOUT_EXCEEDED)",
                Kind::Unreachable,
            ),
            (
                "Code: 210. DB::Exception: (NETWORK_ERROR)",
                Kind::Unreachable,
            ),
            (
                "Code: 279. DB::Exception: (ALL_CONNECTION_TRIES_FAILED)",
                Kind::Unreachable,
            ),
        ] {
            let failure = DatastoreFailure::of_message(Datastore::ClickHouse, code_msg);
            assert_eq!(failure.kind, expected_kind, "{code_msg}");
            assert!(!failure.reason.is_empty());
        }
        assert_eq!(
            DatastoreFailure::of_postgres(&sqlx::Error::PoolTimedOut).kind,
            Kind::Unreachable
        );
        assert_eq!(
            DatastoreFailure::of_postgres(&sqlx::Error::Io(std::io::Error::new(
                ErrorKind::ConnectionRefused,
                "refused"
            )))
            .kind,
            Kind::Refused
        );
        assert_eq!(
            DatastoreFailure::of_valkey(&CacheError::Backend("WRONGPASS invalid".to_string())).kind,
            Kind::Authentication
        );
        assert_eq!(
            DatastoreFailure::of_message(Datastore::ClickHouse, "Code: 99999. unknown").kind,
            Kind::Unknown
        );
    }
}
