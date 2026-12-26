//! Amazon Redshift collector over the PostgreSQL wire protocol (`sqlx::postgres`, Node's
//! `RedshiftCatalog` in `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Reads `svv_tables`, `svv_table_info` (with graceful fallback when `SYSLOG ACCESS UNRESTRICTED`
//! is missing), `stl_insert`/`stl_delete`/`stl_scan` last write & read times, `svv_columns`, PG
//! view lineage, and `stl_insert`/`stl_scan` query-history lineage. Every statement runs inside
//! `BEGIN READ ONLY` with `statement_timeout`, and TCP dialing is pinned to [`ApprovedHosts`]
//! via `PgConnectOptions::hostaddr` so TLS hostname verification stays intact.

use crate::data_observability::asset_facts::{asset_kind, data_table_key};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::{
    resolve_postgres_approved_addresses, verify_postgres_hosts_approved, ApprovedHosts,
};
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_column_row, read_count_cell, read_lineage_rows, read_lookback, read_text_cell,
    read_view_lineage, CatalogRead, CatalogSession, LineageRead, RawTable, APPLICATION_NAME,
    CONNECT_TIMEOUT, MAX_IDENTIFIER_LENGTH, STATEMENT_TIMEOUT,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::lineage::QUERY_HISTORY_SOURCE;
use crate::data_observability::table_health::{
    TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_database_agent::connection_string::{postgres_error, postgres_options};
use ou_database_agent::rows::{Cell, Row};
use ou_database_agent::statements::REDSHIFT_BEGIN_IN_UTC;
use sqlx::postgres::{PgConnection, PgRow, PgValueFormat};
use sqlx::{AssertSqlSafe, Column, Connection, Executor, Row as SqlxRow, TypeInfo, ValueRef};
use std::collections::HashMap;
use std::time::Duration;

const REDSHIFT_SCHEMA_FILTER: &str =
    "NOT IN ('pg_catalog', 'information_schema', 'pg_internal', 'pg_automv', 'catalog_history')";

/// Maps a Redshift `table_type` string to a Data Asset kind (`readRedshiftKind`).
pub fn read_redshift_kind(cell: &Cell) -> Option<&'static str> {
    match cell.as_text()?.trim().to_uppercase().as_str() {
        "BASE TABLE" => Some(asset_kind::TABLE),
        "VIEW" => Some(asset_kind::VIEW),
        _ => None,
    }
}

/// Converts Redshift 1 MB blocks to bytes (`readRedshiftSize`).
pub fn read_redshift_size(cell: &Cell) -> Option<u64> {
    read_count_cell(cell).map(|blocks| blocks.saturating_mul(1024 * 1024))
}

/// Normalizes a `redshift://` scheme to `postgresql://`.
pub fn normalize_redshift_connection_string(connection_string: &str) -> String {
    let trimmed = connection_string.trim();
    if trimmed.len() >= 11 && trimmed[..11].eq_ignore_ascii_case("redshift://") {
        format!("postgresql://{}", &trimmed[11..])
    } else {
        trimmed.to_string()
    }
}

fn pg_view_lineage_sql(schema_filter: &str) -> String {
    format!(
        "SELECT DISTINCT vn.nspname AS downstream_schema, vc.relname AS downstream_table,
           sn.nspname AS upstream_schema, sc.relname AS upstream_table
         FROM pg_rewrite rw
         JOIN pg_class vc ON vc.oid = rw.ev_class AND vc.relkind IN ('v', 'm')
         JOIN pg_namespace vn ON vn.oid = vc.relnamespace
         JOIN pg_depend d ON d.objid = rw.oid AND d.deptype = 'n'
         JOIN pg_class sc ON sc.oid = d.refobjid AND sc.relkind IN ('r', 'p', 'v', 'm', 'f')
           AND sc.oid <> vc.oid
         JOIN pg_namespace sn ON sn.oid = sc.relnamespace
         WHERE vn.nspname {schema_filter}
           AND sn.nspname {schema_filter}
         ORDER BY downstream_schema, downstream_table, upstream_schema, upstream_table
         LIMIT $1"
    )
}

