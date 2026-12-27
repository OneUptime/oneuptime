//! PostgreSQL's health, as OneUptime Health judges it (#14399): the check
//! `postgres-health`, read as the Node release's `getPostgresDoctorHealth`
//! read it (`PostgresReadings.ts`) and judged as `postgresHealthFindings` and
//! `postgresDiskFindings` did (`PostgresFindings.ts`, `PostgresDisk.ts`):
//!
//! - its connections, of those OneUptime's role can open;
//! - queries that wait for a lock, and the session that holds it;
//! - what holds vacuum back: a transaction left open, a prepared one, a
//!   replication slot, or a migration, which is let to finish;
//! - the table with the most dead rows vacuum has not cleaned;
//! - how near wraparound it is, by transaction ID or multixact ID;
//! - how full its volume is, where the install says how large that is
//!   (`POSTGRES_VOLUME_SIZE_BYTES`), and a replication slot nothing uses that
//!   keeps WAL on it.
//!
//! Each query fails alone: what it feeds is not judged, and the check says
//! what could not be read and why. No text of a query is read: a session is
//! named by its process ID, its application, its user and its state.
//!
//! - a pooler that strips the settings OneUptime's connections start with
//!   (`lock_timeout`, `statement_timeout`, `jit = off`), read through the pool
//!   as `verifyRuntimeSessionSettings` read them;
//! - a write PostgreSQL refused for its full disk, as the process that met it
//!   kept it in Valkey (`ou_db_pg::disk_full_writes`), on any install.
//!
//! While every connection of OneUptime's pool is in use and PostgreSQL
//! answers, all of it is read through a connection of the check's own
//! ([`read_postgres_health_outside_pool`]), as Node's doctor read it (#12767).
//!
//! A read replica is checked beside the `postgres` check (`read_replica`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_db_pg::migration_lock::advisory_lock_parts;
use ou_db_pg::{
    DATA_MIGRATION_ADVISORY_LOCK_ID, SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
    STARTUP_MIGRATION_ADVISORY_LOCK_ID,
};
use ou_log_redaction::scrub_secrets_from_message;
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, PgPool, Row as _};

use ou_db_pg::disk_full_writes::DiskFullWrite;

use crate::datastore_ping::OWN_CONNECTION_DEADLINE;
use crate::health_catalogue::{
    catalogue, finding, format_bytes, length_of_time, FindingBuilder, HealthFinding,
};
use crate::instance_capacity::{
    POSTGRES_CONNECTIONS_CRITICAL_PERCENT, POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
    POSTGRES_DISK_CRITICAL_PERCENT, POSTGRES_DISK_NEAR_LIMIT_PERCENT,
};
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const POSTGRES_HEALTH_CHECK: &str = "postgres-health";

/// The findings the check can find, by kind.
pub const POSTGRES_HEALTH_FINDINGS: [&str; 8] = [
    "postgres-connections",
    "postgres-blocked-queries",
    "postgres-long-transaction",
    "postgres-table-bloat",
    "postgres-wraparound",
    "postgres-disk",
    "postgres-slot-retaining-wal",
    POSTGRES_STARTUP_PARAMS_STRIPPED,
];

/// A pooler stripped the settings OneUptime's connections start with
/// (`PostgresStartupParamsStripped`).
pub const POSTGRES_STARTUP_PARAMS_STRIPPED: &str = "postgres-startup-params-stripped";

/// `POSTGRES_XID_WRAPAROUND_LIMIT`, and the shares of it worth a look and to fix.
const WRAPAROUND_LIMIT: f64 = 2_000_000_000.0;
const WRAPAROUND_WARN_PERCENT: f64 = 50.0;
const WRAPAROUND_FIX_PERCENT: f64 = 75.0;
/// `POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS`, `POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS`
/// and `POSTGRES_LOCK_WAITS_FIX_COUNT`.
const LOCK_WAIT_COUNTED_AFTER_SECONDS: f64 = 30.0;
const LOCK_WAIT_WARN_AFTER_SECONDS: f64 = 300.0;
const LOCK_WAITS_FIX_COUNT: usize = 5;
/// `POSTGRES_LONG_TRANSACTION_WARN_SECONDS`, `POSTGRES_LONG_TRANSACTION_FIX_SECONDS`
/// and `POSTGRES_HELD_BACK_XMIN_AGE_FIX`.
const LONG_TRANSACTION_WARN_SECONDS: f64 = 3600.0;
const LONG_TRANSACTION_FIX_SECONDS: f64 = 6.0 * 3600.0;
const HELD_BACK_XMIN_AGE_FIX: f64 = 100_000_000.0;
/// `POSTGRES_BLOAT_DEAD_ROWS`, `POSTGRES_BLOAT_DEAD_SHARE` and
/// `POSTGRES_BLOAT_NOT_VACUUMED_SECONDS`.
const BLOAT_DEAD_ROWS: f64 = 1_000_000.0;
const BLOAT_DEAD_SHARE: f64 = 0.2;
const BLOAT_NOT_VACUUMED_SECONDS: f64 = 24.0 * 3600.0;
/// `POSTGRES_BACKUP_APPLICATIONS`: what a backup or a restore connects as.
const BACKUP_APPLICATIONS: [&str; 4] = ["pg_dump", "pg_dumpall", "pg_restore", "oneuptime-backup"];
const GIGABYTE: f64 = 1_000_000_000.0;
/// `POSTGRES_IDLE_SLOT_WARN_BYTES`, `POSTGRES_IDLE_SLOT_FIX_BYTES` and
/// `POSTGRES_IDLE_SLOT_FIX_SHARE_OF_VOLUME`.
const IDLE_SLOT_WARN_BYTES: f64 = GIGABYTE;
const IDLE_SLOT_FIX_BYTES: f64 = 10.0 * GIGABYTE;
const IDLE_SLOT_FIX_SHARE_OF_VOLUME: f64 = 0.2;
/// The longest name of a session a finding shows (`MAX_SESSION_NAME_LENGTH`).
const MAX_SESSION_NAME_LENGTH: usize = 64;
/// At most this many lock waits are read: more says enough (`POSTGRES_LOCK_WAITERS_READ`).
const LOCK_WAITERS_READ: usize = 1000;

/// Where PostgreSQL's volume is, which says how it grows (`PostgresVolumeSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostgresVolumeSource {
    /// The chart's own PostgreSQL.
    Chart,
    /// CloudNativePG, which the chart runs.
    Cnpg,
    /// A PostgreSQL whose disk an operator sized: an external one, or Compose's.
    External,
}

/// The size of PostgreSQL's volume, as the install tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostgresVolume {
    /// Its size.
    pub size_bytes: u64,
    /// Where it is.
    pub source: PostgresVolumeSource,
}

/// The settings OneUptime's pool asks PostgreSQL for as each connection opens
/// (`DATABASE_LOCK_TIMEOUT_MS`, `DATABASE_STATEMENT_TIMEOUT_MS`,
/// `DATABASE_DISABLE_JIT`): a pooler that strips startup parameters leaves
/// them out (`verifyRuntimeSessionSettings`' expectations).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExpectedSession {
    /// `lock_timeout`, in milliseconds; 0 asks for none.
    pub lock_timeout_ms: u64,
    /// `statement_timeout`, in milliseconds; 0 asks for none.
    pub statement_timeout_ms: u64,
    /// `jit = off`.
    pub disable_jit: bool,
}

/// The settings the check reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PostgresHealthSettings {
    /// `POSTGRES_VOLUME_SIZE_BYTES`, with what set it; `None` where the install does not say.
    pub volume: Option<PostgresVolume>,
    /// Whether OneUptime reaches PostgreSQL through PgBouncer.
    pub is_behind_pgbouncer: bool,
    /// What OneUptime's connections start with; `None` where the pool asks
    /// for nothing of its own, as a test's.
    pub session: Option<ExpectedSession>,
}

/// The setting of each volume, as its install names it (`POSTGRES_VOLUME_SETTINGS`).
const CHART_VOLUME_SETTING: &str = "postgresql.primary.persistence.size";
const CNPG_VOLUME_SETTING: &str = "postgresOperator.cnpg.persistence.size";
const EXTERNAL_VOLUME_SETTING: &str = "externalPostgres.volumeSize";
const COMPOSE_VOLUME_SETTING: &str = "POSTGRES_VOLUME_SIZE_BYTES";

impl PostgresHealthSettings {
    /// The settings as this server's environment holds them
    /// (`readPostgresVolume`, `isPostgresBehindPgBouncer`).
    pub fn from_env(env: &EnvSource) -> Self {
        let volume = env
            .get("POSTGRES_VOLUME_SIZE_BYTES")
            .and_then(parse_volume_size)
            .map(|size_bytes| PostgresVolume {
                size_bytes,
                source: match env.get("POSTGRES_VOLUME_SIZE_SETTING").map(str::trim) {
                    Some(CHART_VOLUME_SETTING) => PostgresVolumeSource::Chart,
                    Some(CNPG_VOLUME_SETTING) => PostgresVolumeSource::Cnpg,
                    _ => PostgresVolumeSource::External,
                },
            });
        let lower = |name: &str| {
            env.get(name)
                .map(|value| value.trim().to_lowercase())
                .filter(|value| !value.is_empty())
        };
        let pooler = lower("DATABASE_POOLER").or_else(|| lower("DATABASE_HOST"));
        // The pool's own settings, as ou-app opens its connections with them.
        let session = ou_config::PostgresSessionSettings::from_env(env, &mut Vec::new());
        Self {
            volume,
            is_behind_pgbouncer: pooler.as_deref() == Some("pgbouncer"),
            session: Some(ExpectedSession {
                lock_timeout_ms: session.lock_timeout_ms,
                statement_timeout_ms: session.statement_timeout_ms,
                disable_jit: session.disable_jit,
            }),
        }
    }
}

/// A size in bytes, or a Kubernetes quantity such as `25Gi`
/// (`parsePostgresVolumeSize`); `None` when it is neither.
pub fn parse_volume_size(value: &str) -> Option<u64> {
    let value = value.trim();
    let digits = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(digits);
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if whole.is_empty() || fraction.is_empty() || fraction.contains('.') {
        return None;
    }
    let unit = unit.trim_start();
    let scale = match unit.strip_suffix('B').unwrap_or(unit) {
        "" => 1.0,
        "Ki" => 1024.0,
        "Mi" => 1024.0_f64.powi(2),
        "Gi" => 1024.0_f64.powi(3),
        "Ti" => 1024.0_f64.powi(4),
        "Pi" => 1024.0_f64.powi(5),
        "k" | "K" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        _ => return None,
    };
    let bytes = (number.parse::<f64>().ok()? * scale).floor();
    (bytes.is_finite() && bytes > 0.0).then_some(bytes as u64)
}

