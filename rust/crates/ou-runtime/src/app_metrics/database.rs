//! OneUptime's own PostgreSQL, ClickHouse and Valkey datastores, as AppMetrics.ts defines them.

use std::sync::Arc;
use std::time::Duration;

use super::{counter, gauge, histogram, Metric, DB_DURATION_BUCKETS_IN_MS};

const OPERATION_ATTRS: &[&str] = &[
    "db.system.name",
    "db.operation.name",
    "db.pool.role",
    "outcome",
];

pub static OPERATION_COUNT: Metric = counter(
    "db.client.operation.count",
    "1",
    OPERATION_ATTRS,
    "Number of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances, partitioned by system, operation, pool role, and outcome.",
);
pub static OPERATION_DURATION: Metric = histogram(
    "db.client.operation.duration",
    "ms",
    OPERATION_ATTRS,
    DB_DURATION_BUCKETS_IN_MS,
    "Duration of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances.",
);
pub static ERROR_COUNT: Metric = counter(
    "db.client.error.count",
    "1",
    &[
        "db.system.name",
        "db.operation.name",
        "db.pool.role",
        "error.type",
    ],
    "Number of failed datastore operations or pool errors, partitioned by system, operation, pool role, and error type.",
);
pub static SLOW_QUERY_COUNT: Metric = counter(
    "db.client.slow_query.count",
    "1",
    &["db.system.name", "cause"],
    "Number of slow database queries exceeding the configured threshold, partitioned by system and cause (database or event_loop).",
);
pub static LOCK_CONTENTION_COUNT: Metric = counter(
    "db.client.lock_contention.count",
    "1",
    &["db.system.name", "db.response.status_code"],
    "Number of Postgres lock_not_available (55P03) or deadlock_detected (40P01) errors encountered.",
);
pub static TIMEOUT_COUNT: Metric = counter(
    "db.client.timeout.count",
    "1",
    &["db.system.name", "reason"],
    "Number of datastore query or connection-acquire timeouts, partitioned by system and reason.",
);
pub static CONNECTION_COUNT: Metric = gauge(
    "db.client.connection.count",
    "1",
    &["db.system.name", "db.pool.role", "state"],
    "Number of Postgres pool connections by role (primary or replica) and state (used, idle, pending).",
);
pub static READ_REPLICA_READ_COUNT: Metric = counter(
    "oneuptime.db.read_replica.read.count",
    "1",
    &["db.system.name", "outcome"],
    "Number of API reads the Postgres read replica could serve, partitioned by outcome: served by the replica, or kept on the primary by a recent write, a lagging replica or unavailable marks.",
);
pub static QUEUE_JOB_CONNECTIONS_RUNNING: Metric = gauge(
    "oneuptime.db.queue_job_connections.running",
    "1",
    &[],
    "Number of Postgres connections currently held by background queue jobs under the QueueJobConnections share limit.",
);
pub static QUEUE_JOB_CONNECTIONS_WAITING: Metric = gauge(
    "oneuptime.db.queue_job_connections.waiting",
    "1",
    &[],
    "Number of background queue jobs currently waiting for a Postgres connection slot under QueueJobConnections.",
);

/// Every metric of the page's Databases table, in its order.
pub static ALL: [&Metric; 10] = [
    &OPERATION_COUNT,
    &OPERATION_DURATION,
    &ERROR_COUNT,
    &SLOW_QUERY_COUNT,
    &LOCK_CONTENTION_COUNT,
    &TIMEOUT_COUNT,
    &CONNECTION_COUNT,
    &READ_REPLICA_READ_COUNT,
    &QUEUE_JOB_CONNECTIONS_RUNNING,
    &QUEUE_JOB_CONNECTIONS_WAITING,
];

/// Those this release does not record yet: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// Which of OneUptime's own datastores answered (`db.system.name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbSystem {
    /// PostgreSQL (`postgresql`).
    Postgres,
    /// ClickHouse (`clickhouse`).
    ClickHouse,
    /// Valkey / Redis (`redis`).
    Redis,
}

impl DbSystem {
    /// Exact `db.system.name` attribute value matching Node's `DatabaseSystemName`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgresql",
            Self::ClickHouse => "clickhouse",
            Self::Redis => "redis",
        }
    }
}

/// Which PostgreSQL pool served the operation (`db.pool.role`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbPoolRole {
    /// Primary PostgreSQL pool (`primary`).
    Primary,
    /// Read-replica PostgreSQL pool (`replica`).
    Replica,
    /// Single/default pool role for ClickHouse and Valkey (`default`).
    Default,
}

