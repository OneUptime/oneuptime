//! A PostgreSQL or MySQL catalog, read with the fixed statements of [`crate::statements`]:
//! the one reading OneUptime's workers and a Database Agent share (Node's `PostgresCatalog` and
//! `MySqlCatalog` of `TableHealthCollector.ts`, and `readPostgresCatalog`, `readMySqlCatalog`,
//! `readViewLineage` and `isBusy` of the agent's `DataObservabilityReader.ts`).
//!
//! Only a database that cannot be reached, or a catalog that cannot be listed, fails the read:
//! a statistic the login may not read is left out with a warning.

use crate::js::utf16_prefix;
use crate::rows::Cell;
use crate::rows::{
    read_column_row, read_count, read_mysql_counter_rows, read_mysql_table_rows,
    read_postgres_table_rows, read_view_lineage, ColumnRow, Counters, RawTable,
};
use crate::session::{Param, ReadOnlySession, SessionError};
use crate::statements::{
    mysql_columns_sql, mysql_counters_sql, mysql_tables_sql, mysql_view_lineage_sql,
    postgres_columns_sql, postgres_tables_sql, postgres_view_lineage_sql_default,
    MYSQL_MAX_CONNECTIONS_SQL, MYSQL_THREADS_RUNNING_SQL, MYSQL_UPTIME_SQL, POSTGRES_BUSY_SQL,
    POSTGRES_RECOVERY_SQL, POSTGRES_STATS_RESET_SQL,
};
use crate::work::{
    DatabaseAgentEngine, DatabaseAgentLineageEdge, DATABASE_AGENT_MAX_LINEAGE_EDGES,
};
use std::collections::HashMap;

/// A catalog read, before its tables and columns are put together.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogRead {
    /// The tables.
    pub tables: Vec<RawTable>,
    /// Every column of them.
    pub columns: Vec<ColumnRow>,
    /// What was left out.
    pub warnings: Vec<String>,
    /// How long the engine's counters have counted for.
    pub seconds_since_stats_reset: Option<u64>,
}

/// The first 200 characters of an error, as a warning names it.
fn describe(error: &SessionError) -> String {
    utf16_prefix(&error.0, 200).to_string()
}

fn limit(value: usize) -> Param {
    Param::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

/// A PostgreSQL catalog: its relations with their sizes (without them when sizing fails),
/// whether it is a replica (whose counters are the primary's), how long its counters have
/// counted, and its columns. `replica_warning` is what a replica is said to be.
pub async fn read_postgres_catalog(
    session: &mut ReadOnlySession,
    max_tables: usize,
    max_columns: usize,
    replica_warning: &str,
) -> Result<CatalogRead, SessionError> {
    let mut warnings = Vec::new();
    let table_rows = match session
        .rows(&postgres_tables_sql(true), &[limit(max_tables)])
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            // Sizing every relation is the costly part; without it the rest still says plenty.
            warnings.push(format!("Table sizes were left out: {}", describe(&error)));
            session
                .rows(&postgres_tables_sql(false), &[limit(max_tables)])
                .await?
        }
    };
    let recovery = session.rows(POSTGRES_RECOVERY_SQL, &[]).await?;
    let is_replica = recovery
        .first()
        .is_some_and(|row| *row.get("in_recovery") == Cell::Bool(true));
    if is_replica {
        warnings.push(replica_warning.to_string());
    }
    let seconds_since_stats_reset = match session.rows(POSTGRES_STATS_RESET_SQL, &[]).await {
        Ok(rows) => rows.first().and_then(|row| read_count(row.get("seconds"))),
        Err(error) => {
            warnings.push(format!(
                "How long the read counters have counted for was left out: {}",
                describe(&error)
            ));
            None
        }
    };
    let column_rows = session
        .rows(&postgres_columns_sql(), &[limit(max_columns)])
        .await?;
    Ok(CatalogRead {
        tables: read_postgres_table_rows(&table_rows, is_replica),
        columns: column_rows.iter().filter_map(read_column_row).collect(),
        warnings,
        seconds_since_stats_reset,
    })
}

/// A MySQL or MariaDB catalog: its tables, the counters `performance_schema` keeps for them
/// where the login may read it, how long the server has been up, and its columns.
pub async fn read_mysql_catalog(
    session: &mut ReadOnlySession,
    max_tables: usize,
    max_columns: usize,
) -> Result<CatalogRead, SessionError> {
    let mut warnings = Vec::new();
    let table_rows = session
        .rows(&mysql_tables_sql(), &[limit(max_tables)])
        .await?;
    let mut counters: HashMap<String, Counters> = HashMap::new();
    let mut seconds_since_stats_reset = None;
    // The counters read are kept when the server's uptime cannot be read after them.
    let counted = async {
        counters = read_mysql_counter_rows(&session.rows(&mysql_counters_sql(), &[]).await?);
        // performance_schema counts since the server started.
        let uptime = session.rows(MYSQL_UPTIME_SQL, &[]).await?;
        seconds_since_stats_reset = uptime
            .first()
            .and_then(|row| read_count(row.get("seconds")));
        Ok::<_, SessionError>(())
    }
    .await;
    if let Err(error) = counted {
        warnings.push(format!(
            "Write counters were left out (performance_schema could not be read): {}",
            describe(&error)
        ));
    }
    let column_rows = session
        .rows(&mysql_columns_sql(), &[limit(max_columns)])
        .await?;
    Ok(CatalogRead {
        tables: read_mysql_table_rows(&table_rows, &counters),
        columns: column_rows.iter().filter_map(read_column_row).collect(),
        warnings,
        seconds_since_stats_reset,
    })
}

