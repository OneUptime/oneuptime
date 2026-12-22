//! PgBouncer's pools, as PgBouncer itself says (`#12913`, matching Node's
//! `Common/Types/InstanceCapacity/PgBouncerPools.ts` and
//! `Common/Server/Utils/InstanceHealth/PgBouncerPools.ts`).
//!
//! Behind PgBouncer (`DATABASE_POOLER=pgbouncer`, or `DATABASE_HOST=pgbouncer`
//! when `DATABASE_POOLER` is unset), PostgreSQL sees only the server
//! connections PgBouncer opens, so its own connection count stays flat while
//! clients wait in PgBouncer's pool. Both `GET /api/admin/health/capacity` and
//! `InstanceHealth:EvaluateInstanceCapacity` read PgBouncer's console database
//! (`"pgbouncer"`) over PostgreSQL's Simple Query protocol (`SHOW POOLS` twice,
//! one second apart, then `SHOW DATABASES`) using one dedicated connection.

use std::time::Duration;

use ou_config::EnvSource;
use serde::Serialize;
use sqlx::postgres::{PgConnectOptions, PgRow, PgSslMode};
use sqlx::{ConnectOptions as _, Connection as _, PgConnection, PgPool, Row as _, ValueRef as _};

/// Environment variable naming the database connection pooler (`DATABASE_POOLER`).
pub const DATABASE_POOLER_ENVIRONMENT_KEY: &str = "DATABASE_POOLER";
/// Value identifying PgBouncer (`pgbouncer`).
pub const PGBOUNCER_POOLER: &str = "pgbouncer";
/// PgBouncer's admin console database (`PGBOUNCER_CONSOLE_DATABASE`).
pub const PGBOUNCER_CONSOLE_DATABASE: &str = "pgbouncer";
/// Connection `application_name` used for PgBouncer capacity reads.
pub const PGBOUNCER_READ_APPLICATION_NAME: &str = "oneuptime-capacity";

/// Near the limit once a client has waited 1 second (`PGBOUNCER_WAIT_NEAR_LIMIT_MS`).
pub const PGBOUNCER_WAIT_NEAR_LIMIT_MS: f64 = 1_000.0;
/// Critical once a client has waited 10 seconds (`PGBOUNCER_WAIT_CRITICAL_MS`).
pub const PGBOUNCER_WAIT_CRITICAL_MS: f64 = 10_000.0;
/// Pause between the two `SHOW POOLS` reads (`PGBOUNCER_READ_INTERVAL_MS`).
pub const PGBOUNCER_READ_INTERVAL: Duration = Duration::from_millis(1_000);
/// Statement timeout per PgBouncer console query (`STATEMENT_TIMEOUT_IN_MS`).
pub const PGBOUNCER_STATEMENT_TIMEOUT: Duration = Duration::from_secs(5);
/// Overall timeout for reading PgBouncer's pools (`READ_TIMEOUT_MS`).
pub const PGBOUNCER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// PgBouncer's pools as the two `SHOW POOLS` reads and `SHOW DATABASES` found
/// them (`InstanceCapacityPgBouncerReading`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PgBouncerReading {
    /// Clients waiting for a connection to PostgreSQL, at each read.
    pub clients_waiting: Vec<f64>,
    /// The longest any of them had waited, at either read, in milliseconds.
    pub max_wait_ms: f64,
    /// Connections to PostgreSQL OneUptime's pool holds. `None`: not read.
    pub server_connections: Option<f64>,
    /// How many it may open: its `pool_size`, capped by `max_db_connections`.
    pub pool_size: Option<f64>,
}

/// One read of `SHOW POOLS` (`PgBouncerPoolsRead`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PgBouncerPoolsRead {
    /// Total clients waiting across every non-console pool.
    pub clients_waiting: f64,
    /// Longest wait in milliseconds (`maxwait * 1000 + maxwait_us / 1000`).
    pub max_wait_ms: f64,
    /// Connections to PostgreSQL held by OneUptime's `(database, user)` pool.
    pub server_connections: Option<f64>,
}

