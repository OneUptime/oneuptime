//! The db catalog on PostgreSQL (10 and later) (Node's `Executors/Database/
//! PostgresDiagnostics.ts`). Each operation is one or a few statements this file owns; the only
//! values that reach them are the catalog's typed parameters, always as bind parameters (`$1`),
//! never spliced into the text.
//!
//! Reads run inside `BEGIN READ ONLY`, with `SET LOCAL statement_timeout` and `lock_timeout`
//! (`set_config(..., true)`: the same settings, the values as parameters), so no statement
//! outlives the job's budget or waits long behind a lock, and the transaction is rolled back at
//! the end. Nothing a read runs can write.
//!
//! The two writes, cancel-query (`pg_cancel_backend`) and terminate-session
//! (`pg_terminate_backend`), first look up the agent's own backend (`pg_backend_pid()`) and the
//! target in `pg_stat_activity`, and never signal the agent's own session, another connection of
//! this agent, a pid that is not there, or a process that is not a client session (autovacuum
//! may have its statement cancelled; nothing else background is touched). Then they look at the
//! target once more, so the output says what the signal did.

use super::drivers::{SqlConnection, SqlParam};
use super::output::{
    col, col_as, field, fields, format_bytes, limit_rows, note, query_col, query_field, records,
    table, titled_fields, titled_table, OutputColumn, OutputSection,
};
use super::types::{
    argument_string, argument_text, failed, failed_with, flag_integer, flag_string, not_run,
    refused_by_agent, session_id_of, DbError, DiagnosticOutcome, DiagnosticRun, EngineProbe,
    DATABASE_AI_AGENT_APPLICATION_NAME,
};
use super::value::{js_round, to_number_of, Obj, Val};
use ou_resource_policy::database::{
    is_database_credential_setting_name, DATABASE_DEFAULT_ROW_LIMIT, DATABASE_MAX_ROW_LIMIT,
};

/// Backends a write may signal, by `pg_stat_activity.backend_type`.
const CANCELLABLE_BACKEND_TYPES: &[&str] = &["client backend", "autovacuum worker"];
const TERMINABLE_BACKEND_TYPES: &[&str] = &["client backend"];

/// What `pg_stat_activity` shows for another role's query without `pg_read_all_stats`.
const INSUFFICIENT_PRIVILEGE_QUERY: &str = "<insufficient privilege>";
const MASKED_CONNINFO: &str = "[redacted: a connection string]";

/// Server processes that never run a client's statement: left out of db sessions.
const POSTGRES_AUXILIARY_BACKENDS: &str = "'archiver', 'autovacuum launcher', 'background writer', 'checkpointer', 'io worker', 'logical replication launcher', 'startup', 'walreceiver', 'walsummarizer', 'walwriter'";

pub const BEGIN_READ_ONLY: &str = "BEGIN READ ONLY";
pub const SET_LOCAL_TIMEOUTS: &str = "SELECT set_config('statement_timeout', $1, true) AS statement_timeout, set_config('lock_timeout', $2, true) AS lock_timeout";
pub const SET_SESSION_TIMEOUTS: &str = "SELECT set_config('statement_timeout', $1, false) AS statement_timeout, set_config('lock_timeout', $2, false) AS lock_timeout";
pub const ROLLBACK: &str = "ROLLBACK";
pub const PING: &str =
    "SELECT 1 AS ok, current_user AS user_name, current_database() AS database_name";
pub const VERSION: &str = "SELECT version() AS version, current_setting('server_version') AS server_version, current_setting('server_version_num') AS server_version_num, pg_postmaster_start_time() AS started_at, (now() - pg_postmaster_start_time())::text AS uptime, pg_is_in_recovery() AS in_recovery";

fn sessions_sql() -> String {
    format!(
        "SELECT pid, usename AS user_name, datname AS database_name, application_name, client_addr::text AS client_addr, backend_type, state, wait_event_type, wait_event,
  EXTRACT(EPOCH FROM now() - xact_start)::bigint AS xact_seconds,
  EXTRACT(EPOCH FROM now() - query_start)::bigint AS query_seconds,
  query
FROM pg_stat_activity
WHERE pid <> pg_backend_pid()
  AND backend_type NOT IN ({POSTGRES_AUXILIARY_BACKENDS})
  AND ($1::text[] IS NULL OR state = ANY($1::text[]))
  AND ($2::text IS NULL OR usename = $2::text)
  AND ($3::text IS NULL OR datname = $3::text)
ORDER BY CASE state WHEN 'active' THEN 0 WHEN 'idle in transaction' THEN 1 WHEN 'idle in transaction (aborted)' THEN 1 WHEN 'idle' THEN 2 ELSE 3 END,
  COALESCE(xact_start, query_start, backend_start) ASC NULLS LAST, pid
LIMIT $4"
    )
}