/// Which views read which tables.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewLineage {
    /// The edges.
    pub edges: Vec<DatabaseAgentLineageEdge>,
    /// Whether every view's definition was read.
    pub is_complete: bool,
    /// Why it was left out, when it was.
    pub warning: Option<String>,
}

/// Which views read which tables, as the engine records it - an engine version that keeps
/// none (MariaDB) has none, with no warning.
pub async fn read_view_lineage_of(session: &mut ReadOnlySession) -> ViewLineage {
    let engine = session.engine();
    let sql = match engine {
        DatabaseAgentEngine::Postgresql => postgres_view_lineage_sql_default(),
        DatabaseAgentEngine::Mysql => mysql_view_lineage_sql(),
    };
    match session
        .rows(&sql, &[limit(DATABASE_AGENT_MAX_LINEAGE_EDGES)])
        .await
    {
        Ok(rows) => ViewLineage {
            edges: read_view_lineage(&rows),
            is_complete: rows.len() < DATABASE_AGENT_MAX_LINEAGE_EDGES,
            warning: None,
        },
        Err(error) => ViewLineage {
            edges: Vec::new(),
            is_complete: false,
            warning: if engine == DatabaseAgentEngine::Mysql
                && error.0.to_uppercase().contains("VIEW_TABLE_USAGE")
            {
                None
            } else {
                Some(format!(
                    "The lineage of views was left out (their definitions could not be read): {}",
                    describe(&error)
                ))
            },
        },
    }
}

/// The share of its connections at work that makes a database busy.
const BUSY_SHARE_OF_CONNECTIONS: f64 = 0.5;

/// `isBusyAtShare`.
pub fn is_busy_at_share(active: &Cell, limit: &Cell) -> bool {
    match (read_count(active), read_count(limit)) {
        (Some(active), Some(limit)) if limit > 0 => {
            active as f64 / limit as f64 >= BUSY_SHARE_OF_CONNECTIONS
        }
        _ => false,
    }
}