/// Parsed row from PgBouncer's `SHOW POOLS`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PgBouncerPoolRow {
    pub database: String,
    pub user: String,
    pub cl_waiting: String,
    pub maxwait: String,
    pub maxwait_us: String,
    pub sv_active: String,
    pub sv_idle: String,
    pub sv_used: String,
    pub sv_tested: String,
    pub sv_login: String,
}

/// Parsed row from PgBouncer's `SHOW DATABASES`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PgBouncerDatabaseRow {
    pub name: String,
    pub pool_size: String,
    pub max_connections: String,
}

/// Whether OneUptime reaches PostgreSQL through PgBouncer
/// (`isPostgresBehindPgBouncer`).
pub fn is_postgres_behind_pgbouncer(env: &EnvSource) -> bool {
    let pooler = env
        .get(DATABASE_POOLER_ENVIRONMENT_KEY)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    if let Some(pooler) = pooler {
        return pooler == PGBOUNCER_POOLER;
    }
    env.get("DATABASE_HOST")
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
        == Some(PGBOUNCER_POOLER)
}

/// Whether PgBouncer's pools are near their limit (`isPgBouncerNearLimit`):
/// once a client has waited a second, or clients wait at every read while not
/// previously near the limit; once near, until no client waits at any read.
pub fn is_pgbouncer_near_limit(reading: &PgBouncerReading, was_near_limit: bool) -> bool {
    if reading.max_wait_ms >= PGBOUNCER_WAIT_NEAR_LIMIT_MS {
        return true;
    }
    if was_near_limit {
        return reading.clients_waiting.iter().any(|&count| count > 0.0);
    }
    reading.clients_waiting.len() > 1 && reading.clients_waiting.iter().all(|&count| count > 0.0)
}

fn to_count(raw: &str) -> f64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() && value > 0.0 => value,
        _ => 0.0,
    }
}

/// Aggregates one `SHOW POOLS` response (`readPgBouncerPools`).
pub fn read_pgbouncer_pools_rows(
    rows: &[PgBouncerPoolRow],
    app_database: &str,
    app_username: &str,
) -> PgBouncerPoolsRead {
    let mut clients_waiting = 0.0;
    let mut max_wait_ms = 0.0_f64;
    let mut server_connections: Option<f64> = None;

    for row in rows {
        if row.database == PGBOUNCER_CONSOLE_DATABASE {
            continue;
        }
        clients_waiting += to_count(&row.cl_waiting);
        let wait_ms = to_count(&row.maxwait) * 1_000.0 + to_count(&row.maxwait_us) / 1_000.0;
        max_wait_ms = max_wait_ms.max(wait_ms);

        if row.database == app_database && row.user == app_username {
            let pool_conns = to_count(&row.sv_active)
                + to_count(&row.sv_idle)
                + to_count(&row.sv_used)
                + to_count(&row.sv_tested)
                + to_count(&row.sv_login);
            server_connections = Some(server_connections.unwrap_or(0.0) + pool_conns);
        }
    }

    PgBouncerPoolsRead {
        clients_waiting,
        max_wait_ms,
        server_connections,
    }
}

/// Extracts how many server connections OneUptime's pool may open from
/// `SHOW DATABASES` (`readPgBouncerPoolSize`).
pub fn read_pgbouncer_pool_size(rows: &[PgBouncerDatabaseRow], app_database: &str) -> Option<f64> {
    let row = rows
        .iter()
        .find(|candidate| candidate.name == app_database)?;
    let pool_size = to_count(&row.pool_size);
    let max_connections = to_count(&row.max_connections);
    if pool_size <= 0.0 {
        return (max_connections > 0.0).then_some(max_connections);
    }
    if max_connections > 0.0 {
        Some(pool_size.min(max_connections))
    } else {
        Some(pool_size)
    }
}

fn cell_text(row: &PgRow, column: &str) -> String {
    row.try_get_raw(column)
        .ok()
        .filter(|raw| !raw.is_null())
        .and_then(|raw| raw.as_str().ok().map(ToString::to_string))
        .unwrap_or_default()
}

fn pg_row_to_pool_row(row: &PgRow) -> PgBouncerPoolRow {
    PgBouncerPoolRow {
        database: cell_text(row, "database"),
        user: cell_text(row, "user"),
        cl_waiting: cell_text(row, "cl_waiting"),
        maxwait: cell_text(row, "maxwait"),
        maxwait_us: cell_text(row, "maxwait_us"),
        sv_active: cell_text(row, "sv_active"),
        sv_idle: cell_text(row, "sv_idle"),
        sv_used: cell_text(row, "sv_used"),
        sv_tested: cell_text(row, "sv_tested"),
        sv_login: cell_text(row, "sv_login"),
    }
}