pub const LONG_QUERIES: &str = "SELECT pid, usename AS user_name, datname AS database_name, application_name, client_addr::text AS client_addr, backend_type, state, wait_event_type, wait_event,
  EXTRACT(EPOCH FROM now() - xact_start)::bigint AS xact_seconds,
  EXTRACT(EPOCH FROM now() - query_start)::bigint AS query_seconds,
  query
FROM pg_stat_activity
WHERE pid <> pg_backend_pid()
  AND state IS NOT NULL AND state <> 'idle'
  AND query_start IS NOT NULL
  AND now() - query_start >= $1::int * interval '1 second'
ORDER BY query_start ASC, pid
LIMIT $2";
pub const BLOCKING: &str = "SELECT blocked.pid AS blocked_pid, blocked.usename AS blocked_user, blocked.datname AS database_name,
  EXTRACT(EPOCH FROM now() - blocked.query_start)::bigint AS blocked_seconds,
  concat_ws(':', blocked.wait_event_type, blocked.wait_event) AS waiting_on,
  blocking.pid AS blocking_pid, blocking.usename AS blocking_user, blocking.state AS blocking_state,
  EXTRACT(EPOCH FROM now() - blocking.xact_start)::bigint AS blocking_xact_seconds,
  blocked.query AS blocked_query, blocking.query AS blocking_query
FROM pg_stat_activity AS blocked
CROSS JOIN LATERAL unnest(pg_blocking_pids(blocked.pid)) AS blocker(pid)
JOIN pg_stat_activity AS blocking ON blocking.pid = blocker.pid
WHERE blocked.pid <> pg_backend_pid()
ORDER BY blocked.query_start ASC NULLS LAST, blocked.pid, blocking.pid
LIMIT $1";
pub const LOCKS: &str =
    "SELECT l.pid, a.usename AS user_name, a.datname AS database_name, l.locktype,
  CASE WHEN l.relation IS NOT NULL THEN l.relation::regclass::text END AS relation,
  l.mode, l.granted,
  EXTRACT(EPOCH FROM now() - a.xact_start)::bigint AS xact_seconds, a.state, a.query
FROM pg_locks AS l LEFT JOIN pg_stat_activity AS a ON a.pid = l.pid
WHERE l.pid IS DISTINCT FROM pg_backend_pid()
  AND NOT (l.locktype = 'virtualxid' AND l.granted)
ORDER BY l.granted ASC, a.xact_start ASC NULLS LAST, l.pid
LIMIT $1";
pub const IN_RECOVERY: &str = "SELECT pg_is_in_recovery() AS in_recovery";
pub const PRIMARY_REPLICAS: &str = "SELECT pid, usename AS user_name, application_name, client_addr::text AS client_addr, state, sync_state,
  sent_lsn::text AS sent_lsn, replay_lsn::text AS replay_lsn,
  pg_wal_lsn_diff(pg_current_wal_lsn(), replay_lsn)::bigint AS replay_lag_bytes,
  write_lag::text AS write_lag, flush_lag::text AS flush_lag, replay_lag::text AS replay_lag
FROM pg_stat_replication
ORDER BY application_name, pid";
pub const PRIMARY_SLOTS: &str =
    "SELECT slot_name, slot_type, database, active, active_pid, restart_lsn::text AS restart_lsn,
  pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)::bigint AS retained_wal_bytes
FROM pg_replication_slots
ORDER BY slot_name";
pub const STANDBY_STATUS: &str = "SELECT pg_last_wal_receive_lsn()::text AS receive_lsn, pg_last_wal_replay_lsn()::text AS replay_lsn,
  pg_last_xact_replay_timestamp() AS last_replayed_at,
  EXTRACT(EPOCH FROM now() - pg_last_xact_replay_timestamp())::bigint AS replay_delay_seconds,
  pg_is_wal_replay_paused() AS replay_paused";
pub const STANDBY_RECEIVER: &str = "SELECT status, sender_host, sender_port, slot_name, latest_end_lsn::text AS latest_end_lsn, latest_end_time, last_msg_receipt_time
FROM pg_stat_wal_receiver";
pub const STANDBY_SLOTS: &str =
    "SELECT slot_name, slot_type, database, active, active_pid, restart_lsn::text AS restart_lsn,
  pg_wal_lsn_diff(pg_last_wal_replay_lsn(), restart_lsn)::bigint AS retained_wal_bytes
FROM pg_replication_slots
ORDER BY slot_name";
pub const CONNECTION_SUMMARY: &str = "SELECT count(*) FILTER (WHERE backend_type = 'client backend') AS client_connections,
  count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'active') AS active,
  count(*) FILTER (WHERE state IN ('idle in transaction', 'idle in transaction (aborted)')) AS idle_in_transaction,
  current_setting('max_connections')::int AS max_connections,
  current_setting('superuser_reserved_connections')::int AS superuser_reserved_connections