/// How loaded the database looks: half of its connections at work. A login that may not see
/// how busy the database is has nothing to wait for.
pub async fn is_busy(session: &mut ReadOnlySession) -> bool {
    match session.engine() {
        DatabaseAgentEngine::Postgresql => match session.rows(POSTGRES_BUSY_SQL, &[]).await {
            Ok(rows) => rows
                .first()
                .is_some_and(|row| is_busy_at_share(row.get("active"), row.get("max_connections"))),
            Err(_) => false,
        },
        DatabaseAgentEngine::Mysql => {
            let Ok(running) = session.rows(MYSQL_THREADS_RUNNING_SQL, &[]).await else {
                return false;
            };
            let Ok(limit) = session.rows(MYSQL_MAX_CONNECTIONS_SQL, &[]).await else {
                return false;
            };
            let active = running
                .first()
                .map_or(&Cell::Null, |row| match row.get("Value") {
                    Cell::Null => row.get("value"),
                    cell => cell,
                });
            limit
                .first()
                .is_some_and(|row| is_busy_at_share(active, row.get("max_connections")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fake_mysql::{spawn, FakeCol, FakeReply, FakeVal};
    use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn half_the_connections_at_work_is_busy() {
        assert!(is_busy_at_share(&Cell::Int(50), &Cell::Int(100)));
        assert!(!is_busy_at_share(&Cell::Int(49), &Cell::Int(100)));
        assert!(!is_busy_at_share(&Cell::Int(5), &Cell::Int(0)));
        assert!(is_busy_at_share(
            &Cell::Text("8".to_string()),
            &Cell::Decimal("10".to_string())
        ));
        assert!(!is_busy_at_share(&Cell::Null, &Cell::Int(10)));
    }

    #[tokio::test]
    async fn mysql_catalog_lineage_and_busy_cover_success_and_degraded_paths() -> TestResult {
        let perf_denied = Arc::new(AtomicBool::new(false));
        let mariadb_lineage = Arc::new(AtomicBool::new(false));
        let generic_lineage_err = Arc::new(AtomicBool::new(false));
        let lowercase_busy = Arc::new(AtomicBool::new(false));
        let busy_err = Arc::new(AtomicBool::new(false));
        let max_conn_err = Arc::new(AtomicBool::new(false));

        let p_flag = Arc::clone(&perf_denied);
        let m_flag = Arc::clone(&mariadb_lineage);
        let g_flag = Arc::clone(&generic_lineage_err);
        let l_flag = Arc::clone(&lowercase_busy);
        let b_flag = Arc::clone(&busy_err);
        let mc_flag = Arc::clone(&max_conn_err);

        let port = spawn(move |sql| {
            if sql.contains("information_schema.TABLES") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("table_type"),
                        FakeCol::text("estimated_rows"),
                        FakeCol::text("size_bytes"),
                        FakeCol::text("seconds_since_change"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                        FakeVal::Text(b"BASE TABLE".to_vec()),
                        FakeVal::Text(b"42".to_vec()),
                        FakeVal::Text(b"4096".to_vec()),
                        FakeVal::Text(b"15".to_vec()),
                    ]],
                };
            }
            if sql.contains("performance_schema.table_io_waits_summary_by_table") {
                if p_flag.load(Ordering::SeqCst) {
                    return FakeReply::Err(
                        1142,
                        "SELECT command denied on performance_schema".to_string(),
                    );
                }
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("write_count"),
                        FakeCol::text("read_count"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                        FakeVal::Text(b"7".to_vec()),
                        FakeVal::Text(b"19".to_vec()),
                    ]],
                };
            }
            if sql.contains("performance_schema.global_status") {
                return FakeReply::Rows {
                    cols: vec![FakeCol::text("seconds")],
                    rows: vec![vec![FakeVal::Text(b"3600".to_vec())]],
                };
            }
            if sql.contains("information_schema.COLUMNS") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("column_name"),
                        FakeCol::text("data_type"),
                        FakeCol::text("is_nullable"),
                        FakeCol::text("ordinal_position"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                        FakeVal::Text(b"id".to_vec()),
                        FakeVal::Text(b"bigint".to_vec()),
                        FakeVal::Text(b"NO".to_vec()),
                        FakeVal::Text(b"1".to_vec()),
                    ]],
                };
            }
            if sql.contains("VIEW_TABLE_USAGE") {
                if m_flag.load(Ordering::SeqCst) {
                    return FakeReply::Err(
                        1109,
                        "Unknown table 'VIEW_TABLE_USAGE' in information_schema".to_string(),
                    );
                }
                if g_flag.load(Ordering::SeqCst) {
                    return FakeReply::Err(1142, "permission denied reading views".to_string());
                }
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("downstream_schema"),
                        FakeCol::text("downstream_table"),
                        FakeCol::text("upstream_schema"),
                        FakeCol::text("upstream_table"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders_v".to_vec()),
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                    ]],
                };
            }
            if sql.contains("Threads_running") {
                if b_flag.load(Ordering::SeqCst) {
                    return FakeReply::Err(1227, "access denied".to_string());
                }
                let col_name = if l_flag.load(Ordering::SeqCst) {
                    "value"
                } else {
                    "Value"
                };
                return FakeReply::Rows {
                    cols: vec![FakeCol::text(col_name)],
                    rows: vec![vec![FakeVal::Text(b"60".to_vec())]],
                };
            }
            if sql.contains("@@max_connections") {
                if b_flag.load(Ordering::SeqCst) || mc_flag.load(Ordering::SeqCst) {
                    return FakeReply::Err(1227, "access denied".to_string());
                }
                return FakeReply::Rows {
                    cols: vec![FakeCol::text("max_connections")],
                    rows: vec![vec![FakeVal::Text(b"100".to_vec())]],
                };
            }
            FakeReply::Ok
        })
        .await?;

        let opts = MySqlConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("root")
            .password("")
            .ssl_mode(MySqlSslMode::Disabled);
        let mut session = ReadOnlySession::open_mysql(opts, None, SessionError::from).await?;

        let full = read_mysql_catalog(&mut session, 100, 1000).await?;
        assert_eq!(full.tables.len(), 1);
        assert_eq!(full.tables[0].write_count, Some(7));
        assert_eq!(full.seconds_since_stats_reset, Some(3600));
        assert!(full.warnings.is_empty());

        perf_denied.store(true, Ordering::SeqCst);
        let degraded = read_mysql_catalog(&mut session, 100, 1000).await?;
        assert_eq!(degraded.warnings.len(), 1);
        assert!(degraded.warnings[0].contains("performance_schema"));

        let lin = read_view_lineage_of(&mut session).await;
        assert_eq!(lin.edges.len(), 1);
        assert!(lin.is_complete);
        assert!(lin.warning.is_none());

        mariadb_lineage.store(true, Ordering::SeqCst);
        let maria = read_view_lineage_of(&mut session).await;
        assert!(maria.edges.is_empty());
        assert!(!maria.is_complete);
        assert!(maria.warning.is_none());

        mariadb_lineage.store(false, Ordering::SeqCst);
        generic_lineage_err.store(true, Ordering::SeqCst);
        let err_lin = read_view_lineage_of(&mut session).await;
        assert!(err_lin.warning.is_some());

        assert!(is_busy(&mut session).await);
        lowercase_busy.store(true, Ordering::SeqCst);
        assert!(is_busy(&mut session).await);
        max_conn_err.store(true, Ordering::SeqCst);
        assert!(!is_busy(&mut session).await);
        max_conn_err.store(false, Ordering::SeqCst);
        busy_err.store(true, Ordering::SeqCst);
        assert!(!is_busy(&mut session).await);

        session.close().await;
        Ok(())
    }
}