fn pg_cell(row: &PgRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let is_text = raw.format() == PgValueFormat::Text;
    let text = || raw.as_str().ok().map(str::to_string);
    let bytes = || raw.as_bytes().ok();
    match type_name {
        "BOOL" => row.try_get::<bool, _>(index).map_or(Cell::Null, Cell::Bool),
        "INT2" => row
            .try_get::<i16, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT4" => row
            .try_get::<i32, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT8" => row.try_get::<i64, _>(index).map_or(Cell::Null, Cell::Int),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(f64::from(v))),
        "FLOAT8" => row.try_get::<f64, _>(index).map_or(Cell::Null, Cell::Float),
        "NUMERIC" => if is_text {
            text()
        } else {
            bytes().and_then(ou_database_agent::session::pg_numeric_text)
        }
        .map_or(Cell::Null, Cell::Decimal),
        "TIMESTAMPTZ" => row
            .try_get::<DateTime<Utc>, _>(index)
            .map_or(Cell::Null, Cell::Time),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(index)
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        "DATE" => row
            .try_get::<NaiveDate, _>(index)
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        _ => match bytes() {
            Some(b) => match std::str::from_utf8(b) {
                Ok(t) => Cell::Text(t.to_string()),
                Err(_) => Cell::Bytes(b.to_vec()),
            },
            None => Cell::Null,
        },
    }
}

fn pg_row_to_row(row: &PgRow) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(idx, col)| {
                let name = col.name().to_string();
                let cell = pg_cell(row, idx, col.type_info().name());
                (name, cell)
            })
            .collect(),
    }
}

enum PgParam<'a> {
    Int(i64),
    Text(&'a str),
}

/// How long a statement is waited for. The database stops it a little earlier.
const STATEMENT_LIMIT: Duration = STATEMENT_TIMEOUT.saturating_add(Duration::from_secs(5));

const REDSHIFT_CONNECTION_CLOSED: &str =
    "The Redshift connection was closed after a previous statement timed out or failed.";

/// Amazon Redshift catalog session (`RedshiftCatalog`).
pub struct RedshiftCatalog {
    conn: Option<PgConnection>,
}

impl RedshiftCatalog {
    pub async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, EngineError> {
        verify_postgres_hosts_approved("redshift", connection_string, approved)
            .map_err(EngineError::plain)?;
        let normalized = normalize_redshift_connection_string(connection_string);
        let options = postgres_options(&normalized)
            .await
            .map_err(|e| EngineError::plain(e.to_string()))?
            .application_name(APPLICATION_NAME);
        let addresses =
            resolve_postgres_approved_addresses("redshift", connection_string, &options, approved)
                .map_err(EngineError::plain)?;

        let connecting = ou_postgres_relay::connect_at(&options, addresses);
        let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .map_err(|_| EngineError::plain("Connecting timed out."))?
            .map_err(|err| EngineError::plain(postgres_error(err).to_string()))?;
        let set_sql = format!("SET statement_timeout TO {}", STATEMENT_TIMEOUT.as_millis());
        if let Err(err) = conn.execute(sqlx::raw_sql(AssertSqlSafe(set_sql))).await {
            let _ = conn.close().await;
            return Err(EngineError::plain(err.to_string()));
        }
        Ok(Self { conn: Some(conn) })
    }

    /// The rows of a statement of OneUptime's own.
    async fn rows(&mut self, sql: &str, params: &[PgParam<'_>]) -> Result<Vec<Row>, EngineError> {
        self.rows_with_timeout(REDSHIFT_BEGIN_IN_UTC, sql, params, STATEMENT_LIMIT)
            .await
    }

    async fn rows_with_timeout(
        &mut self,
        begin: &'static str,
        sql: &str,
        params: &[PgParam<'_>],
        limit: Duration,
    ) -> Result<Vec<Row>, EngineError> {
        let Some(conn) = self.conn.as_mut() else {
            return Err(EngineError::plain(REDSHIFT_CONNECTION_CLOSED));
        };
        let fut = async {
            if let Err(err) = conn.execute(sqlx::raw_sql(begin)).await {
                let poisoned = !matches!(err, sqlx::Error::Database(_));
                return (Err(err), poisoned);
            }
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    PgParam::Int(v) => query.bind(*v),
                    PgParam::Text(v) => query.bind(*v),
                };
            }
            let result = query.fetch_all(&mut *conn).await;
            let rollback = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
            match (result, rollback) {
                (Ok(rows), Ok(_)) => (Ok(rows.iter().map(pg_row_to_row).collect()), false),
                (Ok(_), Err(rb_err)) => (Err(rb_err), true),
                (Err(err), Ok(_)) => {
                    let poisoned = !matches!(err, sqlx::Error::Database(_));
                    (Err(err), poisoned)
                }
                (Err(err), Err(_)) => (Err(err), true),
            }
        };
        match tokio::time::timeout(limit, fut).await {
            Ok((Ok(rows), false)) => Ok(rows),
            Ok((Ok(_), true)) => {
                self.conn = None;
                Err(EngineError::plain(REDSHIFT_CONNECTION_CLOSED))
            }
            Ok((Err(err), poisoned)) => {
                if poisoned {
                    self.conn = None;
                }
                Err(EngineError::plain(err.to_string()))
            }
            Err(_) => {
                self.conn = None;
                Err(EngineError::plain("Redshift statement timed out."))
            }
        }
    }