FROM pg_stat_activity";
pub const CONNECTION_GROUPS: &str = "SELECT COALESCE(state, '') AS state, usename AS user_name, datname AS database_name, count(*) AS connections
FROM pg_stat_activity
WHERE backend_type = 'client backend'
GROUP BY state, usename, datname
ORDER BY connections DESC, user_name, database_name
LIMIT $1";
pub const DATABASE_SIZES: &str = "SELECT d.datname AS database_name,
  CASE WHEN has_database_privilege(d.oid, 'CONNECT') OR pg_has_role('pg_read_all_stats', 'MEMBER') THEN pg_database_size(d.oid) END AS size_bytes,
  d.datallowconn AS allows_connections
FROM pg_database AS d
WHERE NOT d.datistemplate
ORDER BY size_bytes DESC NULLS LAST, database_name
LIMIT $1";
pub const CURRENT_DATABASE: &str = "SELECT current_database() AS database_name";
pub const TABLE_SIZES: &str = "SELECT n.nspname AS schema_name, c.relname AS table_name, c.relkind AS kind,
  pg_total_relation_size(c.oid) AS total_bytes, pg_relation_size(c.oid) AS table_bytes, pg_indexes_size(c.oid) AS index_bytes,
  CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::bigint END AS estimated_rows
FROM pg_class AS c
JOIN pg_namespace AS n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'm', 'p')
  AND n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg\\_toast%'
ORDER BY total_bytes DESC, schema_name, table_name
LIMIT $1";
pub const STATEMENTS_EXTENSION: &str = "SELECT n.nspname AS schema_name
FROM pg_extension AS e JOIN pg_namespace AS n ON n.oid = e.extnamespace
WHERE e.extname = 'pg_stat_statements'";
pub const SERVER_VERSION_NUM: &str =
    "SELECT current_setting('server_version_num')::int AS server_version_num";
pub const SETTING_BY_NAME: &str = "SELECT name, setting, unit, source, boot_val, reset_val, pending_restart, context, short_desc FROM pg_settings WHERE lower(name) = lower($1::text)";
pub const ALL_SETTINGS: &str = "SELECT name, setting, unit, source FROM pg_settings ORDER BY name";
pub const OWN_PID: &str = "SELECT pg_backend_pid() AS pid";
pub const SESSION_BY_PID: &str = "SELECT pid, usename AS user_name, datname AS database_name, application_name, client_addr::text AS client_addr, backend_type, state,
  EXTRACT(EPOCH FROM now() - query_start)::bigint AS query_seconds, query
FROM pg_stat_activity
WHERE pid = $1::int";
pub const CANCEL: &str = "SELECT pg_cancel_backend($1::int) AS signalled";
pub const TERMINATE: &str = "SELECT pg_terminate_backend($1::int) AS signalled";
pub const PROBE: &str = "SELECT current_setting('server_version') AS server_version, pg_is_in_recovery() AS in_recovery";

/// A double-quoted identifier (for a schema name read from `pg_extension`).
pub fn quote_postgres_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `pg_stat_statements`, from the schema its extension lives in.
pub fn build_top_statements_sql(schema: &str, server_version_num: f64) -> String {
    // PostgreSQL 13 renamed total_time / mean_time to *_exec_time.
    let (total, mean) = if server_version_num >= 130000.0 {
        ("total_exec_time", "mean_exec_time")
    } else {
        ("total_time", "mean_time")
    };
    format!(
        "SELECT s.queryid::text AS query_id, pg_get_userbyid(s.userid) AS user_name, d.datname AS database_name, s.calls,
  round(s.{total}::numeric, 1) AS total_ms, round(s.{mean}::numeric, 2) AS mean_ms, s.rows,
  s.shared_blks_hit, s.shared_blks_read, s.query
FROM {}.pg_stat_statements AS s
LEFT JOIN pg_database AS d ON d.oid = s.dbid
ORDER BY s.{total} DESC
LIMIT $1",
        quote_postgres_identifier(schema)
    )
}