/// A PostgreSQL session, as a finding names it (`InstallationHealthPostgresSession`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostgresSession {
    /// Its process ID: 0 for a prepared transaction, which has no session.
    pub pid: i32,
    /// Its role.
    pub user: Option<String>,
    /// What it says it is.
    pub application: Option<String>,
    /// Where it connected from.
    pub client_address: Option<String>,
    /// `active`, `idle in transaction`...; `None` when PostgreSQL hid it.
    pub state: Option<String>,
    /// How long its transaction has been open; `None` when none is, or it is hidden.
    pub transaction_seconds: Option<f64>,
    /// It holds one of OneUptime's migration locks: it runs a migration.
    pub is_migration: bool,
    /// How many transaction IDs it holds vacuum back by; `None` when it holds none.
    pub xmin_age: Option<f64>,
}

impl PostgresSession {
    fn of_row(row: &PgRow, xmin_age: Option<f64>) -> Result<Self, sqlx::Error> {
        Ok(Self {
            pid: row.try_get("pid")?,
            user: named(row.try_get("user_name")?),
            application: named(row.try_get("application_name")?),
            client_address: named(row.try_get("client_address")?),
            state: named(row.try_get("state")?),
            transaction_seconds: row.try_get("transaction_seconds")?,
            is_migration: row.try_get("is_migration")?,
            xmin_age,
        })
    }

    /// A session gone since, or hidden: its process ID alone.
    fn of_pid(pid: i32) -> Self {
        Self {
            pid,
            ..Self::default()
        }
    }

    /// The session in PostgreSQL's own terms, which read the same in every
    /// language: `pid 4123 (psql, oneuptime@10.0.0.5, idle in transaction)`
    /// (`describeSession`).
    pub fn describe(&self) -> String {
        let user = session_name(self.user.as_deref());
        let address = session_name(self.client_address.as_deref());
        let who = match (user, address) {
            (Some(user), Some(address)) => Some(format!("{user}@{address}")),
            (user, address) => user.or(address),
        };
        let parts: Vec<String> = [
            session_name(self.application.as_deref()),
            who,
            session_name(self.state.as_deref()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if parts.is_empty() {
            format!("pid {}", self.pid)
        } else {
            format!("pid {} ({})", self.pid, parts.join(", "))
        }
    }

    fn is_backup(&self) -> bool {
        self.application
            .as_deref()
            .is_some_and(|name| BACKUP_APPLICATIONS.contains(&name.trim().to_lowercase().as_str()))
    }
}

/// A text PostgreSQL answered, trimmed; `None` for none.
fn named(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// `text` on one line: a control character is a space.
fn without_control(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect()
}

/// A part of a session's name, on one line and cut short (`readName`).
fn session_name(text: Option<&str>) -> Option<String> {
    let name = without_control(text?);
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if name.chars().count() > MAX_SESSION_NAME_LENGTH {
        let kept: String = name.chars().take(MAX_SESSION_NAME_LENGTH - 1).collect();
        return Some(format!("{kept}…"));
    }
    Some(name.to_string())
}

/// The lock waits that last (`InstallationHealthPostgresLockWaits`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostgresLockWaits {
    /// Queries that have waited more than 30 seconds for a lock that is not advisory.
    pub waiting_long: usize,
    /// Of those, the ones that have waited more than five minutes.
    pub waiting_very_long: usize,
    /// The longest of those waits, in seconds.
    pub longest_wait_seconds: Option<f64>,
    /// The session most of them wait for, at the head of their chain.
    pub blocker: Option<PostgresSession>,
}

/// A prepared transaction open on OneUptime's database.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTransaction {
    /// Its gid, as `COMMIT PREPARED` needs it.
    pub gid: String,
    /// How long ago it was prepared.
    pub prepared_seconds: Option<f64>,
    /// How many transaction IDs it holds vacuum back by.
    pub xmin_age: Option<f64>,
}

/// A replication slot that holds vacuum back.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingSlot {
    /// Its name.
    pub name: String,
    /// How many transaction IDs it holds vacuum back by.
    pub xmin_age: Option<f64>,
}

/// What holds back vacuum in OneUptime's database
/// (`InstallationHealthPostgresVacuumHolders`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VacuumHolders {
    /// The client session whose transaction has been open longest.
    pub oldest_transaction: Option<PostgresSession>,
    /// The client session that holds vacuum back by the most transaction IDs.
    pub oldest_snapshot: Option<PostgresSession>,
    /// The prepared transaction open longest.
    pub oldest_prepared: Option<PreparedTransaction>,
    /// The replication slot that holds vacuum back most.
    pub oldest_slot: Option<HoldingSlot>,
}

/// The table with the most dead rows vacuum has not cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct BloatedTable {
    /// As SQL names it: its schema and its name, quoted where they need it.
    pub table: String,
    /// Its dead rows.
    pub dead_rows: f64,
    /// Its live rows.
    pub live_rows: f64,
    /// Since vacuum last ran on it; `None` when PostgreSQL has no record of it.
    pub vacuumed_seconds_ago: Option<f64>,
}

/// The replication slot nothing uses that keeps the most WAL.
#[derive(Debug, Clone, PartialEq)]
pub struct IdleSlot {
    /// Its name.
    pub name: String,
    /// The WAL it keeps.
    pub retained_bytes: f64,
}

/// PostgreSQL's health, as it was read (`PostgresDoctorHealthSnapshot`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostgresHealthSnapshot {
    /// Every role's connections (`pg_stat_database.numbackends`).
    pub backends: Option<f64>,
    /// What OneUptime's role can open: `max_connections` less the reserved slots.
    pub usable_connections: Option<f64>,
    /// The lock waits that last.
    pub lock_waits: Option<PostgresLockWaits>,
    /// What holds vacuum back.
    pub vacuum_holders: Option<VacuumHolders>,
    /// The table vacuum has not cleaned.
    pub bloated_table: Option<BloatedTable>,
    /// The largest transaction ID age of any database.
    pub transaction_id_age: Option<f64>,
    /// The largest multixact ID age of any database.
    pub multixact_id_age: Option<f64>,
    /// Every database's size OneUptime's role may connect to, where the volume's size is known.
    pub databases_bytes: Option<f64>,
    /// The WAL PostgreSQL keeps, where the volume's size is known.
    pub wal_bytes: Option<f64>,
    /// The replication slot nothing uses that keeps the most WAL.
    pub idle_slot: Option<IdleSlot>,
    /// What a connection of OneUptime's pool runs with, where it asks for
    /// settings of its own (`PostgresSessionDiagnostics`).
    pub session: Option<SessionRead>,
    /// The last write PostgreSQL refused for its full disk, as a process kept
    /// it in Valkey (`PostgresDiskFullWrites.read`).
    pub disk_full_write: Option<DiskFullWrite>,
    /// What could not be read, each with why.
    pub unread: Vec<String>,
}

/// What `SHOW lock_timeout`, `SHOW statement_timeout` and `SHOW jit` answer
/// through OneUptime's pool, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRead {
    /// `lock_timeout`; `None` when it does not read as a length of time.
    pub lock_timeout_ms: Option<u64>,
    /// `statement_timeout`; the same.
    pub statement_timeout_ms: Option<u64>,
    /// Whether `jit` is `on`.
    pub is_jit_on: bool,
}

impl SessionRead {
    /// Whether a pooler stripped what `expected` asks for: a timeout of 0 where
    /// one was asked for, or JIT on where it was asked off
    /// (`startupParametersStripped`, `lockTimeoutStripped`, `jitStripped`).
    pub fn is_stripped(&self, expected: &ExpectedSession) -> bool {
        let is_lost = |asked: u64, runs: Option<u64>| asked > 0 && runs == Some(0);
        is_lost(expected.lock_timeout_ms, self.lock_timeout_ms)
            || is_lost(expected.statement_timeout_ms, self.statement_timeout_ms)
            || (expected.disable_jit && self.is_jit_on)
    }
}

/// A length of time as `SHOW` answers it - `0`, `3s`, `500ms`, `1min` - in
/// milliseconds; `None` when it is none (`parsePostgresDurationToMs`).
pub fn parse_duration_ms(raw: &str) -> Option<u64> {
    let text = raw.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    if text == "0" {
        return Some(0);
    }
    let digits = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let amount: f64 = number
        .parse()
        .ok()
        .filter(|amount: &f64| amount.is_finite())?;
    let scale = match unit.trim() {
        "us" => 0.001,
        "" | "ms" => 1.0,
        "s" => 1000.0,
        "min" => 60_000.0,
        "h" => 3_600_000.0,
        "d" => 86_400_000.0,
        _ => return None,
    };
    Some((amount * scale) as u64)
}

/// What a connection of `pool` runs with: one connection, as a query of
/// OneUptime's would get.
async fn read_session(pool: &PgPool) -> Result<SessionRead, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let lock: String = sqlx::query_scalar("SHOW lock_timeout")
        .fetch_one(&mut *connection)
        .await?;
    let statement: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&mut *connection)
        .await?;
    let jit: String = sqlx::query_scalar("SHOW jit")
        .fetch_one(&mut *connection)
        .await?;
    Ok(SessionRead {
        lock_timeout_ms: parse_duration_ms(&lock),
        statement_timeout_ms: parse_duration_ms(&statement),
        is_jit_on: jit.trim().eq_ignore_ascii_case("on"),
    })
}