    fn tables_sql(with_info: bool) -> String {
        if with_info {
            format!(
                "SELECT t.table_schema, t.table_name, t.table_type,
                   i.estimated_visible_rows AS estimated_rows, i.size AS size_blocks
                 FROM svv_tables t
                 LEFT JOIN svv_table_info i ON i.\"schema\" = t.table_schema AND i.\"table\" = t.table_name
                 WHERE t.table_catalog = current_database()
                   AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
                   AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
                   AND t.table_type IN ('BASE TABLE', 'VIEW')
                 ORDER BY t.table_schema, t.table_name
                 LIMIT $1"
            )
        } else {
            format!(
                "SELECT t.table_schema, t.table_name, t.table_type,
                   NULL::bigint AS estimated_rows, NULL::bigint AS size_blocks
                 FROM svv_tables t
                 WHERE t.table_catalog = current_database()
                   AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
                   AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
                   AND t.table_type IN ('BASE TABLE', 'VIEW')
                 ORDER BY t.table_schema, t.table_name
                 LIMIT $1"
            )
        }
    }

    async fn last_times(&mut self, sql: &str) -> Option<HashMap<String, u64>> {
        let rows = self.rows(sql, &[]).await.ok()?;
        let mut times = HashMap::new();
        for row in &rows {
            if let Some(seconds) = read_count_cell(row.get("seconds")) {
                let schema = row.get("table_schema").as_text().unwrap_or_default();
                let name = row.get("table_name").as_text().unwrap_or_default();
                times.insert(data_table_key(&schema, &name), seconds);
            }
        }
        Some(times)
    }
}