impl DbPoolRole {
    /// Exact `db.pool.role` attribute value matching Node's `DatabaseClientSpan`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Replica => "replica",
            Self::Default => "default",
        }
    }
}

/// Why a statement crossed the slow-query threshold (`cause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowQueryCause {
    /// The database itself took at least the slow threshold (`database`).
    Database,
    /// The process's event loop delayed reading the response (`event_loop`).
    EventLoop,
}

impl SlowQueryCause {
    /// Exact `cause` label matching Node's `PostgresQueryLogger`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::EventLoop => "event_loop",
        }
    }
}

/// Where an eligible read went when a PostgreSQL read replica is configured
/// (`oneuptime.db.read_replica.read.count`, Node's `ReadReplicaRoutingOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadReplicaOutcome {
    /// Served by the read replica (`replica`).
    Replica,
    /// Kept on primary due to a write within the read-your-writes window (`primary_recent_write`).
    PrimaryRecentWrite,
    /// Kept on primary because the replica lagged or could not answer (`primary_replica_behind`).
    PrimaryReplicaBehind,
    /// Kept on primary because write marks in Valkey were unavailable (`primary_marks_unavailable`).
    PrimaryMarksUnavailable,
}

impl ReadReplicaOutcome {
    /// Exact `outcome` label matching Node's `ReadReplicaRouting`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replica => "replica",
            Self::PrimaryRecentWrite => "primary_recent_write",
            Self::PrimaryReplicaBehind => "primary_replica_behind",
            Self::PrimaryMarksUnavailable => "primary_marks_unavailable",
        }
    }
}

/// Current connection counts for one PostgreSQL pool role (`db.client.connection.count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostgresPoolSnapshot {
    /// `Primary` or `Replica`.
    pub role: DbPoolRole,
    /// Connections checked out and in use (`state="used"`).
    pub used: u64,
    /// Connections idle in the pool (`state="idle"`).
    pub idle: u64,
    /// Queries currently waiting for a connection (`state="pending"`).
    pub pending: u64,
}

/// Current queue-job connection share counts (`oneuptime.db.queue_job_connections.*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueJobConnectionsSnapshot {
    /// Background queue jobs currently holding a share slot.
    pub running: u64,
    /// Background queue jobs currently waiting for a share slot.
    pub waiting: u64,
}

/// Records one datastore operation's count and duration (`recordDatabaseCallMetrics`).
pub fn record_operation(
    system: DbSystem,
    operation: &str,
    role: DbPoolRole,
    success: bool,
    duration: Duration,
) {
    let operation = if operation.trim().is_empty() {
        "UNKNOWN"
    } else {
        operation.trim()
    };
    let outcome = if success { "success" } else { "error" };
    let attrs = [
        ("db.system.name", system.as_str()),
        ("db.operation.name", operation),
        ("db.pool.role", role.as_str()),
        ("outcome", outcome),
    ];
    OPERATION_COUNT.add(1.0, &attrs);
    OPERATION_DURATION.record((duration.as_secs_f64() * 1000.0).max(0.0), &attrs);
}

/// Records one failed datastore operation or pool error (`db.client.error.count`).
pub fn record_error(system: DbSystem, operation: &str, role: DbPoolRole, error_type: &str) {
    let operation = if operation.trim().is_empty() {
        "UNKNOWN"
    } else {
        operation.trim()
    };
    let trimmed = error_type.trim();
    let error_type = if trimmed.is_empty() {
        "Error"
    } else {
        let mut end = trimmed.len().min(64);
        while !trimmed.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        &trimmed[..end]
    };
    ERROR_COUNT.add(
        1.0,
        &[
            ("db.system.name", system.as_str()),
            ("db.operation.name", operation),
            ("db.pool.role", role.as_str()),
            ("error.type", error_type),
        ],
    );
}

/// Records one slow query exceeding the threshold (`db.client.slow_query.count`).
pub fn record_slow_query(system: DbSystem, cause: SlowQueryCause) {
    SLOW_QUERY_COUNT.add(
        1.0,
        &[
            ("db.system.name", system.as_str()),
            ("cause", cause.as_str()),
        ],
    );
}

/// Records a PostgreSQL lock timeout (`55P03`) or deadlock (`40P01`)
/// (`db.client.lock_contention.count`).
pub fn record_lock_contention(sqlstate: &str) {
    if sqlstate == "55P03" || sqlstate == "40P01" {
        LOCK_CONTENTION_COUNT.add(
            1.0,
            &[
                ("db.system.name", DbSystem::Postgres.as_str()),
                ("db.response.status_code", sqlstate),
            ],
        );
    }
}