fn int(value: u64) -> SqlParam {
    SqlParam::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

fn text(value: Option<String>) -> SqlParam {
    SqlParam::Text(value)
}

fn session_columns() -> Vec<OutputColumn> {
    vec![
        col("pid"),
        col_as("user_name", "user"),
        col_as("database_name", "database"),
        col_as("application_name", "application"),
        col_as("client_addr", "client"),
        col_as("backend_type", "backend"),
        col("state"),
        col("wait"),
        col_as("xact_seconds", "xact_s"),
        col_as("query_seconds", "query_s"),
        query_col("query"),
    ]
}

/// The rows with `wait` = `wait_event_type:wait_event`.
fn with_wait(rows: Vec<Obj>) -> Vec<Obj> {
    rows.into_iter()
        .map(|row| {
            let parts: Vec<String> = [row.at("wait_event_type"), row.at("wait_event")]
                .iter()
                .filter(|value| value.is_truthy())
                .map(Val::js_string)
                .collect();
            let wait = if parts.is_empty() {
                Val::Null
            } else {
                Val::Str(parts.join(":"))
            };
            row.with("wait", wait)
        })
        .collect()
}

/// A note when `pg_stat_activity` hid other roles' queries from this login.
fn privilege_note(rows: &[Obj]) -> Vec<OutputSection> {
    if rows
        .iter()
        .any(|row| row.at("query").as_str() == Some(INSUFFICIENT_PRIVILEGE_QUERY))
    {
        vec![note(format!("Some sessions show {INSUFFICIENT_PRIVILEGE_QUERY}: this login cannot see other roles' queries. Grant it pg_monitor (or pg_read_all_stats) to see them."))]
    } else {
        Vec::new()
    }
}

/// The `pg_stat_activity.state` values a catalog state names.
fn session_states(state: Option<&str>) -> Option<Vec<String>> {
    let state = state?;
    Some(match state {
        "active" => vec!["active".to_string()],
        "idle" => vec!["idle".to_string()],
        "idle-in-transaction" => vec![
            "idle in transaction".to_string(),
            "idle in transaction (aborted)".to_string(),
        ],
        other => vec![other.to_string()],
    })
}

fn first(rows: &[Obj]) -> Obj {
    rows.first().cloned().unwrap_or_default()
}

fn with_note(mut sections: Vec<OutputSection>, more: Option<OutputSection>) -> Vec<OutputSection> {
    sections.extend(more);
    sections
}

/// `Math.round(used / max * 100)%`, or `null`.
fn used_percent(used: Option<f64>, max: Option<f64>) -> Val {
    match (used, max) {
        (Some(used), Some(max)) if max != 0.0 => Val::Str(format!(
            "{}%",
            super::value::js_number_text(js_round(used / max * 100.0))
        )),
        _ => Val::Null,
    }
}

// ---- Reads ------------------------------------------------------------------------------------

async fn run_read(
    connection: &mut dyn SqlConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let command = run.command;
    let limit = flag_integer(command, "limit", DATABASE_DEFAULT_ROW_LIMIT);
    Ok(match command.operation.name {
        "ping" => {
            let row = first(&connection.query(PING, &[]).await?);
            DiagnosticOutcome::Ok(vec![fields(vec![
                field("status", "ok (PostgreSQL answered SELECT 1)"),
                field("user", row.at("user_name")),
                field("database", row.at("database_name")),
            ])])
        }
        "version" => {
            let row = first(&connection.query(VERSION, &[]).await?);
            DiagnosticOutcome::Ok(vec![fields(vec![
                field("server_version", row.at("server_version")),
                field("server_version_num", row.at("server_version_num")),
                field("version", row.at("version")),
                field("started_at", row.at("started_at")),
                field("uptime", row.at("uptime")),
                field("in_recovery", row.at("in_recovery")),
            ])])
        }
        "sessions" => {
            let rows = connection
                .query(
                    &sessions_sql(),
                    &[
                        SqlParam::TextArray(session_states(
                            flag_string(command, "state").as_deref(),
                        )),
                        text(flag_string(command, "user")),
                        text(flag_string(command, "database")),
                        int(limit + 1),
                    ],
                )
                .await?;
            let (rows, more) = limit_rows(
                with_wait(rows),
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}) or narrow with --state, --user or --database."),
            );
            let privilege = privilege_note(&rows);
            let mut sections = with_note(
                vec![table(
                    session_columns(),
                    rows,
                    Some("No sessions match (the agent's own session is not listed)."),
                )],
                more,
            );
            sections.extend(privilege);
            DiagnosticOutcome::Ok(sections)
        }
        "long-queries" => {
            let min_seconds = flag_integer(command, "min-seconds", 5);
            let rows = connection
                .query(LONG_QUERIES, &[int(min_seconds), int(limit + 1)])
                .await?;
            let (rows, more) = limit_rows(
                with_wait(rows),
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}) or --min-seconds."),
            );
            let privilege = privilege_note(&rows);
            let columns = session_columns()
                .into_iter()
                .filter(|column| column.key != "backend_type")
                .collect();
            let mut sections = with_note(
                vec![table(
                    columns,
                    rows,
                    Some(&format!(
                        "No statement has been running for {min_seconds} seconds or more."
                    )),
                )],
                more,
            );
            sections.extend(privilege);
            DiagnosticOutcome::Ok(sections)
        }
        "blocking" => {
            let rows = connection.query(BLOCKING, &[int(limit + 1)]).await?;
            let (rows, more) = limit_rows(
                rows,
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
            );
            DiagnosticOutcome::Ok(with_note(
                vec![records(
                    "Blocked sessions and the sessions blocking them",
                    vec![
                        col("blocked_pid"),
                        col("blocked_user"),
                        col_as("database_name", "database"),
                        col("blocked_seconds"),
                        col("waiting_on"),
                        col("blocking_pid"),
                        col("blocking_user"),
                        col("blocking_state"),
                        col("blocking_xact_seconds"),
                        query_col("blocked_query"),
                        query_col("blocking_query"),
                    ],
                    rows,
                    Some("No session is blocked by another session."),
                )],
                more,
            ))
        }
        "locks" => {
            let rows = connection.query(LOCKS, &[int(limit + 1)]).await?;
            let (rows, more) = limit_rows(
                rows,
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
            );
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    vec![
                        col("pid"),
                        col_as("user_name", "user"),
                        col_as("database_name", "database"),
                        col("locktype"),
                        col("relation"),
                        col("mode"),
                        col("granted"),
                        col_as("xact_seconds", "xact_s"),
                        col("state"),
                        query_col("query"),
                    ],
                    rows,
                    Some("No locks besides each transaction's own (the agent's session is not listed)."),
                )],
                more,
            ))
        }
        "replication" => run_replication(connection).await?,
        "connections" => {
            let row = first(&connection.query(CONNECTION_SUMMARY, &[]).await?);
            let groups = connection
                .query(CONNECTION_GROUPS, &[int(DATABASE_MAX_ROW_LIMIT + 1)])
                .await?;
            let (groups, more) = limit_rows(groups, DATABASE_MAX_ROW_LIMIT, "");
            let used = to_number_of(row.get("client_connections"));
            let max = to_number_of(row.get("max_connections"));
            DiagnosticOutcome::Ok(with_note(
                vec![
                    fields(vec![
                        field("client_connections", row.at("client_connections")),
                        field("active", row.at("active")),
                        field("idle_in_transaction", row.at("idle_in_transaction")),
                        field("max_connections", row.at("max_connections")),
                        field(
                            "superuser_reserved_connections",
                            row.at("superuser_reserved_connections"),
                        ),
                        field("used_percent", used_percent(used, max)),
                    ]),
                    titled_table(
                        "Client connections by state, user and database",
                        vec![
                            col("state"),
                            col_as("user_name", "user"),
                            col_as("database_name", "database"),
                            col("connections"),
                        ],
                        groups,
                        None,
                    ),
                ],
                more,
            ))
        }
        "database-sizes" => {
            let rows = connection
                .query(DATABASE_SIZES, &[int(DATABASE_MAX_ROW_LIMIT + 1)])
                .await?;
            let (rows, more) = limit_rows(rows, DATABASE_MAX_ROW_LIMIT, "");
            let rows = rows
                .into_iter()
                .map(|row| {
                    let size = if matches!(row.at("size_bytes"), Val::Null) {
                        "(no access)".to_string()
                    } else {
                        format_bytes(&row.at("size_bytes"))
                    };
                    row.with("size", Val::Str(size))
                })
                .collect();
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    vec![
                        col_as("database_name", "database"),
                        col("size"),
                        col("size_bytes"),
                        col("allows_connections"),
                    ],
                    rows,
                    None,
                )],
                more,
            ))
        }
        "table-sizes" => {
            let current = first(&connection.query(CURRENT_DATABASE, &[]).await?);
            let rows = connection.query(TABLE_SIZES, &[int(limit + 1)]).await?;
            let (rows, more) = limit_rows(
                rows,
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
            );
            let rows = rows
                .into_iter()
                .map(|row| {
                    let total = format_bytes(&row.at("total_bytes"));
                    let data = format_bytes(&row.at("table_bytes"));
                    let indexes = format_bytes(&row.at("index_bytes"));
                    row.with("total", Val::Str(total))
                        .with("table_size", Val::Str(data))
                        .with("index_size", Val::Str(indexes))
                })
                .collect();
            let name = match current.at("database_name") {
                Val::Null => String::new(),
                other => other.js_string(),
            };
            DiagnosticOutcome::Ok(with_note(
                vec![titled_table(
                    &format!("Largest tables in database {name}"),
                    vec![
                        col_as("schema_name", "schema"),
                        col_as("table_name", "table"),
                        col("kind"),
                        col("total"),
                        col_as("table_size", "data"),
                        col_as("index_size", "indexes"),
                        col("estimated_rows"),
                    ],
                    rows,
                    Some("This database has no tables."),
                )],
                more,
            ))
        }
        "top-statements" => run_top_statements(connection, limit).await?,
        "settings" => run_settings(connection, argument_string(command)).await?,
        other => failed(format!("db {other} is not available on PostgreSQL.")),
    })
}