const CONNECTION_COUNTS_SQL: &str = r#"SELECT
  (SELECT setting::float8 FROM pg_settings WHERE name = 'max_connections') AS max_connections,
  COALESCE((SELECT setting::float8 FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
    + COALESCE((SELECT setting::float8 FROM pg_settings WHERE name = 'reserved_connections'), 0)
    AS reserved_connections,
  (SELECT COALESCE(sum(numbackends), 0)::float8 FROM pg_stat_database) AS backends"#;

const WRAPAROUND_AGES_SQL: &str = r#"SELECT
  max(age(datfrozenxid))::float8 AS max_xid_age,
  max(mxid_age(datminmxid))::float8 AS max_mxid_age
FROM pg_database"#;

/// What a session is named by, of a `pg_stat_activity a`.
const SESSION_FIELDS_SQL: &str = r#"a.pid,
  a.usename::text AS user_name,
  a.application_name,
  host(a.client_addr) AS client_address,
  a.state,
  EXTRACT(EPOCH FROM (now() - a.xact_start))::float8 AS transaction_seconds"#;

/// The sessions that hold one of the migrations' advisory locks, which this
/// release's migrations and the Node release's hold alike.
static MIGRATING_PIDS_SQL: LazyLock<String> = LazyLock::new(|| {
    let locks: Vec<String> = [
        DATA_MIGRATION_ADVISORY_LOCK_ID,
        STARTUP_MIGRATION_ADVISORY_LOCK_ID,
        SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
    ]
    .into_iter()
    .map(|lock| {
        let (class, object) = advisory_lock_parts(lock);
        format!("({class}, {object})")
    })
    .collect();
    format!(
        r#"SELECT l.pid FROM pg_locks l
    WHERE l.granted
      AND l.locktype = 'advisory'
      AND l.objsubid = 1
      AND (l.classid::bigint, l.objid::bigint) IN ({})"#,
        locks.join(", ")
    )
});

/// The queries of OneUptime's database that wait for a lock, the longest
/// waiting first: never their text (`POSTGRES_LOCK_WAITERS_SQL`).
static LOCK_WAITERS_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"SELECT
  a.pid,
  a.wait_event = 'advisory' AS is_advisory,
  EXTRACT(EPOCH FROM (now() - a.state_change))::float8 AS waited_seconds,
  pg_blocking_pids(a.pid) AS blocking_pids
FROM pg_stat_activity a
WHERE a.wait_event_type = 'Lock'
  AND a.datname = current_database()
  AND a.pid <> pg_backend_pid()
ORDER BY a.state_change
LIMIT {LOCK_WAITERS_READ}"#
    )
});

static SESSION_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"SELECT {SESSION_FIELDS_SQL},
  COALESCE(a.pid IN (
    {}
  ), false) AS is_migration
FROM pg_stat_activity a
WHERE a.pid = $1"#,
        *MIGRATING_PIDS_SQL
    )
});

/// What holds vacuum back, one row a kind (`POSTGRES_VACUUM_HOLDERS_SQL`).
static VACUUM_HOLDERS_SQL: LazyLock<String> = LazyLock::new(|| {
    const XMIN_AGE_SQL: &str = "GREATEST(age(a.backend_xid), age(a.backend_xmin))::float8";
    format!(
        r#"SELECT
  h.kind,
  h.pid,
  h.user_name,
  h.application_name,
  h.client_address,
  h.state,
  h.transaction_seconds,
  h.xmin_age,
  h.name,
  COALESCE(h.pid IN (
    {migrating}
  ), false) AS is_migration
FROM (
  (SELECT 'transaction' AS kind,
    {SESSION_FIELDS_SQL},
    {XMIN_AGE_SQL} AS xmin_age,
    NULL::text AS name
  FROM pg_stat_activity a
  WHERE a.datname = current_database()
    AND a.pid <> pg_backend_pid()
    AND a.backend_type = 'client backend'
    AND a.xact_start IS NOT NULL
  ORDER BY a.xact_start
  LIMIT 1)
  UNION ALL
  (SELECT 'snapshot',
    {SESSION_FIELDS_SQL},
    {XMIN_AGE_SQL},
    NULL::text
  FROM pg_stat_activity a
  WHERE a.datname = current_database()
    AND a.pid <> pg_backend_pid()
    AND a.usesysid IS NOT NULL
    AND (a.backend_type IS NULL OR a.backend_type = 'client backend')
    AND (a.backend_xid IS NOT NULL OR a.backend_xmin IS NOT NULL)
  ORDER BY {XMIN_AGE_SQL} DESC
  LIMIT 1)
  UNION ALL
  (SELECT 'prepared',
    NULL::int,
    p.owner::text,
    NULL::text,
    NULL::text,
    NULL::text,
    EXTRACT(EPOCH FROM (now() - p.prepared))::float8,
    age(p.transaction)::float8,
    p.gid
  FROM pg_prepared_xacts p
  WHERE p.database = current_database()
  ORDER BY p.prepared
  LIMIT 1)
  UNION ALL
  (SELECT 'slot',
    NULL::int,
    NULL::text,
    NULL::text,
    NULL::text,
    NULL::text,
    NULL::float8,
    GREATEST(age(s.xmin), age(s.catalog_xmin))::float8,
    s.slot_name::text
  FROM pg_replication_slots s
  WHERE s.xmin IS NOT NULL OR s.catalog_xmin IS NOT NULL
  ORDER BY GREATEST(age(s.xmin), age(s.catalog_xmin)) DESC
  LIMIT 1)
) h"#,
        migrating = *MIGRATING_PIDS_SQL
    )
});

static BLOATED_TABLE_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"SELECT
  quote_ident(s.schemaname) || '.' || quote_ident(s.relname) AS table_name,
  s.n_dead_tup::float8 AS dead_rows,
  s.n_live_tup::float8 AS live_rows,
  EXTRACT(EPOCH FROM (now() - GREATEST(s.last_vacuum, s.last_autovacuum)))::float8 AS vacuumed_seconds_ago
FROM pg_stat_user_tables s
WHERE s.n_dead_tup > {BLOAT_DEAD_ROWS}
  AND s.n_dead_tup > s.n_live_tup * {BLOAT_DEAD_SHARE}
  AND COALESCE(GREATEST(s.last_vacuum, s.last_autovacuum), '-infinity'::timestamptz)
    < now() - interval '{BLOAT_NOT_VACUUMED_SECONDS} seconds'
  AND NOT EXISTS (
    SELECT 1 FROM pg_stat_progress_vacuum v WHERE v.relid = s.relid
  )
ORDER BY s.n_dead_tup DESC
LIMIT 1"#
    )
});

pub(crate) const DATABASES_SIZE_SQL: &str = r#"SELECT COALESCE(sum(pg_database_size(oid)), 0)::float8
FROM pg_database
WHERE has_database_privilege(oid, 'CONNECT')"#;

pub(crate) const WAL_SIZE_SQL: &str = "SELECT COALESCE(sum(size), 0)::float8 FROM pg_ls_waldir()";

const IDLE_SLOT_SQL: &str = r#"SELECT slot_name, retained_bytes
FROM (
  SELECT
    slot_name::text AS slot_name,
    CASE WHEN pg_is_in_recovery() THEN NULL
         ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) END::float8 AS retained_bytes
  FROM pg_replication_slots
  WHERE NOT active
    AND restart_lsn IS NOT NULL
) slots
WHERE retained_bytes > 0
ORDER BY retained_bytes DESC
LIMIT 1"#;

/// Reads PostgreSQL's health through `pool` (`getPostgresDoctorHealth`):
/// each query fails alone, and what it would have read is said in `unread`.
pub async fn read_postgres_health(
    pool: &PgPool,
    settings: &PostgresHealthSettings,
) -> PostgresHealthSnapshot {
    let mut snapshot = PostgresHealthSnapshot::default();
    let mut unread = Vec::new();
    let mut failed = |what: &str, err: &sqlx::Error| {
        tracing::debug!(error = %err, what, "OneUptime Health could not read part of PostgreSQL's health.");
        unread.push(format!(
            "{what}: {}",
            scrub_secrets_from_message(&err.to_string())
        ));
    };

    match read_connection_counts(pool).await {
        Ok((backends, usable)) => {
            snapshot.backends = backends;
            snapshot.usable_connections = usable;
        }
        Err(err) => failed("the connections", &err),
    }
    match read_lock_waits(pool, LOCK_WAIT_COUNTED_AFTER_SECONDS).await {
        Ok(waits) => snapshot.lock_waits = Some(waits),
        Err(err) => failed("the lock waits", &err),
    }
    match read_vacuum_holders(pool).await {
        Ok(holders) => snapshot.vacuum_holders = Some(holders),
        Err(err) => failed("the open transactions", &err),
    }
    match read_bloated_table(pool).await {
        Ok(table) => snapshot.bloated_table = table,
        Err(err) => failed("the dead rows", &err),
    }
    let ages = sqlx::query_as::<_, (Option<f64>, Option<f64>)>(WRAPAROUND_AGES_SQL)
        .fetch_one(pool)
        .await;
    match ages {
        Ok((transaction_id, multixact_id)) => {
            snapshot.transaction_id_age = transaction_id;
            snapshot.multixact_id_age = multixact_id;
        }
        Err(err) => failed("the transaction ID age", &err),
    }
    if settings.volume.is_some() {
        match sqlx::query_scalar(DATABASES_SIZE_SQL).fetch_one(pool).await {
            Ok(bytes) => snapshot.databases_bytes = bytes,
            Err(err) => failed("the databases' size", &err),
        }
        // A role without pg_monitor may not read it: it is then counted as none, and said so.
        match sqlx::query_scalar(WAL_SIZE_SQL).fetch_one(pool).await {
            Ok(bytes) => snapshot.wal_bytes = bytes,
            Err(err) => failed("the WAL", &err),
        }
    }
    let slot = sqlx::query_as::<_, (String, f64)>(IDLE_SLOT_SQL)
        .fetch_optional(pool)
        .await;
    match slot {
        Ok(slot) => {
            snapshot.idle_slot = slot.map(|(name, retained_bytes)| IdleSlot {
                name,
                retained_bytes,
            });
        }
        Err(err) => failed("the replication slots", &err),
    }
    if settings.session.is_some() {
        match read_session(pool).await {
            Ok(session) => snapshot.session = Some(session),
            Err(err) => failed("the session settings", &err),
        }
    }
    snapshot.unread = unread;
    snapshot
}

/// Reads PostgreSQL's health through a connection of the check's own, outside
/// OneUptime's `pool` and opened as the pool opens its own, then closes it:
/// for while every connection of the pool is in use and PostgreSQL answers,
/// as the Node release's doctor read it through its own connection (#12767),
/// so its lock waits and long transactions are named all the same. Opened
/// with the pool's settings, it runs with what a connection of the pool
/// would. `Err` when PostgreSQL turns it away.
pub async fn read_postgres_health_outside_pool(
    pool: &PgPool,
    settings: &PostgresHealthSettings,
) -> Result<PostgresHealthSnapshot, sqlx::Error> {
    let own = PgPoolOptions::new()
        .max_connections(1)
        .min_connections(0)
        .acquire_timeout(OWN_CONNECTION_DEADLINE)
        .test_before_acquire(false)
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let snapshot = read_postgres_health(&own, settings).await;
    own.close().await;
    Ok(snapshot)
}