/// Records a datastore query or connection-acquire timeout (`db.client.timeout.count`).
pub fn record_timeout(system: DbSystem, reason: &str) {
    let reason = if reason.trim().is_empty() {
        "timeout"
    } else {
        reason.trim()
    };
    TIMEOUT_COUNT.add(
        1.0,
        &[("db.system.name", system.as_str()), ("reason", reason)],
    );
}

/// Records where an API read eligible for the PostgreSQL read replica went
/// (`oneuptime.db.read_replica.read.count`).
pub fn record_read_replica_read(outcome: ReadReplicaOutcome) {
    READ_REPLICA_READ_COUNT.add(
        1.0,
        &[
            ("db.system.name", DbSystem::Postgres.as_str()),
            ("outcome", outcome.as_str()),
        ],
    );
}

/// Registers a live reader for `db.client.connection.count` (`registerPostgresPoolGauges`).
/// A later call replaces an earlier reader.
pub fn observe_postgres_pools(
    read: impl Fn() -> Vec<PostgresPoolSnapshot> + Send + Sync + 'static,
) {
    CONNECTION_COUNT.observe(move || {
        let pools = read();
        let mut out = Vec::with_capacity(pools.len() * 3);
        for pool in pools {
            for (state, count) in [
                ("used", pool.used),
                ("idle", pool.idle),
                ("pending", pool.pending),
            ] {
                out.push((
                    count as f64,
                    vec![
                        ("db.pool.role".to_string(), pool.role.as_str().to_string()),
                        (
                            "db.system.name".to_string(),
                            DbSystem::Postgres.as_str().to_string(),
                        ),
                        ("state".to_string(), state.to_string()),
                    ],
                ));
            }
        }
        out
    });
}

/// Registers a live reader for `oneuptime.db.queue_job_connections.{running,waiting}`
/// (`registerQueueJobConnectionGauges`). A later call replaces an earlier reader.
pub fn observe_queue_job_connections(
    read: impl Fn() -> Option<QueueJobConnectionsSnapshot> + Send + Sync + 'static,
) {
    let read = Arc::new(read);
    let running_read = Arc::clone(&read);
    QUEUE_JOB_CONNECTIONS_RUNNING.observe(move || {
        running_read()
            .map(|snap| vec![(snap.running as f64, Vec::new())])
            .unwrap_or_default()
    });
    QUEUE_JOB_CONNECTIONS_WAITING.observe(move || {
        read()
            .map(|snap| vec![(snap.waiting as f64, Vec::new())])
            .unwrap_or_default()
    });
}

/// Extracts the bounded SQL operation keyword (`SELECT`, `INSERT`, `UPDATE`, `DELETE`,
/// `MERGE`, `START TRANSACTION`, `CREATE`, `ALTER`, `DROP`, `BEGIN`, `COMMIT`, `ROLLBACK`,
/// `SHOW`, `SET`, `TRUNCATE`, `COPY`, `EXPLAIN`, or `UNKNOWN`) from `sql`, skipping leading
/// comments and parenthesized CTE bodies (`DatabaseClientSpan.summarizeStatement`).
pub fn summarize_sql_operation(sql: &str) -> &'static str {
    operation_in(scanned(sql).as_bytes(), &mut 0)
}

/// As much of `sql` as is looked at: its first 64 KiB.
pub(crate) fn scanned(sql: &str) -> &str {
    const MAX_SCAN: usize = 64 * 1024;
    let mut end = sql.len().min(MAX_SCAN);
    while !sql.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    &sql[..end]
}

/// [`summarize_sql_operation`] of `bytes`, which leaves `pos` behind the operation's word.
pub(crate) fn operation_in(bytes: &[u8], pos: &mut usize) -> &'static str {
    skip_insignificant(bytes, pos, true);
    let Some(first) = read_word(bytes, pos) else {
        return "UNKNOWN";
    };
    if first.eq_ignore_ascii_case("START") {
        skip_insignificant(bytes, pos, false);
        if let Some(second) = read_word(bytes, pos) {
            if second.eq_ignore_ascii_case("TRANSACTION") {
                return "START TRANSACTION";
            }
        }
        return "START";
    }
    if first.eq_ignore_ascii_case("WITH") {
        if let Some(main_op) = find_first_top_level_dml(bytes, pos) {
            return main_op;
        }
        return "WITH";
    }
    canonical_sql_verb(first)
}