async fn run_replication(connection: &mut dyn SqlConnection) -> Result<DiagnosticOutcome, DbError> {
    let in_recovery = first(&connection.query(IN_RECOVERY, &[]).await?)
        .at("in_recovery")
        .is_true();
    let slot_columns = || {
        vec![
            col_as("slot_name", "slot"),
            col_as("slot_type", "type"),
            col("database"),
            col("active"),
            col("active_pid"),
            col("restart_lsn"),
            col("retained_wal"),
        ]
    };
    let with_retained = |rows: Vec<Obj>| -> Vec<Obj> {
        rows.into_iter()
            .map(|row| {
                let retained = format_bytes(&row.at("retained_wal_bytes"));
                row.with("retained_wal", Val::Str(retained))
            })
            .collect()
    };
    if !in_recovery {
        let replicas = connection.query(PRIMARY_REPLICAS, &[]).await?;
        let slots = connection.query(PRIMARY_SLOTS, &[]).await?;
        return Ok(DiagnosticOutcome::Ok(vec![
            fields(vec![field("role", "primary (not in recovery)")]),
            titled_table(
                "Replicas streaming from this server (pg_stat_replication)",
                vec![
                    col("pid"),
                    col_as("application_name", "application"),
                    col_as("client_addr", "client"),
                    col("state"),
                    col("sync_state"),
                    col("sent_lsn"),
                    col("replay_lsn"),
                    col("replay_lag_bytes"),
                    col("write_lag"),
                    col("flush_lag"),
                    col("replay_lag"),
                ],
                replicas,
                Some("No replica is connected."),
            ),
            titled_table(
                "Replication slots",
                slot_columns(),
                with_retained(slots),
                Some("No replication slots."),
            ),
        ]));
    }
    let status = first(&connection.query(STANDBY_STATUS, &[]).await?);
    let receiver = connection.query(STANDBY_RECEIVER, &[]).await?;
    let slots = connection.query(STANDBY_SLOTS, &[]).await?;
    Ok(DiagnosticOutcome::Ok(vec![
        fields(vec![
            field("role", "standby (in recovery)"),
            field("receive_lsn", status.at("receive_lsn")),
            field("replay_lsn", status.at("replay_lsn")),
            field("last_replayed_at", status.at("last_replayed_at")),
            field("replay_delay_seconds", status.at("replay_delay_seconds")),
            field("replay_paused", status.at("replay_paused")),
        ]),
        titled_table(
            "WAL receiver (pg_stat_wal_receiver)",
            vec![
                col("status"),
                col("sender_host"),
                col("sender_port"),
                col_as("slot_name", "slot"),
                col("latest_end_lsn"),
                col("latest_end_time"),
                col("last_msg_receipt_time"),
            ],
            receiver,
            Some("No WAL receiver is running: this standby is not streaming (it may be restoring from an archive)."),
        ),
        titled_table(
            "Replication slots",
            slot_columns(),
            with_retained(slots),
            Some("No replication slots."),
        ),
    ]))
}