fn pg_row_to_database_row(row: &PgRow) -> PgBouncerDatabaseRow {
    PgBouncerDatabaseRow {
        name: cell_text(row, "name"),
        pool_size: cell_text(row, "pool_size"),
        max_connections: cell_text(row, "max_connections"),
    }
}

/// Derives `PgConnectOptions` targeting PgBouncer's `"pgbouncer"` console
/// database from the application pool's options.
pub fn pgbouncer_console_connect_options(base: &PgConnectOptions) -> PgConnectOptions {
    let can_strip_via_url = base.get_options().is_some()
        && matches!(
            base.get_ssl_mode(),
            PgSslMode::Disable | PgSslMode::Allow | PgSslMode::Prefer
        );
    let clean = if can_strip_via_url {
        let url = base.to_url_lossy();
        PgConnectOptions::from_url(&url).unwrap_or_else(|_| base.clone())
    } else {
        base.clone()
    };
    clean
        .database(PGBOUNCER_CONSOLE_DATABASE)
        .application_name(PGBOUNCER_READ_APPLICATION_NAME)
        .extra_float_digits(None)
        .statement_cache_capacity(0)
}

async fn run_pgbouncer_console_reads(
    console_options: &PgConnectOptions,
    app_database: &str,
    app_username: &str,
    interval: Duration,
) -> Result<PgBouncerReading, sqlx::Error> {
    let mut conn = PgConnection::connect_with(console_options).await?;
    let read_result: Result<PgBouncerReading, sqlx::Error> = async {
        // PgBouncer's admin console speaks ONLY the Simple Query protocol,
        // which `sqlx::raw_sql` emits (`Q` message, no Parse/Bind/Execute).
        let first_rows = tokio::time::timeout(
            PGBOUNCER_STATEMENT_TIMEOUT,
            sqlx::raw_sql("SHOW POOLS").fetch_all(&mut conn),
        )
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
        let first_parsed: Vec<PgBouncerPoolRow> =
            first_rows.iter().map(pg_row_to_pool_row).collect();
        let first = read_pgbouncer_pools_rows(&first_parsed, app_database, app_username);

        if !interval.is_zero() {
            tokio::time::sleep(interval).await;
        }

        let second_rows = tokio::time::timeout(
            PGBOUNCER_STATEMENT_TIMEOUT,
            sqlx::raw_sql("SHOW POOLS").fetch_all(&mut conn),
        )
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
        let second_parsed: Vec<PgBouncerPoolRow> =
            second_rows.iter().map(pg_row_to_pool_row).collect();
        let second = read_pgbouncer_pools_rows(&second_parsed, app_database, app_username);

        let db_rows = tokio::time::timeout(
            PGBOUNCER_STATEMENT_TIMEOUT,
            sqlx::raw_sql("SHOW DATABASES").fetch_all(&mut conn),
        )
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
        let db_parsed: Vec<PgBouncerDatabaseRow> =
            db_rows.iter().map(pg_row_to_database_row).collect();
        let pool_size = read_pgbouncer_pool_size(&db_parsed, app_database);

        Ok(PgBouncerReading {
            clients_waiting: vec![first.clients_waiting, second.clients_waiting],
            max_wait_ms: first.max_wait_ms.max(second.max_wait_ms),
            server_connections: second.server_connections,
            pool_size,
        })
    }
    .await;

    let _ = conn.close().await;
    read_result
}

/// Reads PgBouncer's pools using the connection options of `pool`, twice
/// `interval` apart, bounded by `timeout`. Returns `None` on error or timeout
/// (fail-open).
pub async fn read_pgbouncer_pools_with_options(
    base_options: &PgConnectOptions,
    app_database: &str,
    app_username: &str,
    interval: Duration,
    timeout: Duration,
) -> Option<PgBouncerReading> {
    let console_options = pgbouncer_console_connect_options(base_options);
    match tokio::time::timeout(
        timeout,
        run_pgbouncer_console_reads(&console_options, app_database, app_username, interval),
    )
    .await
    {
        Ok(Ok(reading)) => Some(reading),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "InstanceCapacity: could not read PgBouncer's pools.");
            None
        }
        Err(_) => {
            tracing::warn!("InstanceCapacity: PgBouncer's pools took over 10 seconds to read.");
            None
        }
    }
}