#[async_trait]
impl CatalogSession for RedshiftCatalog {
    async fn read_lineage(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        let lookback = read_lookback(options);
        if lookback == 0 {
            return Ok(LineageRead::default());
        }
        let max_edges = MAX_LINEAGE_EDGES_PER_COLLECTION as i64;
        let view_sql = pg_view_lineage_sql(REDSHIFT_SCHEMA_FILTER);
        let mut views =
            read_view_lineage(|| async { self.rows(&view_sql, &[PgParam::Int(max_edges)]).await })
                .await;

        let history_sql = format!(
            "SELECT sn.nspname AS upstream_schema, sc.relname AS upstream_table,
               dn.nspname AS downstream_schema, dc.relname AS downstream_table,
               DATEDIFF(second, MAX(w.endtime), GETDATE()) AS seconds_since_seen,
               MAX(TRIM(u.usename)) AS seen_by
             FROM (SELECT query, tbl, MAX(endtime) AS endtime FROM stl_insert
               WHERE endtime > DATEADD(second, -{lookback}, GETDATE())
               GROUP BY query, tbl) w
             JOIN (SELECT DISTINCT query, tbl, userid FROM stl_scan
               WHERE type = 2 AND userid > 1
                 AND endtime > DATEADD(second, -{lookback}, GETDATE())) r
               ON r.query = w.query AND r.tbl <> w.tbl
             JOIN pg_class dc ON dc.oid = w.tbl
             JOIN pg_namespace dn ON dn.oid = dc.relnamespace
             JOIN pg_class sc ON sc.oid = r.tbl
             JOIN pg_namespace sn ON sn.oid = sc.relnamespace
             LEFT JOIN pg_user u ON u.usesysid = r.userid
             WHERE dn.nspname {REDSHIFT_SCHEMA_FILTER}
               AND sn.nspname {REDSHIFT_SCHEMA_FILTER}
               AND dn.nspname NOT LIKE 'pg\\_%'
               AND sn.nspname NOT LIKE 'pg\\_%'
             GROUP BY sn.nspname, sc.relname, dn.nspname, dc.relname
             ORDER BY seconds_since_seen
             LIMIT $1"
        );

        match self.rows(&history_sql, &[PgParam::Int(max_edges)]).await {
            Ok(rows) => {
                views
                    .edges
                    .extend(read_lineage_rows(&rows, QUERY_HISTORY_SOURCE));
            }
            Err(err) => {
                views.warnings.push(format!(
                    "Lineage from the query log was left out (stl_insert and stl_scan need SYSLOG ACCESS UNRESTRICTED): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }
        Ok(views)
    }

    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let max_tables = options.max_tables as i64;
        let max_columns = options.max_columns as i64;

        let table_rows = match self
            .rows(&Self::tables_sql(true), &[PgParam::Int(max_tables)])
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                warnings.push(format!(
                    "Row counts and sizes were left out (svv_table_info needs SYSLOG ACCESS UNRESTRICTED): {}",
                    clamp_utf16(&err.message, 200)
                ));
                self.rows(&Self::tables_sql(false), &[PgParam::Int(max_tables)])
                    .await?
            }
        };

        let writes = self
            .last_times(
                "SELECT n.nspname AS table_schema, c.relname AS table_name,
                   DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
                 FROM (SELECT tbl, endtime FROM stl_insert UNION ALL SELECT tbl, endtime FROM stl_delete) s
                 JOIN pg_class c ON c.oid = s.tbl
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 GROUP BY n.nspname, c.relname",
            )
            .await;
        let reads = self
            .last_times(
                "SELECT n.nspname AS table_schema, c.relname AS table_name,
                   DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
                 FROM stl_scan s
                 JOIN pg_class c ON c.oid = s.tbl
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE s.userid > 1
                 GROUP BY n.nspname, c.relname",
            )
            .await;

        if writes.is_none() || reads.is_none() {
            warnings.push(
                "Last writes and reads were left out: the stl views need SYSLOG ACCESS UNRESTRICTED."
                    .to_string(),
            );
        }

        let mut tables = Vec::new();
        for row in &table_rows {
            let Some(kind) = read_redshift_kind(row.get("table_type")) else {
                continue;
            };
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                continue;
            }
            let is_table = kind == asset_kind::TABLE;
            let key = data_table_key(&schema, &name);
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: if is_table {
                    read_count_cell(row.get("estimated_rows"))
                } else {
                    None
                },
                size_in_bytes: if is_table {
                    read_redshift_size(row.get("size_blocks"))
                } else {
                    None
                },
                write_count: None,
                seconds_since_change: writes.as_ref().and_then(|m| m.get(&key).copied()),
                read_count: None,
                seconds_since_read: reads.as_ref().and_then(|m| m.get(&key).copied()),
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let col_sql = format!(
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, ordinal_position
             FROM svv_columns
             WHERE table_catalog = current_database()
               AND table_schema {REDSHIFT_SCHEMA_FILTER}
             ORDER BY table_schema, table_name, ordinal_position
             LIMIT $1"
        );
        let column_rows = self.rows(&col_sql, &[PgParam::Int(max_columns)]).await?;
        let columns = column_rows.iter().filter_map(read_column_row).collect();

        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            seconds_since_stats_reset: None,
            ..CatalogRead::default()
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let bound: Vec<PgParam<'_>> = params.iter().map(|s| PgParam::Text(s.as_str())).collect();
        // A person's query counts hours and days as the database's own client does with this login.
        self.rows_with_timeout("BEGIN READ ONLY", sql, &bound, STATEMENT_LIMIT)
            .await
    }

    async fn close(mut self: Box<Self>) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.close().await;
        }
    }
}