pub(crate) async fn read_connection_counts(
    pool: &PgPool,
) -> Result<(Option<f64>, Option<f64>), sqlx::Error> {
    let (max, reserved, backends): (Option<f64>, f64, f64) = sqlx::query_as(CONNECTION_COUNTS_SQL)
        .fetch_one(pool)
        .await?;
    Ok((
        Some(backends),
        max.map(|max| (max - reserved.max(0.0)).max(1.0)),
    ))
}

/// A query that waits for a lock, and the process IDs it waits for.
#[derive(Debug, Clone, PartialEq)]
struct LockWaiter {
    is_advisory: bool,
    waited_seconds: f64,
    blocking_pids: Vec<i32>,
}

/// The sessions at the head of `waiter`'s chain: the ones that do not wait
/// themselves (`getHeadsOf`).
fn heads_of(pid: i32, waiter: &LockWaiter, waiters: &BTreeMap<i32, LockWaiter>) -> HashSet<i32> {
    let mut heads = HashSet::new();
    let mut seen = HashSet::from([pid]);
    let mut next: VecDeque<i32> = waiter.blocking_pids.iter().copied().collect();
    while let Some(pid) = next.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        match waiters
            .get(&pid)
            .filter(|ahead| !ahead.blocking_pids.is_empty())
        {
            Some(ahead) => next.extend(ahead.blocking_pids.iter().copied()),
            None => {
                heads.insert(pid);
            }
        }
    }
    heads
}