fn canonical_sql_verb(word: &str) -> &'static str {
    if word.eq_ignore_ascii_case("SELECT") {
        "SELECT"
    } else if word.eq_ignore_ascii_case("INSERT") {
        "INSERT"
    } else if word.eq_ignore_ascii_case("UPDATE") {
        "UPDATE"
    } else if word.eq_ignore_ascii_case("DELETE") {
        "DELETE"
    } else if word.eq_ignore_ascii_case("MERGE") {
        "MERGE"
    } else if word.eq_ignore_ascii_case("CREATE") {
        "CREATE"
    } else if word.eq_ignore_ascii_case("ALTER") {
        "ALTER"
    } else if word.eq_ignore_ascii_case("DROP") {
        "DROP"
    } else if word.eq_ignore_ascii_case("BEGIN") {
        "BEGIN"
    } else if word.eq_ignore_ascii_case("COMMIT") {
        "COMMIT"
    } else if word.eq_ignore_ascii_case("ROLLBACK") {
        "ROLLBACK"
    } else if word.eq_ignore_ascii_case("SHOW") {
        "SHOW"
    } else if word.eq_ignore_ascii_case("SET") {
        "SET"
    } else if word.eq_ignore_ascii_case("TRUNCATE") {
        "TRUNCATE"
    } else if word.eq_ignore_ascii_case("COPY") {
        "COPY"
    } else if word.eq_ignore_ascii_case("EXPLAIN") {
        "EXPLAIN"
    } else if word.eq_ignore_ascii_case("OPTIMIZE") {
        "OPTIMIZE"
    } else if word.eq_ignore_ascii_case("DESCRIBE") || word.eq_ignore_ascii_case("DESC") {
        "DESCRIBE"
    } else if word.eq_ignore_ascii_case("EXISTS") {
        "EXISTS"
    } else if word.eq_ignore_ascii_case("SYSTEM") {
        "SYSTEM"
    } else {
        "UNKNOWN"
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(crate) fn skip_insignificant(bytes: &[u8], pos: &mut usize, skip_open_parens: bool) {
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b.is_ascii_whitespace() || (skip_open_parens && b == b'(') {
            *pos += 1;
            continue;
        }
        if b == b'-' && bytes.get(*pos + 1) == Some(&b'-') {
            *pos += 2;
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(*pos + 1) == Some(&b'*') {
            *pos += 2;
            while *pos + 1 < bytes.len() {
                if bytes[*pos] == b'*' && bytes[*pos + 1] == b'/' {
                    *pos += 2;
                    break;
                }
                *pos += 1;
            }
            continue;
        }
        break;
    }
}

pub(crate) fn skip_quoted(bytes: &[u8], pos: &mut usize, quote: u8) {
    *pos += 1;
    while *pos < bytes.len() {
        if bytes[*pos] == quote {
            *pos += 1;
            if bytes.get(*pos) == Some(&quote) {
                *pos += 1;
                continue;
            }
            return;
        }
        if quote == b'\'' && bytes[*pos] == b'\\' && *pos + 1 < bytes.len() {
            *pos += 2;
            continue;
        }
        *pos += 1;
    }
}

pub(crate) fn read_word<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    let start = *pos;
    while *pos < bytes.len() && is_word_byte(bytes[*pos]) {
        *pos += 1;
    }
    if *pos == start {
        None
    } else {
        std::str::from_utf8(&bytes[start..*pos]).ok()
    }
}

fn find_first_top_level_dml(bytes: &[u8], pos: &mut usize) -> Option<&'static str> {
    find_top_level(bytes, pos, |word| {
        let operations = ["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE"];
        let is_it = |operation: &&str| word.eq_ignore_ascii_case(operation);
        operations.into_iter().find(is_it)
    })
}

/// Moves `pos` behind the next word that `wanted` answers, of those that are not in quotes, a
/// comment or parentheses.
pub(crate) fn find_top_level<T>(
    bytes: &[u8],
    pos: &mut usize,
    wanted: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let mut depth: usize = 0;
    while *pos < bytes.len() {
        skip_insignificant(bytes, pos, false);
        if *pos >= bytes.len() {
            break;
        }
        let b = bytes[*pos];
        match b {
            b'\'' | b'"' | b'`' => skip_quoted(bytes, pos, b),
            b'(' => {
                depth = depth.saturating_add(1);
                *pos += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                *pos += 1;
            }
            _ if is_word_byte(b) => {
                let word = read_word(bytes, pos).filter(|_| depth == 0);
                // The rest of a name with digits, which is no such word.
                let rest = bytes[*pos..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$'));
                let rest = rest.count();
                if rest > 0 {
                    *pos += rest;
                } else if let Some(found) = word.and_then(&wanted) {
                    return Some(found);
                }
            }
            _ => *pos += 1,
        }
    }
    None
}