impl std::fmt::Debug for RedshiftCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedshiftCatalog").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::{or_skip, CancelledOrders};

    #[test]
    fn normalizes_redshift_scheme_and_converts_blocks_to_bytes() {
        assert_eq!(
            normalize_redshift_connection_string("REDSHIFT://user:pw@cluster.example.com:5439/dev"),
            "postgresql://user:pw@cluster.example.com:5439/dev"
        );
        assert_eq!(
            read_redshift_kind(&Cell::Text("BASE TABLE".to_string())),
            Some(asset_kind::TABLE)
        );
        assert_eq!(
            read_redshift_kind(&Cell::Text("VIEW".to_string())),
            Some(asset_kind::VIEW)
        );
        assert_eq!(read_redshift_size(&Cell::Int(4)), Some(4 * 1024 * 1024));
    }

    #[tokio::test]
    async fn redshift_open_refuses_file_params_and_unapproved_hostaddr() {
        let mut approved = ApprovedHosts::default();
        approved.approve(
            "cluster.example.com",
            vec![std::net::IpAddr::from([198, 51, 100, 1])],
        );

        let file_err = RedshiftCatalog::open(
            "host=cluster.example.com sslrootcert=/etc/passwd dbname=dev",
            &approved,
        )
        .await
        .err()
        .map(EngineError::into_message)
        .unwrap_or_default();
        assert!(
            file_err.contains("sslrootcert"),
            "expected file-param refusal, got: {file_err}"
        );

        for payload in [
            "host=cluster.example.com hostaddr=169.254.169.254 dbname=dev",
            "redshift://u:p@cluster.example.com:5439/dev?hostaddr=169.254.169.254",
        ] {
            let hostaddr_err = RedshiftCatalog::open(payload, &approved)
                .await
                .err()
                .map(EngineError::into_message)
                .unwrap_or_default();
            assert_eq!(
                hostaddr_err, "Database host 169.254.169.254 could not be reached.",
                "{payload}"
            );
        }
    }

    /// The driver keeps each type a server describes inside the one made of it, and lets go of
    /// them a step of the stack for each. This many would end the server.
    #[test]
    fn a_redshift_server_that_describes_types_without_end_is_an_error() -> std::io::Result<()> {
        let refused = ou_testkit::block_on_a_server_thread(|| async {
            let port = ou_postgres_relay::testing::serve(100_000, None).await?;
            let mut approved = ApprovedHosts::default();
            approved.approve("127.0.0.1", vec![std::net::IpAddr::from([127, 0, 0, 1])]);
            let server = format!("redshift://reader:secret@127.0.0.1:{port}/dev?sslmode=disable");
            let opened = RedshiftCatalog::open(&server, &approved).await;
            let mut catalog =
                opened.map_err(|error| std::io::Error::other(error.into_message()))?;
            let refused = catalog.rows("SELECT price FROM orders", &[]).await.err();
            Ok::<_, std::io::Error>(refused.map(EngineError::into_message))
        })??;
        let refused = refused.unwrap_or_default();
        assert!(refused.contains("more than 100 levels deep"), "{refused}");
        Ok(())
    }

    /// The times of Redshift's log are in UTC, and what asks how long ago they were has to be as
    /// well, whatever time zone the login has.
    #[tokio::test]
    async fn the_log_is_read_in_utc_and_a_check_in_the_time_zone_of_its_login(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let orders = or_skip!(CancelledOrders::create().await?);
        let addresses = orders.url().socket_addrs(|| None)?;
        let mut approved = ApprovedHosts::default();
        approved.approve(
            orders.url().host_str().ok_or("no host")?,
            addresses.iter().map(|address| address.ip()).collect(),
        );
        let opened = RedshiftCatalog::open(orders.url().as_str(), &approved).await;
        let mut catalog = opened.map_err(EngineError::into_message)?;
        let zone = "SELECT current_setting('TimeZone') AS zone";
        let own = catalog.rows(zone, &[]).await;
        let own = own.map_err(EngineError::into_message)?;
        assert_eq!(own[0].get("zone"), &Cell::Text("UTC".to_string()));
        let of_a_check = catalog.read_aggregate(zone, &[], None).await;
        let of_a_check = of_a_check.map_err(EngineError::into_message)?;
        let expected = CancelledOrders::TIME_ZONE.to_string();
        assert_eq!(of_a_check[0].get("zone"), &Cell::Text(expected));
        Box::new(catalog).close().await;
        Ok(())
    }

    #[tokio::test]
    async fn redshift_rows_uses_rollback_recovers_from_sql_error_and_drops_conn_on_timeout() {
        let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
            return;
        };
        let Ok(parsed) = url::Url::parse(&pg_url) else {
            return;
        };
        let Some(host) = parsed.host_str() else {
            return;
        };
        let Ok(ip) = host.parse::<std::net::IpAddr>() else {
            return;
        };
        let mut approved = ApprovedHosts::default();
        approved.approve(host, vec![ip]);

        let opened = RedshiftCatalog::open(&pg_url, &approved).await;
        assert!(opened.is_ok(), "failed to open PG as Redshift: {opened:?}");
        let Ok(mut catalog) = opened else {
            return;
        };

        // 1. Read-only query succeeds and ends via ROLLBACK (never COMMIT).
        let ok_rows = catalog
            .rows("SELECT current_setting('transaction_read_only') AS ro", &[])
            .await;
        assert!(ok_rows.is_ok(), "{ok_rows:?}");
        if let Ok(rows) = ok_rows {
            assert_eq!(rows[0].get("ro").as_text().as_deref(), Some("on"));
        }

        // 2. Clean database error rolls back cleanly and keeps the connection usable.
        let sql_err = catalog
            .rows("SELECT * FROM oneuptime_nonexistent_table_for_test", &[])
            .await;
        assert!(sql_err.is_err());
        assert!(catalog.conn.is_some());
        let after_err = catalog.rows("SELECT 1 AS ok", &[]).await;
        assert!(after_err.is_ok(), "{after_err:?}");

        // 3. Statement timeout drops the poisoned connection; subsequent calls fail fast.
        let timed_out = catalog
            .rows_with_timeout(
                REDSHIFT_BEGIN_IN_UTC,
                "SELECT pg_sleep(5)",
                &[],
                Duration::from_millis(100),
            )
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(timed_out.as_deref(), Some("Redshift statement timed out."));
        assert!(catalog.conn.is_none());

        let after_timeout = catalog
            .rows("SELECT 1", &[])
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(after_timeout.as_deref(), Some(REDSHIFT_CONNECTION_CLOSED));

        // 4. Open a second live PG session to exercise every pg_cell type, read_aggregate,
        //    read_lineage (both lookback=0 and lookback>0), tables_sql, Debug, and close().
        assert!(RedshiftCatalog::tables_sql(true).contains("svv_table_info"));
        assert!(!RedshiftCatalog::tables_sql(false).contains("svv_table_info"));
        assert_eq!(read_redshift_kind(&Cell::Text("OTHER".into())), None);
        assert_eq!(
            normalize_redshift_connection_string("postgresql://u:p@h/d"),
            "postgresql://u:p@h/d"
        );
        if let Ok(mut cat2) = RedshiftCatalog::open(&pg_url, &approved).await {
            assert!(format!("{cat2:?}").contains("RedshiftCatalog"));
            let typed = cat2
                .read_aggregate(
                    "SELECT true AS b, 2::int2 AS i2, 4::int4 AS i4, 8::int8 AS i8, \
                     1.5::float4 AS f4, 2.5::float8 AS f8, 12.34::numeric AS num, \
                     '2026-01-01T00:00:00Z'::timestamptz AS tz, '2026-01-01 00:00:00'::timestamp AS ts, \
                     '2026-01-01'::date AS dt, $1::text AS txt, E'\\\\xfffe'::bytea AS bin, \
                     NULL::text AS nil",
                    &["hello".to_string()],
                    None,
                )
                .await;
            assert!(typed.is_ok(), "{typed:?}");
            if let Ok(rows) = typed {
                assert_eq!(rows.len(), 1);
                let row = &rows[0];
                assert_eq!(row.get("b"), &Cell::Bool(true));
                assert_eq!(row.get("i2"), &Cell::Int(2));
                assert_eq!(row.get("i4"), &Cell::Int(4));
                assert_eq!(row.get("i8"), &Cell::Int(8));
                assert_eq!(row.get("f4"), &Cell::Float(1.5));
                assert_eq!(row.get("f8"), &Cell::Float(2.5));
                assert_eq!(row.get("num"), &Cell::Decimal("12.34".into()));
                assert!(matches!(row.get("tz"), Cell::Time(_)));
                assert!(matches!(row.get("ts"), Cell::Time(_)));
                assert!(matches!(row.get("dt"), Cell::Time(_)));
                assert_eq!(row.get("txt"), &Cell::Text("hello".into()));
                assert_eq!(row.get("bin"), &Cell::Bytes(vec![0xff, 0xfe]));
                assert_eq!(row.get("nil"), &Cell::Null);
            }

            let mut opts = TableHealthCollectOptions::new();
            opts.query_history_lookback_in_seconds = 0;
            let lin0 = cat2.read_lineage(&opts).await;
            assert!(lin0.is_ok(), "{lin0:?}");
            opts.query_history_lookback_in_seconds = 3600;
            // On stock PG, pg_rewrite succeeds and stl_insert fails -> graceful warning!
            let lin_hist = cat2.read_lineage(&opts).await;
            assert!(lin_hist.is_ok(), "{lin_hist:?}");
            if let Ok(lin) = lin_hist {
                assert!(!lin.warnings.is_empty());
            }
            // read() fails on svv_tables (not on PG), returning an error cleanly without poisoning.
            assert!(cat2.read(&opts).await.is_err());
            Box::new(cat2).close().await;
        }
    }
}