/// The head most of the waits that count wait behind (`getMostWaitedFor`).
fn most_waited_for(
    counted: &[(i32, &LockWaiter)],
    waiters: &BTreeMap<i32, LockWaiter>,
) -> Option<i32> {
    let mut counts: HashMap<i32, usize> = HashMap::new();
    for (pid, waiter) in counted {
        for head in heads_of(*pid, waiter, waiters) {
            *counts.entry(head).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(pid, count)| (*count, std::cmp::Reverse(*pid)))
        .map(|(pid, _)| pid)
}

/// The waits that last longer than `counted_after` seconds, and whom most of them wait for.
async fn read_lock_waits(
    pool: &PgPool,
    counted_after: f64,
) -> Result<PostgresLockWaits, sqlx::Error> {
    let rows = sqlx::query(AssertSqlSafe(LOCK_WAITERS_SQL.as_str()))
        .fetch_all(pool)
        .await?;
    let mut waiters = BTreeMap::new();
    for row in &rows {
        waiters.insert(
            row.try_get::<i32, _>("pid")?,
            LockWaiter {
                is_advisory: row.try_get("is_advisory")?,
                waited_seconds: row
                    .try_get::<Option<f64>, _>("waited_seconds")?
                    .unwrap_or(0.0),
                blocking_pids: row.try_get("blocking_pids")?,
            },
        );
    }
    let counted: Vec<(i32, &LockWaiter)> = waiters
        .iter()
        .filter(|(_, waiter)| !waiter.is_advisory && waiter.waited_seconds > counted_after)
        .map(|(pid, waiter)| (*pid, waiter))
        .collect();
    let blocker = match most_waited_for(&counted, &waiters) {
        None => None,
        // A prepared transaction has no session to read.
        Some(0) => Some(PostgresSession::of_pid(0)),
        Some(pid) => Some(
            sqlx::query(AssertSqlSafe(SESSION_SQL.as_str()))
                .bind(pid)
                .fetch_optional(pool)
                .await?
                .map(|row| PostgresSession::of_row(&row, None))
                .transpose()?
                .unwrap_or_else(|| PostgresSession::of_pid(pid)),
        ),
    };
    Ok(PostgresLockWaits {
        waiting_long: counted.len(),
        waiting_very_long: counted
            .iter()
            .filter(|(_, waiter)| waiter.waited_seconds > LOCK_WAIT_WARN_AFTER_SECONDS)
            .count(),
        longest_wait_seconds: counted
            .iter()
            .map(|(_, waiter)| waiter.waited_seconds)
            .max_by(f64::total_cmp),
        blocker,
    })
}

async fn read_vacuum_holders(pool: &PgPool) -> Result<VacuumHolders, sqlx::Error> {
    let rows = sqlx::query(AssertSqlSafe(VACUUM_HOLDERS_SQL.as_str()))
        .fetch_all(pool)
        .await?;
    let mut holders = VacuumHolders::default();
    for row in &rows {
        let xmin_age: Option<f64> = row.try_get("xmin_age")?;
        match row.try_get::<String, _>("kind")?.as_str() {
            "transaction" => {
                holders.oldest_transaction = Some(PostgresSession::of_row(row, xmin_age)?);
            }
            "snapshot" => holders.oldest_snapshot = Some(PostgresSession::of_row(row, xmin_age)?),
            "prepared" => {
                holders.oldest_prepared = Some(PreparedTransaction {
                    gid: row.try_get("name")?,
                    prepared_seconds: row.try_get("transaction_seconds")?,
                    xmin_age,
                });
            }
            _ => {
                holders.oldest_slot = Some(HoldingSlot {
                    name: row.try_get("name")?,
                    xmin_age,
                });
            }
        }
    }
    Ok(holders)
}

async fn read_bloated_table(pool: &PgPool) -> Result<Option<BloatedTable>, sqlx::Error> {
    sqlx::query(AssertSqlSafe(BLOATED_TABLE_SQL.as_str()))
        .fetch_optional(pool)
        .await?
        .map(|row| {
            Ok(BloatedTable {
                table: row.try_get("table_name")?,
                dead_rows: row.try_get("dead_rows")?,
                live_rows: row.try_get("live_rows")?,
                vacuumed_seconds_ago: row.try_get("vacuumed_seconds_ago")?,
            })
        })
        .transpose()
}

// ---------------------------------------------------------------------------
// What it says (`postgresHealthFindings`, `postgresDiskFindings`)
// ---------------------------------------------------------------------------

/// A whole number as a finding writes it (`Math.round`, `Math.floor` before).
fn whole(value: f64) -> String {
    format!("{}", (value + 0.5).floor())
}

fn floored(value: f64) -> String {
    format!("{}", value.floor())
}

fn level(is_fix: bool) -> InstallationHealthLevel {
    if is_fix {
        InstallationHealthLevel::Fix
    } else {
        InstallationHealthLevel::Warn
    }
}

/// Millions, to a tenth: 123456789 is 123.5 (`toMillions`).
fn millions(value: f64) -> f64 {
    (value / 100_000.0 + 0.5).floor() / 10.0
}

/// A finding of PostgreSQL's page, in the words of `install_kind`.
fn of_postgres(id: &str, is_fix: bool, install_kind: InstallKind) -> FindingBuilder {
    finding(id, level(is_fix), install_kind).admin_path(catalogue().admin_path("postgres"))
}

/// A finding said in the words of `case` (`postgresLockWaits.session`) with
/// its own fix (`postgresLockWaits.sessionFix`), where it has them.
fn in_words_of(built: FindingBuilder, group: &str, case: &str) -> FindingBuilder {
    let catalogue = catalogue();
    built
        .words(catalogue.word(&format!("{group}.{case}")))
        .fix(catalogue.word(&format!("{group}.{case}Fix")))
}

/// Every finding of PostgreSQL's health in `snapshot`.
pub fn postgres_health_findings(
    snapshot: &PostgresHealthSnapshot,
    settings: &PostgresHealthSettings,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let mut findings: Vec<HealthFinding> = [
        connections_finding(snapshot, settings, install_kind),
        lock_waits_finding(snapshot.lock_waits.as_ref(), install_kind),
        long_transaction_finding(snapshot.vacuum_holders.as_ref(), install_kind),
        table_bloat_finding(snapshot, install_kind),
        wraparound_finding(snapshot, install_kind),
    ]
    .into_iter()
    .flatten()
    .collect();
    findings.extend(disk_findings(snapshot, settings, install_kind));
    // A pooler stripped the settings OneUptime's connections start with.
    let is_stripped = settings
        .session
        .zip(snapshot.session)
        .is_some_and(|(expected, read)| read.is_stripped(&expected));
    if is_stripped {
        findings.push(of_postgres(POSTGRES_STARTUP_PARAMS_STRIPPED, false, install_kind).build());
    }
    findings
}

fn connections_finding(
    snapshot: &PostgresHealthSnapshot,
    settings: &PostgresHealthSettings,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let in_use = snapshot.backends?;
    let limit = snapshot.usable_connections?;
    let percent = in_use / limit * 100.0;
    let catalogue = catalogue();
    let id = "postgres-connections";
    let built = if settings.is_behind_pgbouncer {
        // PgBouncer's pools hold the count where they are meant to.
        if percent < POSTGRES_CONNECTIONS_CRITICAL_PERCENT {
            return None;
        }
        finding(id, InstallationHealthLevel::Fix, install_kind)
            .fix(&catalogue.install_words("postgresConnectionsBehindPgBouncer", install_kind))
            .admin_path(catalogue.admin_path("postgres"))
    } else {
        if percent < POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT {
            return None;
        }
        // Where its limits, trend and setting are, on every edition.
        finding(
            id,
            level(percent >= POSTGRES_CONNECTIONS_CRITICAL_PERCENT),
            install_kind,
        )
        .admin_path(catalogue.admin_path("capacity"))
    };
    Some(
        built
            .value("active", floored(in_use))
            .value("max", floored(limit))
            .value("percent", whole(percent))
            .build(),
    )
}

/// The lock waits' finding (`getLockWaits`): something to fix once five
/// queries have waited more than 30 seconds, worth a look once one has waited
/// more than five minutes. Behind a migration it stays worth a look: the fix
/// is to let it finish.
fn lock_waits_finding(
    waits: Option<&PostgresLockWaits>,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let waits = waits?;
    if waits.waiting_long < LOCK_WAITS_FIX_COUNT && waits.waiting_very_long == 0 {
        return None;
    }
    let blocker = waits.blocker.as_ref();
    let is_migration = blocker.is_some_and(|blocker| blocker.pid > 0 && blocker.is_migration);
    let mut built = of_postgres(
        "postgres-blocked-queries",
        waits.waiting_long >= LOCK_WAITS_FIX_COUNT && !is_migration,
        install_kind,
    );
    if let Some(blocker) = blocker {
        built = in_words_of(
            built,
            "postgresLockWaits",
            match (blocker.pid, blocker.is_migration) {
                (0, _) => "prepared",
                (_, true) => "migration",
                (_, false) => "session",
            },
        );
        if blocker.pid > 0 {
            built = built
                .value("pid", blocker.pid.to_string())
                .value("session", blocker.describe());
        }
    }
    Some(
        built
            .plural(
                "queries",
                catalogue().plural("postgresQueries", waits.waiting_long as u64),
            )
            .plural(
                "waited",
                length_of_time(
                    waits
                        .longest_wait_seconds
                        .unwrap_or(LOCK_WAIT_COUNTED_AFTER_SECONDS),
                ),
            )
            .build(),
    )
}

/// What holds vacuum back most.
#[derive(Debug, Clone, PartialEq)]
enum Holder<'a> {
    Session(&'a PostgresSession),
    /// A prepared transaction, by its gid as SQL quotes it.
    Prepared(String),
    /// A replication slot, by its name.
    Slot(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Held<'a> {
    holder: Holder<'a>,
    open_seconds: Option<f64>,
    xmin_age: Option<f64>,
    is_fix: bool,
}

/// A count or an age above zero.
fn above_zero(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

/// Whether holding vacuum back this long, or by this much, is worth saying:
/// `Some(true)` is something to fix (`judgeHolding`).
fn judge_holding(open_seconds: Option<f64>, xmin_age: Option<f64>) -> Option<bool> {
    let is_open_past = |limit: f64| open_seconds.is_some_and(|open| open > limit);
    let is_fix = is_open_past(LONG_TRANSACTION_FIX_SECONDS)
        || xmin_age.is_some_and(|age| age > HELD_BACK_XMIN_AGE_FIX);
    (is_fix || is_open_past(LONG_TRANSACTION_WARN_SECONDS)).then_some(is_fix)
}

/// What holds vacuum back most, of what is worth saying: what is to fix
/// first, then by how many transaction IDs, then the longest open
/// (`getVacuumHolder`).
fn vacuum_holder(holders: Option<&VacuumHolders>) -> Option<Held<'_>> {
    let holders = holders?;
    let mut held: Vec<Held<'_>> = Vec::new();
    let mut seen = HashSet::new();
    for session in [&holders.oldest_transaction, &holders.oldest_snapshot]
        .into_iter()
        .flatten()
    {
        if !seen.insert(session.pid) {
            continue;
        }
        let open_seconds = session.transaction_seconds.filter(|open| *open >= 0.0);
        let xmin_age = above_zero(session.xmin_age);
        if let Some(is_fix) = judge_holding(open_seconds, xmin_age) {
            held.push(Held {
                holder: Holder::Session(session),
                open_seconds,
                xmin_age,
                // A migration is let to finish: never something to fix.
                is_fix: is_fix && !session.is_migration,
            });
        }
    }
    if let Some(prepared) = &holders.oldest_prepared {
        let open_seconds = prepared.prepared_seconds.filter(|open| *open >= 0.0);
        let xmin_age = above_zero(prepared.xmin_age);
        if let (Some(_), Some(is_fix)) = (open_seconds, judge_holding(open_seconds, xmin_age)) {
            held.push(Held {
                holder: Holder::Prepared(sql_literal(&without_control(&prepared.gid))),
                open_seconds,
                xmin_age,
                is_fix,
            });
        }
    }
    if let Some(slot) = &holders.oldest_slot {
        // A slot has no transaction open, only how far it holds vacuum back.
        let xmin_age = above_zero(slot.xmin_age);
        if judge_holding(None, xmin_age).is_some() {
            held.push(Held {
                holder: Holder::Slot(without_control(&slot.name)),
                open_seconds: None,
                xmin_age,
                is_fix: true,
            });
        }
    }
    let by = |value: Option<f64>| value.unwrap_or(-1.0);
    held.into_iter().reduce(|most, next| {
        let order = next
            .is_fix
            .cmp(&most.is_fix)
            .then(by(next.xmin_age).total_cmp(&by(most.xmin_age)))
            .then(by(next.open_seconds).total_cmp(&by(most.open_seconds)));
        if order == Ordering::Greater {
            next
        } else {
            most
        }
    })
}

/// A string as SQL quotes it: `'it''s'`.
fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The long transaction's finding (`getLongTransaction`): what holds vacuum
/// back most, named with what ends it.
fn long_transaction_finding(
    holders: Option<&VacuumHolders>,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    const GROUP: &str = "postgresLongTransaction";
    let held = vacuum_holder(holders)?;
    let catalogue = catalogue();
    let built = of_postgres("postgres-long-transaction", held.is_fix, install_kind);
    let xids = || {
        catalogue.plural_to_a_tenth(
            "postgresTransactionIds",
            millions(held.xmin_age.unwrap_or(0.0)),
        )
    };
    Some(
        match (&held.holder, held.open_seconds) {
            (Holder::Prepared(gid), open) => in_words_of(built, GROUP, "prepared")
                .value("gid", gid.clone())
                .plural("open", length_of_time(open.unwrap_or(0.0))),
            (Holder::Slot(name), _) => in_words_of(built, GROUP, "slot")
                .value("slot", name.clone())
                .plural("xids", xids()),
            (Holder::Session(session), open) => {
                let case = if session.is_migration {
                    "migration"
                } else if session.is_backup() {
                    "backup"
                } else {
                    "session"
                };
                let built = in_words_of(built, GROUP, case)
                    .value("pid", session.pid.to_string())
                    .value("session", session.describe());
                match open {
                    Some(open) => built.plural("open", length_of_time(open)),
                    // How long it has been open is hidden from OneUptime's
                    // role: said by how far it holds vacuum back.
                    None => built
                        .words(catalogue.word("postgresLongTransaction.snapshot"))
                        .plural("xids", xids()),
                }
            }
        }
        .build(),
    )
}

/// The bloated table's finding (`getTableBloat`), worth a look: its fix names
/// what holds vacuum back, when something does.
fn table_bloat_finding(
    snapshot: &PostgresHealthSnapshot,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let table = snapshot.bloated_table.as_ref()?;
    let is_vacuumed = table
        .vacuumed_seconds_ago
        .is_some_and(|ago| ago <= BLOAT_NOT_VACUUMED_SECONDS);
    if table.dead_rows <= BLOAT_DEAD_ROWS
        || table.dead_rows <= table.live_rows * BLOAT_DEAD_SHARE
        || is_vacuumed
    {
        return None;
    }
    let catalogue = catalogue();
    let mut built = of_postgres("postgres-table-bloat", false, install_kind)
        .value("table", without_control(&table.table))
        .plural(
            "rows",
            catalogue.plural_to_a_tenth("postgresDeadRows", millions(table.dead_rows)),
        );
    built = match table.vacuumed_seconds_ago {
        Some(ago) => built.plural("since", length_of_time(ago)),
        None => built.words(catalogue.word("postgresTableBloat.neverVacuumed")),
    };
    if let Some(held) = vacuum_holder(snapshot.vacuum_holders.as_ref()) {
        built = match held.holder {
            Holder::Session(session) => built
                .value("session", session.describe())
                .fix(catalogue.word("postgresTableBloat.heldBySessionFix")),
            Holder::Prepared(gid) => built
                .value("gid", gid)
                .fix(catalogue.word("postgresTableBloat.heldByPreparedFix")),
            Holder::Slot(name) => built
                .value("slot", name)
                .fix(catalogue.word("postgresTableBloat.heldBySlotFix")),
        };
    }
    Some(built.build())
}

/// The older of transaction ID and multixact ID age, named.
fn wraparound_finding(
    snapshot: &PostgresHealthSnapshot,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let transaction_id = above_zero(snapshot.transaction_id_age).unwrap_or(0.0);
    let multixact_id = above_zero(snapshot.multixact_id_age).unwrap_or(0.0);
    let percent = transaction_id.max(multixact_id) / WRAPAROUND_LIMIT * 100.0;
    if percent < WRAPAROUND_WARN_PERCENT {
        return None;
    }
    let mut built = of_postgres(
        "postgres-wraparound",
        percent >= WRAPAROUND_FIX_PERCENT,
        install_kind,
    )
    .value("percent", whole(percent));
    if multixact_id > transaction_id {
        built = built.words(catalogue().sentence("postgresMultixactWraparound"));
    }
    Some(built.build())
}

/// A slot nothing uses that keeps more than 1 GB of WAL, whose name the
/// statement that drops it can hold (`readIdleSlot`).
fn idle_slot(snapshot: &PostgresHealthSnapshot) -> Option<&IdleSlot> {
    snapshot.idle_slot.as_ref().filter(|slot| {
        (1..=63).contains(&slot.name.len())
            && slot
                .name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            && slot.retained_bytes > IDLE_SLOT_WARN_BYTES
    })
}

/// Whether a slot nothing uses is something to fix: past 10 GB, or past a
/// fifth of the volume where its size is known (`isIdleSlotFix`).
fn is_idle_slot_fix(slot: &IdleSlot, volume: Option<PostgresVolume>) -> bool {
    slot.retained_bytes > IDLE_SLOT_FIX_BYTES
        || volume.is_some_and(|volume| {
            slot.retained_bytes > volume.size_bytes as f64 * IDLE_SLOT_FIX_SHARE_OF_VOLUME
        })
}

/// Bytes as a finding writes them; none for what is not a size.
fn size(bytes: f64) -> String {
    format_bytes(bytes.clamp(0.0, 9_007_199_254_740_991.0) as u64)
}

/// The fix that gives PostgreSQL's disk room, on this install, and the
/// setting it names (`getGrowFix`): the chart's claim, CloudNativePG's, an
/// external disk's size, or - where the volume's size is not known - the
/// install's own words.
fn grow_fix(
    volume: Option<PostgresVolume>,
    install_kind: InstallKind,
) -> (String, Option<&'static str>) {
    let catalogue = catalogue();
    match volume.map(|volume| volume.source) {
        None => (
            catalogue.install_words("postgresDiskFull", install_kind),
            None,
        ),
        Some(PostgresVolumeSource::Chart) => (
            catalogue.word("postgresDisk.chartFix").to_string(),
            Some(CHART_VOLUME_SETTING),
        ),
        Some(PostgresVolumeSource::Cnpg) => (
            catalogue.word("postgresDisk.cnpgFix").to_string(),
            Some(CNPG_VOLUME_SETTING),
        ),
        Some(PostgresVolumeSource::External) => (
            catalogue.install_words("postgresDiskExternal", install_kind),
            Some(if install_kind == InstallKind::Kubernetes {
                EXTERNAL_VOLUME_SETTING
            } else {
                COMPOSE_VOLUME_SETTING
            }),
        ),
    }
}

/// PostgreSQL's error, as a finding quotes it: without its trailing full
/// stop, and "No space left on device" where it said nothing (`toErrorWords`).
fn error_words(error: &str) -> String {
    let words = error.trim().trim_end_matches('.');
    if words.is_empty() {
        "No space left on device".to_string()
    } else {
        words.to_string()
    }
}

/// PostgreSQL's disk while it answers (`postgresDiskFindings`, `getDisk`): a
/// write it refused for its disk, while that is remembered, on any install,
/// or how full its volume is, where the install tells its size; and a
/// replication slot nothing uses that keeps WAL on it - named in the disk's
/// finding when it is what to fix there, else on its own.
fn disk_findings(
    snapshot: &PostgresHealthSnapshot,
    settings: &PostgresHealthSettings,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let slot = idle_slot(snapshot);
    let fix_slot = slot.filter(|slot| is_idle_slot_fix(slot, settings.volume));
    let usage = settings
        .volume
        .zip(snapshot.databases_bytes)
        .map(|(volume, databases)| {
            let used = databases + snapshot.wal_bytes.unwrap_or(0.0).max(0.0);
            (volume, used, used / volume.size_bytes as f64 * 100.0)
        })
        .filter(|(_, _, percent)| *percent >= POSTGRES_DISK_NEAR_LIMIT_PERCENT);
    let refused = snapshot
        .disk_full_write
        .as_ref()
        .and_then(|write| write.at().map(|at| (write, at)));
    if refused.is_none() && usage.is_none() {
        return slot
            .map(|slot| idle_slot_finding(slot, settings.volume, install_kind))
            .into_iter()
            .collect();
    }

    let catalogue = catalogue();
    let mut built = match (refused, usage) {
        // A refused write says the disk is full, whatever its size is told to be.
        (Some((write, at)), _) => of_postgres("postgres-disk", true, install_kind)
            .words(catalogue.word(if fix_slot.is_some() {
                "postgresDisk.refusedWithSlot"
            } else {
                "postgresDisk.refused"
            }))
            .value("error", error_words(&write.error))
            .time("time", at),
        (None, Some((volume, used, percent))) => of_postgres(
            "postgres-disk",
            percent >= POSTGRES_DISK_CRITICAL_PERCENT || fix_slot.is_some(),
            install_kind,
        )
        // Rounded down: 89.9% is not said to be 90%.
        .value("percent", floored(percent))
        .value("used", size(used))
        .value("total", format_bytes(volume.size_bytes)),
        (None, None) => return Vec::new(),
    };
    built = match fix_slot {
        Some(slot) => {
            if refused.is_none() {
                built = built.words(catalogue.word("postgresDisk.usageWithSlot"));
            }
            built
                .fix(catalogue.sentence("postgresIdleSlotFix"))
                .value("slot", slot.name.clone())
                .value("retained", size(slot.retained_bytes))
        }
        None => {
            let (fix, setting) = grow_fix(settings.volume, install_kind);
            let built = built.fix(&fix);
            match setting {
                Some(setting) => built.value("setting", setting),
                None => built,
            }
        }
    };
    let mut findings = vec![built.build()];
    if fix_slot.is_none() {
        findings.extend(slot.map(|slot| idle_slot_finding(slot, settings.volume, install_kind)));
    }
    findings
}

/// PostgreSQL that does not answer after it refused a write of OneUptime's
/// for its full disk, while that is remembered: its own finding says so,
/// instead of only that it does not answer (`postgresStoppedByDiskFinding`,
/// `getStopped`). `None` when none is remembered, or when its ping's error
/// says what a full disk does not explain (`is_explained_by_disk`).
pub fn stopped_by_disk_finding(
    write: Option<&DiskFullWrite>,
    is_explained_by_disk: bool,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let write = write?;
    let at = write.at()?;
    if !is_explained_by_disk {
        return None;
    }
    let catalogue = catalogue();
    let (fix, _) = grow_fix(None, install_kind);
    Some(
        of_postgres("postgres", true, install_kind)
            .words(catalogue.word("postgresDisk.stopped"))
            .fix(&fix)
            .value("error", error_words(&write.error))
            .time("time", at)
            .build(),
    )
}

/// A replication slot nothing uses that keeps more than 1 GB of WAL, on its own.
fn idle_slot_finding(
    slot: &IdleSlot,
    volume: Option<PostgresVolume>,
    install_kind: InstallKind,
) -> HealthFinding {
    of_postgres(
        "postgres-slot-retaining-wal",
        is_idle_slot_fix(slot, volume),
        install_kind,
    )
    .value("slot", slot.name.clone())
    .value("retained", size(slot.retained_bytes))
    .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::DockerCompose;

    fn found(snapshot: &PostgresHealthSnapshot) -> Vec<HealthFinding> {
        postgres_health_findings(snapshot, &PostgresHealthSettings::default(), KIND)
    }

    fn only(snapshot: &PostgresHealthSnapshot) -> Option<HealthFinding> {
        let mut findings = found(snapshot);
        assert!(findings.len() < 2, "{findings:?}");
        findings.pop()
    }

    fn no_placeholder_left(finding: &HealthFinding) {
        for text in [
            finding.sentence.as_str(),
            finding.fix_sentence.as_deref().unwrap_or_default(),
        ] {
            assert!(!text.is_empty() && !text.contains("{{"), "{finding:?}");
        }
    }

    #[test]
    fn a_volume_is_read_as_bytes_or_a_quantity_with_what_set_it() {
        for (text, bytes) in [
            ("26843545600", Some(26_843_545_600)),
            (" 25Gi ", Some(26_843_545_600)),
            ("1.5 G", Some(1_500_000_000)),
            ("10GB", Some(10_000_000_000)),
            ("2Ti", Some(2_199_023_255_552)),
            ("3k", Some(3000)),
            ("7Mi", Some(7_340_032)),
            ("1Ki", Some(1024)),
            ("1Pi", Some(1_125_899_906_842_624)),
            ("1K", Some(1000)),
            ("1M", Some(1_000_000)),
            ("1T", Some(1_000_000_000_000)),
            ("1P", Some(1_000_000_000_000_000)),
            ("0", None),
            ("", None),
            ("ten", None),
            ("1.2.3G", None),
            (".5G", None),
            ("5.", None),
            ("5 quarts", None),
        ] {
            assert_eq!(parse_volume_size(text), bytes, "{text}");
        }

        let settings = |pairs: &[(&str, &str)]| {
            PostgresHealthSettings::from_env(&EnvSource::from_pairs(pairs.iter().copied()))
        };
        // Nothing set: no volume, and the settings OneUptime's pool opens its
        // connections with by default.
        assert_eq!(
            settings(&[]),
            PostgresHealthSettings {
                session: Some(ExpectedSession {
                    lock_timeout_ms: 3000,
                    statement_timeout_ms: 30_000,
                    disable_jit: true,
                }),
                ..PostgresHealthSettings::default()
            }
        );
        assert_eq!(
            settings(&[
                ("DATABASE_LOCK_TIMEOUT_MS", "0"),
                ("DATABASE_DISABLE_JIT", "false"),
            ])
            .session,
            Some(ExpectedSession {
                lock_timeout_ms: 0,
                statement_timeout_ms: 30_000,
                disable_jit: false,
            })
        );
        for (setting, source) in [
            (CHART_VOLUME_SETTING, PostgresVolumeSource::Chart),
            (CNPG_VOLUME_SETTING, PostgresVolumeSource::Cnpg),
            (
                "externalPostgres.volumeSize",
                PostgresVolumeSource::External,
            ),
        ] {
            assert_eq!(
                settings(&[
                    ("POSTGRES_VOLUME_SIZE_BYTES", "25Gi"),
                    ("POSTGRES_VOLUME_SIZE_SETTING", setting),
                ])
                .volume
                .map(|volume| volume.source),
                Some(source)
            );
        }
        assert!(settings(&[("DATABASE_POOLER", " PgBouncer ")]).is_behind_pgbouncer);
        assert!(settings(&[("DATABASE_HOST", "pgbouncer")]).is_behind_pgbouncer);
        assert!(
            !settings(&[("DATABASE_POOLER", "none"), ("DATABASE_HOST", "pgbouncer")])
                .is_behind_pgbouncer
        );
    }

    #[test]
    fn connections_are_a_share_of_what_this_role_can_open() {
        let at = |backends: f64| PostgresHealthSnapshot {
            backends: Some(backends),
            usable_connections: Some(100.0),
            ..PostgresHealthSnapshot::default()
        };
        assert_eq!(only(&at(79.0)), None);
        let warn = only(&at(80.0)).unwrap_or_else(|| unreachable!("80% is worth a look"));
        assert_eq!(warn.level, InstallationHealthLevel::Warn);
        assert_eq!(warn.admin_path.as_deref(), Some("/admin/health/capacity"));
        assert_eq!(
            warn.sentence,
            "PostgreSQL is using 80 of 100 connections (80%), risking connection refusal under load."
        );
        let fix = only(&at(90.0)).unwrap_or_else(|| unreachable!("90% is to fix"));
        assert_eq!(fix.level, InstallationHealthLevel::Fix);
        no_placeholder_left(&fix);

        // Behind PgBouncer, its pools hold the count where they are meant to.
        let behind = PostgresHealthSettings {
            is_behind_pgbouncer: true,
            ..PostgresHealthSettings::default()
        };
        assert!(postgres_health_findings(&at(89.0), &behind, KIND).is_empty());
        let fix = postgres_health_findings(&at(95.0), &behind, KIND);
        assert!(fix[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("PGBOUNCER_MAX_DB_CONNECTIONS")));
        assert_eq!(fix[0].admin_path.as_deref(), Some("/admin/health/postgres"));
    }

    fn session(pid: i32) -> PostgresSession {
        PostgresSession {
            pid,
            user: Some("oneuptime".to_string()),
            application: Some("psql".to_string()),
            client_address: Some("10.0.0.5".to_string()),
            state: Some("idle in transaction".to_string()),
            transaction_seconds: Some(7200.0),
            is_migration: false,
            xmin_age: None,
        }
    }

    #[test]
    fn a_session_is_named_in_postgresqls_terms() {
        assert_eq!(
            session(4123).describe(),
            "pid 4123 (psql, oneuptime@10.0.0.5, idle in transaction)"
        );
        assert_eq!(PostgresSession::of_pid(7).describe(), "pid 7");
        let odd = PostgresSession {
            application: Some(format!("a\nb{}", "x".repeat(70))),
            user: None,
            state: Some("  ".to_string()),
            ..session(1)
        };
        let named = odd.describe();
        assert!(named.starts_with("pid 1 (a bxxx"), "{named}");
        assert!(named.ends_with("x…, 10.0.0.5)"), "{named}");
    }

    #[test]
    fn lock_waits_name_the_session_at_the_head_of_the_chain() {
        let waits = |long: usize, very_long: usize, blocker: Option<PostgresSession>| {
            lock_waits_finding(
                Some(&PostgresLockWaits {
                    waiting_long: long,
                    waiting_very_long: very_long,
                    longest_wait_seconds: Some(400.0),
                    blocker,
                }),
                KIND,
            )
        };
        assert_eq!(waits(4, 0, None), None);
        assert_eq!(lock_waits_finding(None, KIND), None);
        let unnamed = waits(1, 1, None).unwrap_or_else(|| unreachable!("a wait of 6 minutes"));
        assert_eq!(unnamed.level, InstallationHealthLevel::Warn);
        assert_eq!(
            unnamed.sentence,
            "PostgreSQL queries have waited more than 30 seconds for a lock: 1 query, the longest for 6 minutes."
        );
        let named = waits(5, 0, Some(session(4123))).unwrap_or_else(|| unreachable!("five"));
        assert_eq!(named.level, InstallationHealthLevel::Fix);
        assert!(named.sentence.contains("5 queries"));
        assert!(named
            .sentence
            .contains("pid 4123 (psql, oneuptime@10.0.0.5, idle in transaction)"));
        assert!(named
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("SELECT pg_terminate_backend(4123)")));
        let migrating = PostgresSession {
            is_migration: true,
            ..session(9)
        };
        let migration = waits(9, 9, Some(migrating)).unwrap_or_else(|| unreachable!("nine"));
        assert_eq!(migration.level, InstallationHealthLevel::Warn);
        assert!(migration
            .sentence
            .contains("is running a OneUptime migration"));
        let prepared =
            waits(6, 0, Some(PostgresSession::of_pid(0))).unwrap_or_else(|| unreachable!("six"));
        assert!(prepared
            .sentence
            .contains("A prepared transaction holds the lock."));
        for finding in [unnamed, named, migration, prepared] {
            no_placeholder_left(&finding);
        }
    }

    async fn change(held: impl sqlx::PgExecutor<'_>, id: i32) -> Result<(), sqlx::Error> {
        sqlx::query(r#"UPDATE "Held" SET id = id WHERE id = $1"#)
            .bind(id)
            .execute(held)
            .await?;
        Ok(())
    }

    /// One change waits for a transaction left open, another for that change: the session left
    /// open is the one to end.
    #[tokio::test]
    async fn the_session_all_wait_for_is_read_from_the_database(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let database = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = database.connect().await?;
        sqlx::query(r#"CREATE TABLE "Held" AS SELECT generate_series(1, 2) AS id"#)
            .execute(&pool)
            .await?;
        let mut left_open = pool.begin().await?;
        change(&mut *left_open, 1).await?;
        let its_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *left_open)
            .await?;
        let mut between = pool.begin().await?;
        change(&mut *between, 2).await?;
        let first = tokio::spawn(async move {
            change(&mut *between, 1).await?;
            between.commit().await
        });
        ou_testkit::until_a_statement_waits(&pool).await?;
        let its_pool = pool.clone();
        let second = tokio::spawn(async move { change(&its_pool, 2).await });

        let mut waits = read_lock_waits(&pool, 0.0).await?;
        for _ in 0..600 {
            if waits.waiting_long == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            waits = read_lock_waits(&pool, 0.0).await?;
        }
        assert_eq!((waits.waiting_long, waits.waiting_very_long), (2, 0));
        assert!(waits
            .longest_wait_seconds
            .is_some_and(|waited| waited > 0.0));
        let head = waits.blocker.ok_or("a session holds the others up")?;
        assert_eq!(head.pid, its_pid);
        assert_eq!(head.state.as_deref(), Some("idle in transaction"));
        // A wait of an hour would be long: none of these is.
        let long = read_lock_waits(&pool, 3600.0).await?;
        assert_eq!((long.waiting_long, long.blocker), (0, None));

        left_open.rollback().await?;
        first.await??;
        second.await??;
        assert_eq!(read_lock_waits(&pool, 0.0).await?.waiting_long, 0);
        Ok(())
    }

    #[test]
    fn the_head_of_a_chain_is_the_session_that_does_not_wait() {
        let waiter = |blocking_pids: &[i32]| LockWaiter {
            is_advisory: false,
            waited_seconds: 60.0,
            blocking_pids: blocking_pids.to_vec(),
        };
        // 3 waits for 2, which waits for 1; 4 and 5 wait for each other and 6.
        let waiters = BTreeMap::from([
            (2, waiter(&[1])),
            (3, waiter(&[2])),
            (4, waiter(&[5, 6])),
            (5, waiter(&[4])),
        ]);
        let counted: Vec<(i32, &LockWaiter)> =
            waiters.iter().map(|(pid, waiter)| (*pid, waiter)).collect();
        assert_eq!(heads_of(3, &waiters[&3], &waiters), HashSet::from([1]));
        assert_eq!(heads_of(4, &waiters[&4], &waiters), HashSet::from([6]));
        assert_eq!(most_waited_for(&counted[..2], &waiters), Some(1));
        assert_eq!(most_waited_for(&[], &waiters), None);
    }

    #[test]
    fn what_holds_vacuum_back_is_named_with_what_ends_it() {
        let holding = |holders: VacuumHolders| long_transaction_finding(Some(&holders), KIND);
        assert_eq!(long_transaction_finding(None, KIND), None);
        assert_eq!(holding(VacuumHolders::default()), None);
        let open = |seconds: f64| PostgresSession {
            transaction_seconds: Some(seconds),
            ..session(12)
        };
        assert_eq!(
            holding(VacuumHolders {
                oldest_transaction: Some(open(3600.0)),
                ..VacuumHolders::default()
            }),
            None
        );
        let found = |holders: VacuumHolders| {
            let finding = holding(holders).unwrap_or_else(|| unreachable!("held back"));
            no_placeholder_left(&finding);
            finding
        };
        let warn = found(VacuumHolders {
            oldest_transaction: Some(open(2.0 * 3600.0)),
            oldest_snapshot: Some(open(2.0 * 3600.0)),
            ..VacuumHolders::default()
        });
        assert_eq!(warn.level, InstallationHealthLevel::Warn);
        assert!(warn.sentence.contains("has been open for 2 hours"));
        let fix = found(VacuumHolders {
            oldest_transaction: Some(open(7.0 * 3600.0)),
            ..VacuumHolders::default()
        });
        assert_eq!(fix.level, InstallationHealthLevel::Fix);

        // A migration is let to finish, a backup is named as one.
        let migration = found(VacuumHolders {
            oldest_transaction: Some(PostgresSession {
                is_migration: true,
                ..open(7.0 * 3600.0)
            }),
            ..VacuumHolders::default()
        });
        assert_eq!(migration.level, InstallationHealthLevel::Warn);
        assert!(migration
            .sentence
            .contains("A OneUptime migration has held"));
        let backup = found(VacuumHolders {
            oldest_transaction: Some(PostgresSession {
                application: Some("pg_dump".to_string()),
                ..open(7.0 * 3600.0)
            }),
            ..VacuumHolders::default()
        });
        assert!(backup.sentence.contains("A PostgreSQL backup or restore"));

        // Its start is hidden: said by how far it holds vacuum back.
        let hidden = found(VacuumHolders {
            oldest_snapshot: Some(PostgresSession {
                transaction_seconds: None,
                xmin_age: Some(123_456_789.0),
                ..session(13)
            }),
            ..VacuumHolders::default()
        });
        assert!(
            hidden
                .sentence
                .contains("holds back vacuum by 123.5 million transaction IDs"),
            "{}",
            hidden.sentence
        );

        // What is to fix comes before what is worth a look, and a slot has no time.
        let slot = HoldingSlot {
            name: "standby_1".to_string(),
            xmin_age: Some(200_000_000.0),
        };
        let both = found(VacuumHolders {
            oldest_transaction: Some(open(2.0 * 3600.0)),
            oldest_slot: Some(slot),
            ..VacuumHolders::default()
        });
        assert!(both
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("pg_drop_replication_slot('standby_1')")));
        let prepared = found(VacuumHolders {
            oldest_prepared: Some(PreparedTransaction {
                gid: "it's".to_string(),
                prepared_seconds: Some(90_000.0),
                xmin_age: Some(5.0),
            }),
            ..VacuumHolders::default()
        });
        assert!(prepared
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("COMMIT PREPARED 'it''s'")));
        assert!(prepared.sentence.contains("has been open for 25 hours"));
    }

    #[test]
    fn a_bloated_table_names_what_keeps_vacuum_from_it() {
        let bloat = |vacuumed_seconds_ago: Option<f64>, holders: Option<VacuumHolders>| {
            let snapshot = PostgresHealthSnapshot {
                bloated_table: Some(BloatedTable {
                    table: "public.\"MonitorProbe\"".to_string(),
                    dead_rows: 5_240_000.0,
                    live_rows: 1_000_000.0,
                    vacuumed_seconds_ago,
                }),
                vacuum_holders: holders,
                ..PostgresHealthSnapshot::default()
            };
            table_bloat_finding(&snapshot, KIND)
        };
        assert_eq!(bloat(Some(3600.0), None), None);
        let stale = bloat(Some(3.0 * 86_400.0), None).unwrap_or_else(|| unreachable!("stale"));
        assert_eq!(
            stale.sentence,
            "PostgreSQL table public.\"MonitorProbe\" holds 5.2 million dead rows, more than a fifth of its live rows, and has not been vacuumed for 3 days."
        );
        let never = bloat(None, None).unwrap_or_else(|| unreachable!("never"));
        assert!(never
            .sentence
            .ends_with("PostgreSQL has no record of vacuuming it."));
        let held = |holders: VacuumHolders| {
            let finding = bloat(None, Some(holders)).unwrap_or_else(|| unreachable!("held"));
            no_placeholder_left(&finding);
            finding.fix_sentence.unwrap_or_default()
        };
        assert!(held(VacuumHolders {
            oldest_transaction: Some(session(4)),
            ..VacuumHolders::default()
        })
        .contains("while pid 4 (psql"));
        assert!(held(VacuumHolders {
            oldest_prepared: Some(PreparedTransaction {
                gid: "g".to_string(),
                prepared_seconds: Some(9000.0),
                xmin_age: None,
            }),
            ..VacuumHolders::default()
        })
        .contains("while the prepared transaction 'g' is open"));
        assert!(held(VacuumHolders {
            oldest_slot: Some(HoldingSlot {
                name: "s".to_string(),
                xmin_age: Some(2e8),
            }),
            ..VacuumHolders::default()
        })
        .contains("while replication slot s holds them back"));
        for finding in [stale, never] {
            no_placeholder_left(&finding);
        }
        let small = PostgresHealthSnapshot {
            bloated_table: Some(BloatedTable {
                table: "t".to_string(),
                dead_rows: 2e6,
                live_rows: 2e7,
                vacuumed_seconds_ago: None,
            }),
            ..PostgresHealthSnapshot::default()
        };
        assert_eq!(table_bloat_finding(&small, KIND), None);
    }

    #[test]
    fn wraparound_names_the_counter_nearer_its_limit() {
        let at = |transaction_id: Option<f64>, multixact_id: Option<f64>| {
            wraparound_finding(
                &PostgresHealthSnapshot {
                    transaction_id_age: transaction_id,
                    multixact_id_age: multixact_id,
                    ..PostgresHealthSnapshot::default()
                },
                KIND,
            )
        };
        assert_eq!(at(None, None), None);
        assert_eq!(at(Some(9e8), Some(1.0)), None);
        let warn = at(Some(1e9), None).unwrap_or_else(|| unreachable!("half"));
        assert_eq!(warn.level, InstallationHealthLevel::Warn);
        assert!(warn.sentence.contains("transaction ID age is at 50%"));
        let fix = at(Some(1e9), Some(1.6e9)).unwrap_or_else(|| unreachable!("80%"));
        assert_eq!(fix.level, InstallationHealthLevel::Fix);
        assert!(fix.sentence.contains("multixact ID age is at 80%"));
    }

    #[test]
    fn a_full_volume_names_what_grows_it_or_the_slot_that_fills_it() {
        let volume = |source| PostgresHealthSettings {
            volume: Some(PostgresVolume {
                size_bytes: 100_000_000_000,
                source,
            }),
            is_behind_pgbouncer: false,
            session: None,
        };
        let used = |gigabytes: f64, slot: Option<f64>| PostgresHealthSnapshot {
            databases_bytes: Some((gigabytes - 1.0) * GIGABYTE),
            wal_bytes: Some(GIGABYTE),
            idle_slot: slot.map(|gigabytes| IdleSlot {
                name: "old_standby".to_string(),
                retained_bytes: gigabytes * GIGABYTE,
            }),
            ..PostgresHealthSnapshot::default()
        };
        let disk = |snapshot: &PostgresHealthSnapshot, source, kind| {
            postgres_health_findings(snapshot, &volume(source), kind)
        };
        use PostgresVolumeSource::{Chart, Cnpg, External};
        assert!(disk(&used(79.0, None), Chart, KIND).is_empty());
        let warn = disk(&used(80.0, None), External, KIND);
        assert_eq!(warn[0].level, InstallationHealthLevel::Warn);
        assert!(warn[0].sentence.contains("80% full"));
        assert!(warn[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("set POSTGRES_VOLUME_SIZE_BYTES in config.env")));
        for (source, kind, setting) in [
            (Chart, InstallKind::Kubernetes, CHART_VOLUME_SETTING),
            (Cnpg, InstallKind::Kubernetes, CNPG_VOLUME_SETTING),
            (External, InstallKind::Kubernetes, EXTERNAL_VOLUME_SETTING),
            (External, InstallKind::Unknown, COMPOSE_VOLUME_SETTING),
        ] {
            let fix = disk(&used(95.0, None), source, kind);
            assert_eq!(fix[0].level, InstallationHealthLevel::Fix);
            assert_eq!(fix[0].id, "postgres-disk");
            no_placeholder_left(&fix[0]);
            assert!(fix[0]
                .fix_sentence
                .as_deref()
                .is_some_and(|fix| fix.contains(setting)));
        }
        // A slot that keeps enough to be what to fix is named in the disk's finding.
        let with_slot = disk(&used(85.0, Some(12.0)), Chart, KIND);
        assert_eq!(with_slot.len(), 1);
        assert_eq!(with_slot[0].level, InstallationHealthLevel::Fix);
        assert!(with_slot[0]
            .sentence
            .contains("Replication slot old_standby"));
        no_placeholder_left(&with_slot[0]);
        // One that keeps less has its own.
        let beside: Vec<String> = disk(&used(85.0, Some(2.0)), Chart, KIND)
            .into_iter()
            .map(|finding| finding.id)
            .collect();
        assert_eq!(beside, ["postgres-disk", "postgres-slot-retaining-wal"]);
        let alone = disk(&used(10.0, Some(2.0)), Chart, KIND);
        assert_eq!(alone[0].level, InstallationHealthLevel::Warn);
        assert!(alone[0].sentence.contains("keeps 2\u{A0}GB of WAL"));
        assert!(disk(&used(10.0, Some(1.0)), Chart, KIND).is_empty());

        // Where the install does not say how large the volume is: the slot alone.
        let unsized_volume = found(&used(99.0, Some(11.0)));
        assert_eq!(unsized_volume.len(), 1);
        assert_eq!(unsized_volume[0].level, InstallationHealthLevel::Fix);
        let quoted = PostgresHealthSnapshot {
            idle_slot: Some(IdleSlot {
                name: "Not'a slot".to_string(),
                retained_bytes: 50.0 * GIGABYTE,
            }),
            ..PostgresHealthSnapshot::default()
        };
        assert!(found(&quoted).is_empty());
    }

    #[test]
    fn every_finding_it_can_make_is_one_the_catalogue_words() {
        for id in POSTGRES_HEALTH_FINDINGS {
            assert!(catalogue().findings.contains_key(id), "{id}");
        }
    }

    #[test]
    fn a_length_of_time_is_read_as_show_answers_it() {
        assert_eq!(parse_duration_ms("0"), Some(0));
        assert_eq!(parse_duration_ms("3s"), Some(3000));
        assert_eq!(parse_duration_ms(" 500ms "), Some(500));
        assert_eq!(parse_duration_ms("1min"), Some(60_000));
        assert_eq!(parse_duration_ms("2h"), Some(7_200_000));
        assert_eq!(parse_duration_ms("1500"), Some(1500));
        assert_eq!(parse_duration_ms("soon"), None);
        assert_eq!(parse_duration_ms(""), None);
    }

    #[test]
    fn a_pooler_that_strips_the_connections_settings_is_worth_a_look() {
        let expected = ExpectedSession {
            lock_timeout_ms: 3000,
            statement_timeout_ms: 30_000,
            disable_jit: true,
        };
        let settings = PostgresHealthSettings {
            session: Some(expected),
            ..PostgresHealthSettings::default()
        };
        let kept = SessionRead {
            lock_timeout_ms: Some(3000),
            statement_timeout_ms: Some(30_000),
            is_jit_on: false,
        };
        let read = |session: SessionRead| {
            postgres_health_findings(
                &PostgresHealthSnapshot {
                    session: Some(session),
                    ..PostgresHealthSnapshot::default()
                },
                &settings,
                KIND,
            )
        };
        assert!(read(kept).is_empty());
        for stripped in [
            SessionRead {
                lock_timeout_ms: Some(0),
                ..kept
            },
            SessionRead {
                statement_timeout_ms: Some(0),
                ..kept
            },
            SessionRead {
                is_jit_on: true,
                ..kept
            },
        ] {
            let found = read(stripped);
            assert_eq!(found.len(), 1, "{stripped:?}");
            assert_eq!(found[0].id, POSTGRES_STARTUP_PARAMS_STRIPPED);
            assert_eq!(found[0].level, InstallationHealthLevel::Warn);
            assert_eq!(
                found[0].admin_path.as_deref(),
                Some("/admin/health/postgres")
            );
        }
        // A pool that asks for none of them: nothing was stripped.
        let none_asked = PostgresHealthSettings {
            session: Some(ExpectedSession::default()),
            ..PostgresHealthSettings::default()
        };
        let snapshot = PostgresHealthSnapshot {
            session: Some(SessionRead {
                lock_timeout_ms: Some(0),
                statement_timeout_ms: Some(0),
                is_jit_on: true,
            }),
            ..PostgresHealthSnapshot::default()
        };
        assert!(postgres_health_findings(&snapshot, &none_asked, KIND).is_empty());
    }

    #[test]
    fn a_write_refused_for_the_full_disk_is_to_fix_on_any_install() -> Result<(), String> {
        let refused = DiskFullWrite {
            at: "2026-12-18T10:00:00.000Z".to_string(),
            error: "could not extend file \"base/16384/2619\": No space left on device."
                .to_string(),
        };
        let snapshot = PostgresHealthSnapshot {
            disk_full_write: Some(refused.clone()),
            ..PostgresHealthSnapshot::default()
        };
        let found = postgres_health_findings(&snapshot, &PostgresHealthSettings::default(), KIND);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].id, "postgres-disk");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert!(found[0]
            .sentence
            .starts_with("PostgreSQL refused a write of OneUptime's at "));
        assert!(found[0].sentence.contains(
            "because its disk is full (could not extend file \"base/16384/2619\": No space left on device)."
        ));
        assert_eq!(
            found[0].fix_sentence.as_deref(),
            Some("Free space on the disk of the server Docker Compose runs on, or grow it: PostgreSQL keeps its data there, in the postgres volume. An external PostgreSQL's disk is grown where it runs.")
        );
        no_placeholder_left(&found[0]);

        // PostgreSQL that stopped answering after it: its own finding says so.
        let stopped = stopped_by_disk_finding(Some(&refused), true, InstallKind::Kubernetes)
            .ok_or("PostgreSQL stopped by its disk")?;
        assert_eq!(stopped.id, "postgres");
        assert_eq!(stopped.level, InstallationHealthLevel::Fix);
        assert!(stopped
            .sentence
            .starts_with("PostgreSQL does not answer, and at "));
        assert!(stopped
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with("Raise postgresql.primary.persistence.size")));
        // A password refused is not a full disk's doing; nor is anything said with none remembered.
        assert_eq!(stopped_by_disk_finding(Some(&refused), false, KIND), None);
        assert_eq!(stopped_by_disk_finding(None, true, KIND), None);
        Ok(())
    }
}