async fn run_top_statements(
    connection: &mut dyn SqlConnection,
    limit: u64,
) -> Result<DiagnosticOutcome, DbError> {
    let current = first(&connection.query(CURRENT_DATABASE, &[]).await?);
    let database = match current.at("database_name") {
        Val::Null => String::new(),
        other => other.js_string(),
    };
    let extension = first(&connection.query(STATEMENTS_EXTENSION, &[]).await?);
    let schema = match extension.at("schema_name") {
        Val::Str(schema) if !schema.is_empty() => schema,
        _ => {
            return Ok(DiagnosticOutcome::Ok(vec![note(format!(
                "pg_stat_statements is not installed in database {database}, so there are no statement statistics to read. To collect them, add pg_stat_statements to shared_preload_libraries (a restart), then run CREATE EXTENSION pg_stat_statements; in {database}."
            ))]))
        }
    };
    let version = first(&connection.query(SERVER_VERSION_NUM, &[]).await?);
    let server_version_num = to_number_of(version.get("server_version_num"))
        .filter(|number| *number != 0.0)
        .unwrap_or(0.0);
    let rows = match connection
        .query(
            &build_top_statements_sql(&schema, server_version_num),
            &[int(limit + 1)],
        )
        .await
    {
        Ok(rows) => rows,
        // 55000: the extension exists but its library was never loaded.
        Err(err) if err.error_code().as_deref() == Some("55000") => {
            return Ok(failed(format!(
                "pg_stat_statements is installed in database {database} but not loaded: add it to shared_preload_libraries and restart PostgreSQL ({}).",
                err.message
            )))
        }
        Err(err) => return Err(err),
    };
    let (rows, more) = limit_rows(
        rows,
        limit,
        &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
    );
    Ok(DiagnosticOutcome::Ok(with_note(
        vec![titled_table(
            "Statements by total execution time (pg_stat_statements)",
            vec![
                col("query_id"),
                col_as("user_name", "user"),
                col_as("database_name", "database"),
                col("calls"),
                col("total_ms"),
                col("mean_ms"),
                col("rows"),
                col_as("shared_blks_hit", "blks_hit"),
                col_as("shared_blks_read", "blks_read"),
                query_col("query"),
            ],
            rows,
            Some("pg_stat_statements has no statements yet."),
        )],
        more,
    )))
}

/// A connection string (`primary_conninfo`) shown masked.
fn mask_setting_value(name: &Val, value: Val) -> Val {
    match name {
        Val::Str(name) if name.to_ascii_lowercase().contains("conninfo") && value.is_truthy() => {
            Val::Str(MASKED_CONNINFO.to_string())
        }
        _ => value,
    }
}

fn is_credential(name: &Val) -> bool {
    match name {
        Val::Str(name) => is_database_credential_setting_name(name),
        _ => false,
    }
}