/// Reads PgBouncer's pools twice, one second apart, at the address `pool`
/// connects to (`readPgBouncerPoolsReading`). Fail-open (`None` on error or
/// timeout).
pub async fn read_pgbouncer_pools_from_pool(pool: &PgPool) -> Option<PgBouncerReading> {
    let base = pool.connect_options();
    let app_database = base.get_database().unwrap_or("oneuptimedb");
    let app_username = base.get_username();
    read_pgbouncer_pools_with_options(
        &base,
        app_database,
        app_username,
        PGBOUNCER_READ_INTERVAL,
        PGBOUNCER_READ_TIMEOUT,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn detects_pgbouncer_from_pooler_or_host() {
        assert!(!is_postgres_behind_pgbouncer(&env(&[])));
        assert!(!is_postgres_behind_pgbouncer(&env(&[(
            "DATABASE_HOST",
            "postgres",
        )])));
        assert!(is_postgres_behind_pgbouncer(&env(&[(
            "DATABASE_HOST",
            "pgbouncer",
        )])));
        assert!(is_postgres_behind_pgbouncer(&env(&[(
            "DATABASE_POOLER",
            " PgBouncer ",
        )])));
        assert!(!is_postgres_behind_pgbouncer(&env(&[
            ("DATABASE_POOLER", "none"),
            ("DATABASE_HOST", "pgbouncer"),
        ])));
    }

    #[test]
    fn evaluates_pgbouncer_hysteresis_and_thresholds() {
        let idle = PgBouncerReading {
            clients_waiting: vec![0.0, 0.0],
            max_wait_ms: 0.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        };
        assert!(!is_pgbouncer_near_limit(&idle, false));
        assert!(!is_pgbouncer_near_limit(&idle, true));

        let brief_one = PgBouncerReading {
            clients_waiting: vec![2.0, 0.0],
            max_wait_ms: 120.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        };
        // Only one read had waiters and wait < 1s -> healthy if not already near, stays near if already near.
        assert!(!is_pgbouncer_near_limit(&brief_one, false));
        assert!(is_pgbouncer_near_limit(&brief_one, true));

        let waiting_both = PgBouncerReading {
            clients_waiting: vec![1.0, 3.0],
            max_wait_ms: 250.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        };
        assert!(is_pgbouncer_near_limit(&waiting_both, false));

        let long_wait = PgBouncerReading {
            clients_waiting: vec![1.0, 0.0],
            max_wait_ms: 1_000.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        };
        assert!(is_pgbouncer_near_limit(&long_wait, false));
    }

    #[test]
    fn parses_show_pools_and_show_databases_rows() {
        let rows = vec![
            PgBouncerPoolRow {
                database: "pgbouncer".to_string(),
                user: "pgbouncer".to_string(),
                cl_waiting: "99".to_string(),
                maxwait: "99".to_string(),
                ..PgBouncerPoolRow::default()
            },
            PgBouncerPoolRow {
                database: "oneuptimedb".to_string(),
                user: "oneuptime".to_string(),
                cl_waiting: "4".to_string(),
                maxwait: "2".to_string(),
                maxwait_us: "350000".to_string(),
                sv_active: "12".to_string(),
                sv_idle: "3".to_string(),
                sv_used: "1".to_string(),
                sv_tested: "0".to_string(),
                sv_login: "2".to_string(),
            },
            PgBouncerPoolRow {
                database: "other".to_string(),
                user: "other".to_string(),
                cl_waiting: "1".to_string(),
                maxwait: "0".to_string(),
                maxwait_us: "500000".to_string(),
                sv_active: "50".to_string(),
                ..PgBouncerPoolRow::default()
            },
        ];
        let parsed = read_pgbouncer_pools_rows(&rows, "oneuptimedb", "oneuptime");
        assert_eq!(parsed.clients_waiting, 5.0);
        assert!((parsed.max_wait_ms - 2_350.0).abs() < 1e-6);
        assert_eq!(parsed.server_connections, Some(18.0));

        let dbs = vec![
            PgBouncerDatabaseRow {
                name: "oneuptimedb".to_string(),
                pool_size: "200".to_string(),
                max_connections: "150".to_string(),
            },
            PgBouncerDatabaseRow {
                name: "uncapped".to_string(),
                pool_size: "200".to_string(),
                max_connections: "0".to_string(),
            },
            PgBouncerDatabaseRow {
                name: "max_only".to_string(),
                pool_size: "0".to_string(),
                max_connections: "80".to_string(),
            },
        ];
        assert_eq!(read_pgbouncer_pool_size(&dbs, "oneuptimedb"), Some(150.0));
        assert_eq!(read_pgbouncer_pool_size(&dbs, "uncapped"), Some(200.0));
        assert_eq!(read_pgbouncer_pool_size(&dbs, "max_only"), Some(80.0));
        assert_eq!(read_pgbouncer_pool_size(&dbs, "missing"), None);
    }

    fn write_pg_frame(tag: u8, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() + 4) as i32;
        let mut out = Vec::with_capacity(1 + 4 + payload.len());
        out.push(tag);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn row_description(columns: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(columns.len() as i16).to_be_bytes());
        for col in columns {
            body.extend_from_slice(col.as_bytes());
            body.push(0);
            body.extend_from_slice(&0_i32.to_be_bytes()); // table oid
            body.extend_from_slice(&0_i16.to_be_bytes()); // attr num
            body.extend_from_slice(&25_i32.to_be_bytes()); // text oid
            body.extend_from_slice(&(-1_i16).to_be_bytes()); // typlen
            body.extend_from_slice(&(-1_i32).to_be_bytes()); // typmod
            body.extend_from_slice(&0_i16.to_be_bytes()); // text format
        }
        write_pg_frame(b'T', &body)
    }

    fn data_row(values: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(values.len() as i16).to_be_bytes());
        for val in values {
            body.extend_from_slice(&(val.len() as i32).to_be_bytes());
            body.extend_from_slice(val.as_bytes());
        }
        write_pg_frame(b'D', &body)
    }

    fn command_complete(tag: &str) -> Vec<u8> {
        let mut body = tag.as_bytes().to_vec();
        body.push(0);
        write_pg_frame(b'C', &body)
    }

    fn ready_for_query() -> Vec<u8> {
        write_pg_frame(b'Z', b"I")
    }

    #[tokio::test]
    async fn live_tcp_mock_pgbouncer_reads_simple_query_show_pools_twice_and_show_databases(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let captured_startup: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_queries: Arc<Mutex<Vec<(u8, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let startup_clone = Arc::clone(&captured_startup);
        let queries_clone = Arc::clone(&captured_queries);

        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            // Read StartupMessage (4-byte len + 4-byte protocol version + key\0val\0...\0)
            let mut len_buf = [0u8; 4];
            if stream.read_exact(&mut len_buf).await.is_err() {
                return;
            }
            let total_len = u32::from_be_bytes(len_buf) as usize;
            let mut startup_body = vec![0u8; total_len.saturating_sub(4)];
            if stream.read_exact(&mut startup_body).await.is_err() {
                return;
            }
            let parts: Vec<&[u8]> = startup_body[4..].split(|&b| b == 0).collect();
            {
                let mut guard = startup_clone.lock().await;
                for pair in parts.chunks(2) {
                    if pair.len() == 2 && !pair[0].is_empty() {
                        guard.push((
                            String::from_utf8_lossy(pair[0]).to_string(),
                            String::from_utf8_lossy(pair[1]).to_string(),
                        ));
                    }
                }
            }
            // AuthenticationOk + ReadyForQuery
            let _ = stream
                .write_all(&write_pg_frame(b'R', &0_i32.to_be_bytes()))
                .await;
            let _ = stream.write_all(&ready_for_query()).await;
            let _ = stream.flush().await;

            let mut show_pools_calls = 0usize;
            loop {
                let mut hdr = [0u8; 5];
                if stream.read_exact(&mut hdr).await.is_err() {
                    break;
                }
                let tag = hdr[0];
                let msg_len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
                let mut payload = vec![0u8; msg_len.saturating_sub(4)];
                if stream.read_exact(&mut payload).await.is_err() {
                    break;
                }
                if tag == b'X' {
                    break;
                }
                let sql = String::from_utf8_lossy(payload.strip_suffix(&[0]).unwrap_or(&payload))
                    .to_string();
                queries_clone.lock().await.push((tag, sql.clone()));

                if tag == b'Q' && sql == "SHOW POOLS" {
                    show_pools_calls += 1;
                    let cols = [
                        "database",
                        "user",
                        "cl_active",
                        "cl_waiting",
                        "sv_active",
                        "sv_idle",
                        "sv_used",
                        "sv_tested",
                        "sv_login",
                        "maxwait",
                        "maxwait_us",
                    ];
                    let _ = stream.write_all(&row_description(&cols)).await;
                    let _ = stream
                        .write_all(&data_row(&[
                            "pgbouncer",
                            "pgbouncer",
                            "1",
                            "99",
                            "0",
                            "0",
                            "0",
                            "0",
                            "0",
                            "99",
                            "0",
                        ]))
                        .await;
                    if show_pools_calls == 1 {
                        let _ = stream
                            .write_all(&data_row(&[
                                "oneuptimedb",
                                "oneuptime",
                                "10",
                                "3",
                                "15",
                                "5",
                                "0",
                                "0",
                                "0",
                                "1",
                                "250000",
                            ]))
                            .await;
                    } else {
                        let _ = stream
                            .write_all(&data_row(&[
                                "oneuptimedb",
                                "oneuptime",
                                "10",
                                "5",
                                "18",
                                "2",
                                "0",
                                "0",
                                "0",
                                "2",
                                "500000",
                            ]))
                            .await;
                    }
                    let _ = stream.write_all(&command_complete("SHOW")).await;
                    let _ = stream.write_all(&ready_for_query()).await;
                    let _ = stream.flush().await;
                } else if tag == b'Q' && sql == "SHOW DATABASES" {
                    let cols = ["name", "pool_size", "max_connections"];
                    let _ = stream.write_all(&row_description(&cols)).await;
                    let _ = stream
                        .write_all(&data_row(&["oneuptimedb", "40", "25"]))
                        .await;
                    let _ = stream.write_all(&command_complete("SHOW")).await;
                    let _ = stream.write_all(&ready_for_query()).await;
                    let _ = stream.flush().await;
                } else {
                    break;
                }
            }
        });

        let base = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(addr.port())
            .username("oneuptime")
            .database("oneuptimedb")
            .ssl_mode(PgSslMode::Disable)
            .options([("lock_timeout", "3000ms"), ("jit", "off")]);

        let reading = read_pgbouncer_pools_with_options(
            &base,
            "oneuptimedb",
            "oneuptime",
            Duration::from_millis(5),
            Duration::from_secs(5),
        )
        .await;

        server.await?;

        let reading = reading.ok_or("expected PgBouncerReading from mock server")?;
        assert_eq!(reading.clients_waiting, vec![3.0, 5.0]);
        assert!((reading.max_wait_ms - 2_500.0).abs() < 1e-6);
        assert_eq!(reading.server_connections, Some(20.0));
        assert_eq!(reading.pool_size, Some(25.0));

        // Verify startup params targeted the `pgbouncer` console database, set
        // `application_name`, and stripped PostgreSQL-only session `options`.
        let startup = captured_startup.lock().await;
        assert!(startup
            .iter()
            .any(|(k, v)| k == "database" && v == PGBOUNCER_CONSOLE_DATABASE));
        assert!(startup
            .iter()
            .any(|(k, v)| k == "application_name" && v == PGBOUNCER_READ_APPLICATION_NAME));
        assert!(!startup.iter().any(|(k, _)| k == "options"));

        // Verify ONLY Simple Query (`b'Q'`) messages were sent.
        let queries = captured_queries.lock().await;
        assert_eq!(
            *queries,
            vec![
                (b'Q', "SHOW POOLS".to_string()),
                (b'Q', "SHOW POOLS".to_string()),
                (b'Q', "SHOW DATABASES".to_string()),
            ]
        );
        Ok(())
    }
}