async fn run_settings(
    connection: &mut dyn SqlConnection,
    name: Option<String>,
) -> Result<DiagnosticOutcome, DbError> {
    if let Some(name) = name {
        let rows = connection
            .query(SETTING_BY_NAME, &[text(Some(name.clone()))])
            .await?;
        let Some(row) = rows.into_iter().find(|row| !is_credential(&row.at("name"))) else {
            return Ok(failed(format!(
                "PostgreSQL has no setting named \"{name}\" (SHOW ALL lists them; db settings with no name prints every one)."
            )));
        };
        let setting_name = row.at("name");
        return Ok(DiagnosticOutcome::Ok(vec![fields(vec![
            field("name", setting_name.clone()),
            field(
                "setting",
                mask_setting_value(&setting_name, row.at("setting")),
            ),
            field("unit", row.at("unit")),
            field("source", row.at("source")),
            field(
                "boot_val",
                mask_setting_value(&setting_name, row.at("boot_val")),
            ),
            field(
                "reset_val",
                mask_setting_value(&setting_name, row.at("reset_val")),
            ),
            field("pending_restart", row.at("pending_restart")),
            field("context", row.at("context")),
            field("description", row.at("short_desc")),
        ])]));
    }
    let rows = connection.query(ALL_SETTINGS, &[]).await?;
    let total = rows.len();
    let shown: Vec<Obj> = rows
        .into_iter()
        .filter(|row| !is_credential(&row.at("name")))
        .map(|row| {
            let masked = mask_setting_value(&row.at("name"), row.at("setting"));
            row.with("setting", masked)
        })
        .collect();
    let hidden = total - shown.len();
    Ok(DiagnosticOutcome::Ok(vec![
        table(
            vec![col("name"), col("unit"), col("source"), col("setting")],
            shown,
            None,
        ),
        note(format!("{hidden} credential setting(s) are not shown.")),
    ]))
}

// ---- Writes -----------------------------------------------------------------------------------

async fn run_write(
    connection: &mut dyn SqlConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let operation = run.command.operation.name;
    let is_cancel = operation == "cancel-query";
    let Some(pid) = session_id_of(run.command).filter(|pid| *pid <= 2_147_483_647) else {
        return Ok(refused_by_agent(format!(
            "\"{}\" is not a PostgreSQL backend pid.",
            argument_text(run.command)
        )));
    };
    connection
        .query(
            SET_SESSION_TIMEOUTS,
            &[
                text(Some(run.statement_timeout_ms.to_string())),
                text(Some(run.lock_timeout_ms.to_string())),
            ],
        )
        .await?;
    let own = to_number_of(first(&connection.query(OWN_PID, &[]).await?).get("pid"));
    if own == Some(pid as f64) {
        return Ok(refused_by_agent(format!(
            "pid {pid} is the agent's own connection (session:{pid}); it never signals itself."
        )));
    }
    let Some(target) = connection
        .query(SESSION_BY_PID, &[int(pid)])
        .await?
        .into_iter()
        .next()
    else {
        return Ok(not_run(format!(
            "PostgreSQL has no session with pid {pid} (it may have ended already). Run db sessions to see the current ones; nothing was changed."
        )));
    };
    if target.at("application_name").as_str() == Some(DATABASE_AI_AGENT_APPLICATION_NAME) {
        return Ok(refused_by_agent(format!(
            "pid {pid} is another connection of the Database AI agent ({DATABASE_AI_AGENT_APPLICATION_NAME}); it never signals its own sessions."
        )));
    }
    let backend_type = target
        .at("backend_type")
        .as_str()
        .unwrap_or("client backend")
        .to_string();
    let allowed = if is_cancel {
        CANCELLABLE_BACKEND_TYPES
    } else {
        TERMINABLE_BACKEND_TYPES
    };
    if !allowed.contains(&backend_type.as_str()) {
        return Ok(refused_by_agent(format!(
            "pid {pid} is a PostgreSQL {backend_type} process, not a client session; db {operation} only {}.",
            if is_cancel {
                "cancels client sessions' (and autovacuum's) statements"
            } else {
                "disconnects client sessions"
            }
        )));
    }
    let state = target.at("state");
    if is_cancel && state.as_str() != Some("active") {
        let shown = if state.is_truthy() {
            state.js_string()
        } else {
            "not running a statement".to_string()
        };
        let idle_hint = if state
            .as_str()
            .unwrap_or_default()
            .starts_with("idle in transaction")
        {
            format!(" An idle transaction ends only with its session: db terminate-session {pid}.")
        } else {
            String::new()
        };
        return Ok(not_run(format!(
            "Session {pid} is {shown}: there is no running statement to cancel, so nothing was changed.{idle_hint}"
        )));
    }
    let signalled = first(
        &connection
            .query(if is_cancel { CANCEL } else { TERMINATE }, &[int(pid)])
            .await?,
    )
    .at("signalled")
    .is_true();
    let target_section = titled_fields(
        "The session, before",
        vec![
            field("pid", target.at("pid")),
            field("user", target.at("user_name")),
            field("database", target.at("database_name")),
            field("application", target.at("application_name")),
            field("client", target.at("client_addr")),
            field("state", target.at("state")),
            field("query_seconds", target.at("query_seconds")),
            query_field("query", target.at("query")),
        ],
    );
    if !signalled {
        return Ok(failed_with(
            format!("PostgreSQL did not signal pid {pid}: the session ended before the signal arrived, or this login may not signal it."),
            vec![target_section],
        ));
    }
    (run.sleep)(run.settle_ms).await;
    let now = connection
        .query(SESSION_BY_PID, &[int(pid)])
        .await?
        .into_iter()
        .next();
    let state_of = |row: &Obj| {
        let state = row.at("state");
        if state.is_truthy() {
            state.js_string()
        } else {
            "unknown".to_string()
        }
    };
    let after = match now {
        None if is_cancel => {
            format!("Session {pid} is gone (its client disconnected after the cancel).")
        }
        None => format!("Session {pid} is gone."),
        Some(now) if is_cancel => format!(
            "Session {pid} is now {}{}.",
            state_of(&now),
            if now.at("state").as_str() == Some("active") {
                " (it may still be finishing the cancel, or already running its next statement)"
            } else {
                ""
            }
        ),
        Some(now) => format!(
            "Session {pid} is still listed ({}); PostgreSQL may take a moment to end it.",
            state_of(&now)
        ),
    };
    Ok(DiagnosticOutcome::Ok(vec![
        note(if is_cancel {
            format!("Cancelled the running statement of session {pid} (pg_cancel_backend). The session stays connected.")
        } else {
            format!("Terminated session {pid} (pg_terminate_backend): its open transaction is rolled back and its client must reconnect.")
        }),
        target_section,
        note(after),
    ]))
}

/// `runPostgresDiagnostic`: a write as it is; a read inside a read-only transaction with time
/// limits, rolled back.
pub async fn run_postgres_diagnostic(
    connection: &mut dyn SqlConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let operation = run.command.operation.name;
    if operation == "cancel-query" || operation == "terminate-session" {
        return run_write(connection, run).await;
    }
    connection.query(BEGIN_READ_ONLY, &[]).await?;
    let read = async {
        connection
            .query(
                SET_LOCAL_TIMEOUTS,
                &[
                    text(Some(run.statement_timeout_ms.to_string())),
                    text(Some(run.lock_timeout_ms.to_string())),
                ],
            )
            .await?;
        run_read(connection, run).await
    }
    .await;
    // A rollback that fails leaves nothing behind: the connection is closed next.
    let _ = connection.query(ROLLBACK, &[]).await;
    read
}

/// `probePostgres`: the server's version and whether it is a standby.
pub async fn probe_postgres(connection: &mut dyn SqlConnection) -> Result<EngineProbe, DbError> {
    let row = first(&connection.query(PROBE, &[]).await?);
    let version = row
        .at("server_version")
        .as_str()
        .and_then(|text| text.split(' ').next())
        .unwrap_or_default()
        .to_string();
    Ok(EngineProbe {
        tool_version: Some(if version.is_empty() {
            "PostgreSQL".to_string()
        } else {
            format!("PostgreSQL {version}")
        }),
        details: vec![
            (
                "serverVersion".to_string(),
                if version.is_empty() {
                    Val::Null
                } else {
                    Val::Str(version)
                },
            ),
            (
                "inRecovery".to_string(),
                Val::Bool(row.at("in_recovery").is_true()),
            ),
        ],
    })
}

/// `describePostgresError`: SQLSTATE -> what an operator should change.
pub fn describe_postgres_error(
    err: &DbError,
    username: &str,
    credential_source: &str,
    database: &str,
) -> Option<String> {
    let message = &err.message;
    Some(match err.error_code().as_deref()? {
        "28P01" | "28000" => format!("PostgreSQL refused the login \"{username}\" ({message}). Check {credential_source}, and that pg_hba.conf lets this user connect from the agent's address."),
        "3D000" => format!("PostgreSQL has no database \"{database}\" ({message}). Set ONEUPTIME_AI_DATABASE_NAME to a database the login may connect to (postgres by default)."),
        "42501" => format!("The login \"{username}\" lacks a privilege this needs ({message}). Grant it pg_monitor for reads, and pg_signal_backend to cancel queries or end sessions."),
        "57014" => format!("PostgreSQL cancelled the statement: it ran longer than the command's time budget ({message})."),
        "55P03" => format!("The statement waited too long for a lock and was stopped ({message})."),
        "53300" => format!("PostgreSQL has no free connection slot ({message}): max_connections is reached, which is itself worth investigating."),
        "57P03" => format!("PostgreSQL is not accepting connections yet ({message}): it is starting up, shutting down or in recovery."),
        "42P01" | "42883" | "42703" => format!("This PostgreSQL version lacks something the diagnostic reads ({message}). The Database AI agent supports PostgreSQL 11 and later."),
        _ => return None,
    })
}
