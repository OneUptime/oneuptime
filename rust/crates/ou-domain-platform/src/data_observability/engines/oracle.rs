//! Oracle Database collector over the pure-Rust thin `oracledb` driver (Node's
//! `OracleConnection.ts` and `OracleCatalog` in `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Because `oracledb` is synchronous, each open [`OracleCatalog`] owns a dedicated blocking worker
//! task communicating over a bounded Tokio `mpsc` channel, reusing a single `oracledb::Connection`
//! across every statement of the collection. Every query runs inside `SET TRANSACTION READ ONLY`
//! followed by `rollback()`, bounded by `set_call_timeout(Some(STATEMENT_TIMEOUT))`.

use crate::data_observability::asset_facts::{asset_kind, data_table_key};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_column_row, read_count_cell, read_text_cell, read_view_lineage, CatalogRead,
    CatalogSession, LineageRead, RawTable, CONNECT_TIMEOUT, MAX_IDENTIFIER_LENGTH,
    STATEMENT_TIMEOUT,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{
    TableHealthCollectOptions, MAX_COLUMNS_PER_COLLECTION, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use chrono::NaiveDate;
use oracledb::{
    Config as OracleConfig, Connection as OracleConnection, OracleTimestamp, ToDbValue,
};
use ou_database_agent::rows::{Cell, Row};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use tokio::sync::{mpsc, oneshot};

/// Parsed Oracle connection attributes (`OracleConnectAttributes`).
#[derive(Clone, PartialEq, Eq)]
pub struct OracleConnectAttributes {
    pub user: String,
    pub password: String,
    pub connect_string: String,
}

impl std::fmt::Debug for OracleConnectAttributes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OracleConnectAttributes")
            .field("user", &self.user)
            .field("connect_string", &self.connect_string)
            .finish_non_exhaustive()
    }
}

fn percent_decoded(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// Parses an Oracle URL (`oracle://user:password@host:1521/SERVICE`) or JSON
/// `{ user, password, connectString }` (`readOracleConnection`).
pub fn read_oracle_connection(value: &str) -> Result<OracleConnectAttributes, EngineError> {
    let text = value.trim();
    let mut attributes = OracleConnectAttributes {
        user: String::new(),
        password: String::new(),
        connect_string: String::new(),
    };

    if text.starts_with('{') {
        if let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(text) {
            let pick = |keys: &[&str]| -> String {
                for key in keys {
                    if let Some(val) = raw.get(*key) {
                        if !val.is_null() {
                            return match val {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            };
                        }
                    }
                }
                String::new()
            };
            attributes.user = pick(&["user", "username"]).trim().to_string();
            attributes.password = pick(&["password"]);
            attributes.connect_string = pick(&["connectString", "connectionString"])
                .trim()
                .to_string();
        }
    } else if text.len() >= 9 && text[..9].eq_ignore_ascii_case("oracle://") {
        let normalized = format!("http://{}", &text[9..]);
        if let Ok(url) = url::Url::parse(&normalized) {
            let host = url.host_str().unwrap_or("");
            let port = url.port().unwrap_or(1521);
            let service = percent_decoded(url.path().trim_start_matches('/'));
            attributes.user = percent_decoded(url.username());
            attributes.password = percent_decoded(url.password().unwrap_or(""));
            if !host.is_empty() && !service.is_empty() {
                attributes.connect_string = format!("{host}:{port}/{service}");
            }
        }
    }

    if attributes.user.is_empty()
        || attributes.password.is_empty()
        || attributes.connect_string.is_empty()
    {
        return Err(EngineError::plain(
            "The Oracle connection needs a user, a password and where to connect: oracle://reader:password@db.internal:1521/ORCLPDB1, or JSON { user, password, connectString }.",
        ));
    }

    Ok(attributes)
}

/// Finds every `(HOST = <value>)` span in a TNS descriptor, returning `(value_start, value_end,
/// bare_host)` byte offsets in `trimmed`.
fn find_tns_host_spans(trimmed: &str) -> Vec<(usize, usize, String)> {
    let lower = trimmed.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let rest = &lower[i + 1..];
            let trimmed_rest = rest.trim_start();
            if let Some(after_host) = trimmed_rest.strip_prefix("host") {
                let after_ws = after_host.trim_start();
                if let Some(after_eq) = after_ws.strip_prefix('=') {
                    let offset = lower.len() - after_eq.len();
                    let val_slice = &trimmed[offset..];
                    let end = val_slice.find(')').unwrap_or(val_slice.len());
                    let host = val_slice[..end].trim().trim_matches(['[', ']']);
                    spans.push((offset, offset + end, host.to_string()));
                    i = offset + end;
                    continue;
                }
            }
        }
        i += 1;
    }
    spans
}

/// Extracts every host named in an Oracle connect string (Easy Connect or TNS `(HOST=...)`)
/// (`readOracleHosts` in `DatabaseConnectionGuard.ts`).
pub fn read_oracle_hosts(connect_string: &str) -> Vec<String> {
    let trimmed = connect_string.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut hosts = Vec::new();
    let tns_spans = find_tns_host_spans(trimmed);
    if !tns_spans.is_empty() {
        for (_, _, host) in tns_spans {
            if !host.is_empty() && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(&host)) {
                hosts.push(host.to_lowercase());
            }
        }
        return hosts;
    }

    // Easy Connect: [protocol://]host1[:port1][,host2[:port2]]/service[?params]
    let without_proto = match trimmed.find("://") {
        Some(idx) => &trimmed[idx + 3..],
        None => trimmed,
    };
    let authority = without_proto
        .split(['/', '?'])
        .next()
        .unwrap_or(without_proto);
    for part in authority.split(',') {
        let part = part.trim();
        let host = if let Some(after_open) = part.strip_prefix('[') {
            after_open.split(']').next().unwrap_or("")
        } else {
            part.split(':').next().unwrap_or("")
        };
        let host = host.trim();
        if !host.is_empty() && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(host)) {
            hosts.push(host.to_lowercase());
        }
    }
    hosts
}

fn oracle_user_join(alias: &str, column: &str) -> String {
    format!(
        "JOIN all_users {alias} ON {alias}.username = {column} AND {alias}.oracle_maintained = 'N'"
    )
}

enum OracleBind {
    Int(i64),
    Text(String),
}

enum OracleCommand {
    Query {
        sql: String,
        binds: Vec<OracleBind>,
        reply: oneshot::Sender<Result<Vec<Row>, String>>,
    },
    Close {
        reply: oneshot::Sender<()>,
    },
}

fn oracle_cell(row: &oracledb::Row, idx: usize, col: &oracledb::Metadata) -> Cell {
    let db_type = col.db_type();
    if db_type == oracledb::DB_TYPE_BOOLEAN {
        return row
            .get::<Option<bool>>(idx)
            .ok()
            .flatten()
            .map_or(Cell::Null, Cell::Bool);
    }
    if db_type == oracledb::DB_TYPE_BINARY_FLOAT || db_type == oracledb::DB_TYPE_BINARY_DOUBLE {
        return row
            .get::<Option<f64>>(idx)
            .ok()
            .flatten()
            .map_or(Cell::Null, Cell::Float);
    }
    if db_type == oracledb::DB_TYPE_BINARY_INTEGER {
        return row
            .get::<Option<i64>>(idx)
            .ok()
            .flatten()
            .map_or(Cell::Null, Cell::Int);
    }
    if db_type == oracledb::DB_TYPE_NUMBER {
        if let Ok(opt) = row.get::<Option<i64>>(idx) {
            return opt.map_or(Cell::Null, Cell::Int);
        }
        if let Ok(opt) = row.get::<Option<f64>>(idx) {
            return opt.map_or(Cell::Null, Cell::Float);
        }
        return row
            .get::<Option<String>>(idx)
            .ok()
            .flatten()
            .map_or(Cell::Null, Cell::Decimal);
    }
    if db_type == oracledb::DB_TYPE_DATE
        || db_type == oracledb::DB_TYPE_TIMESTAMP
        || db_type == oracledb::DB_TYPE_TIMESTAMP_LTZ
        || db_type == oracledb::DB_TYPE_TIMESTAMP_TZ
    {
        if let Ok(Some(ts)) = row.get::<Option<OracleTimestamp>>(idx) {
            if let Some(dt) = NaiveDate::from_ymd_opt(
                i32::from(ts.year()),
                u32::from(ts.month()),
                u32::from(ts.day()),
            )
            .and_then(|d| {
                d.and_hms_nano_opt(
                    u32::from(ts.hour()),
                    u32::from(ts.minute()),
                    u32::from(ts.second()),
                    ts.nanoseconds(),
                )
            }) {
                return Cell::Time(dt.and_utc());
            }
        }
    }
    if let Ok(opt) = row.get::<Option<String>>(idx) {
        return opt.map_or(Cell::Null, Cell::Text);
    }
    if let Ok(opt) = row.get::<Option<Vec<u8>>>(idx) {
        return opt.map_or(Cell::Null, Cell::Bytes);
    }
    Cell::Null
}

fn run_oracle_query(
    conn: &OracleConnection,
    sql: &str,
    binds: &[OracleBind],
) -> Result<Vec<Row>, String> {
    conn.execute("SET TRANSACTION READ ONLY", &[])
        .map_err(|e| e.to_string())?;
    let param_refs: Vec<&dyn ToDbValue> = binds
        .iter()
        .map(|b| match b {
            OracleBind::Int(n) => n as &dyn ToDbValue,
            OracleBind::Text(s) => s as &dyn ToDbValue,
        })
        .collect();
    let query_result = (|| -> Result<Vec<Row>, String> {
        let cursor = conn.query(sql, &param_refs).map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        for item in cursor {
            if rows.len() >= MAX_COLUMNS_PER_COLLECTION {
                break;
            }
            let raw = item.map_err(|e| e.to_string())?;
            let cols = raw.columns();
            let mut cells = Vec::with_capacity(cols.len());
            for (idx, col) in cols.iter().enumerate() {
                let name = col.name().to_lowercase();
                let cell = oracle_cell(&raw, idx, col);
                cells.push((name, cell));
            }
            rows.push(Row { cells });
        }
        Ok(rows)
    })();
    let _ = conn.rollback();
    query_result
}

/// Pins every host in an Oracle Easy Connect string (single-host, multi-host, `tcp://`, or
/// `tcps://`) or TNS descriptor `(HOST=...)` to its guard-approved IP address from `approved`,
/// failing closed whenever no hosts are present or any host lacks approved addresses. Preserves
/// TLS verification parameters such as `(SSL_SERVER_DN_MATCH=...)` and `ssl_server_cert_dn`.
fn apply_approved_connect_string(
    connect_string: &str,
    approved: &ApprovedHosts,
) -> Result<String, EngineError> {
    let trimmed = connect_string.trim();
    let parsed_hosts = read_oracle_hosts(trimmed);
    if parsed_hosts.is_empty() {
        return Err(EngineError::plain(
            "Oracle connection string is missing a host.",
        ));
    }
    for host in &parsed_hosts {
        if approved
            .addresses_of(host)
            .is_none_or(<[std::net::IpAddr]>::is_empty)
        {
            return Err(EngineError::plain(format!(
                "Database host {host} could not be reached."
            )));
        }
    }

    let tns_spans = find_tns_host_spans(trimmed);
    if !tns_spans.is_empty() {
        let mut out = String::with_capacity(trimmed.len() + 32);
        let mut cursor = 0usize;
        for (start, end, host) in tns_spans {
            if host.is_empty() {
                return Err(EngineError::plain(
                    "Oracle connection string is missing a host.",
                ));
            }
            let ip = approved
                .addresses_of(&host)
                .and_then(|addrs| addrs.first())
                .ok_or_else(|| {
                    EngineError::plain(format!("Database host {host} could not be reached."))
                })?;
            out.push_str(&trimmed[cursor..start]);
            out.push_str(&ip.to_string());
            cursor = end;
        }
        out.push_str(&trimmed[cursor..]);
        return Ok(out);
    }

    // Easy Connect: [protocol://]host1[:port1][,host2[:port2]][/service][?params]
    let (prefix, rest) = match trimmed.find("://") {
        Some(idx) => (&trimmed[..idx + 3], &trimmed[idx + 3..]),
        None => ("", trimmed),
    };
    let (authority, suffix) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let mut pinned_parts = Vec::new();
    for part in authority.split(',') {
        let part = part.trim();
        let (host, port_suffix) = if let Some(after_open) = part.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                return Err(EngineError::plain(
                    "Oracle connection string has an unclosed IPv6 host.",
                ));
            };
            (&after_open[..close], &after_open[close + 1..])
        } else {
            match part.find(':') {
                Some(idx) => (&part[..idx], &part[idx..]),
                None => (part, ""),
            }
        };
        let host = host.trim();
        if host.is_empty() {
            return Err(EngineError::plain(
                "Oracle connection string is missing a host.",
            ));
        }
        let ip = approved
            .addresses_of(host)
            .and_then(|addrs| addrs.first())
            .ok_or_else(|| {
                EngineError::plain(format!("Database host {host} could not be reached."))
            })?;
        let ip_str = if ip.is_ipv6() {
            format!("[{ip}]")
        } else {
            ip.to_string()
        };
        pinned_parts.push(format!("{ip_str}{port_suffix}"));
    }
    Ok(format!("{prefix}{}{suffix}", pinned_parts.join(",")))
}

/// Oracle Database catalog session (`OracleCatalog`).
pub struct OracleCatalog {
    tx: mpsc::Sender<OracleCommand>,
}

impl OracleCatalog {
    pub async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, EngineError> {
        let attributes = read_oracle_connection(connection_string)?;
        let connect_str = apply_approved_connect_string(&attributes.connect_string, approved)?;
        let user = attributes.user;
        let password = attributes.password;

        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<OracleCommand>(8);

        tokio::task::spawn_blocking(move || {
            let config = match OracleConfig::default()
                .set_credentials(&user, &password)
                .set_transport_connect_timeout(Some(CONNECT_TIMEOUT))
                .set_connect_string(&connect_str)
            {
                Ok(cfg) => cfg,
                Err(err) => {
                    let _ = ready_tx.send(Err(err.to_string()));
                    return;
                }
            };
            let mut conn = match oracledb::connect(config) {
                Ok(c) => c,
                Err(err) => {
                    let _ = ready_tx.send(Err(err.to_string()));
                    return;
                }
            };
            if let Err(err) = conn.set_call_timeout(Some(STATEMENT_TIMEOUT)) {
                let _ = conn.close();
                let _ = ready_tx.send(Err(err.to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(()));

            while let Some(cmd) = cmd_rx.blocking_recv() {
                match cmd {
                    OracleCommand::Query { sql, binds, reply } => {
                        let _ = reply.send(run_oracle_query(&conn, &sql, &binds));
                    }
                    OracleCommand::Close { reply } => {
                        let _ = conn.close();
                        let _ = reply.send(());
                        break;
                    }
                }
            }
        });

        match ready_rx.await {
            Ok(Ok(())) => Ok(Self { tx: cmd_tx }),
            Ok(Err(err)) => Err(EngineError::plain(err)),
            Err(_) => Err(EngineError::plain(
                "Oracle connection worker exited unexpectedly.",
            )),
        }
    }

    async fn rows(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, EngineError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(OracleCommand::Query {
                sql: sql.to_string(),
                binds,
                reply: reply_tx,
            })
            .await
            .map_err(|_| EngineError::plain("Oracle session is closed."))?;
        match reply_rx.await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => Err(EngineError::plain(err)),
            Err(_) => Err(EngineError::plain(
                "Oracle query worker exited unexpectedly.",
            )),
        }
    }
}

#[async_trait]
impl CatalogSession for OracleCatalog {
    async fn read_lineage(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        let limit = options.max_tables.min(MAX_LINEAGE_EDGES_PER_COLLECTION) as i64;
        let sql = format!(
            "SELECT d.referenced_owner AS upstream_schema, d.referenced_name AS upstream_table,
               d.owner AS downstream_schema, d.name AS downstream_table
             FROM all_dependencies d
             {}
             WHERE d.type IN ('VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_link_name IS NULL
             ORDER BY 3, 4, 1, 2
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "d.owner")
        );
        Ok(
            read_view_lineage(|| async { self.rows(&sql, vec![OracleBind::Int(limit)]).await })
                .await,
        )
    }

    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let mut materialized = HashSet::new();

        let mv_sql = format!(
            "SELECT m.owner AS table_schema, m.mview_name AS table_name
             FROM all_mviews m {}",
            oracle_user_join("u", "m.owner")
        );
        match self.rows(&mv_sql, Vec::new()).await {
            Ok(rows) => {
                for row in &rows {
                    let schema = row.get("table_schema").as_text().unwrap_or_default();
                    let name = row.get("table_name").as_text().unwrap_or_default();
                    materialized.insert(data_table_key(&schema, &name));
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Materialized views were read as tables (ALL_MVIEWS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let mut sizes: HashMap<String, u64> = HashMap::new();
        for size_sql in [
            "SELECT owner AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
             FROM dba_segments WHERE segment_type LIKE 'TABLE%' GROUP BY owner, segment_name",
            "SELECT USER AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
             FROM user_segments WHERE segment_type LIKE 'TABLE%' GROUP BY segment_name",
        ] {
            if let Ok(rows) = self.rows(size_sql, Vec::new()).await {
                for row in &rows {
                    if let Some(size) = read_count_cell(row.get("size_bytes")) {
                        let schema = row.get("table_schema").as_text().unwrap_or_default();
                        let name = row.get("table_name").as_text().unwrap_or_default();
                        sizes.insert(data_table_key(&schema, &name), size);
                    }
                }
                break;
            }
        }

        let tables_sql = format!(
            "SELECT t.owner AS table_schema, t.table_name AS table_name, t.num_rows AS num_rows,
               m.inserts + m.updates + m.deletes AS write_count,
               ROUND((SYSDATE - m.timestamp) * 86400) AS seconds_since_change
             FROM all_tables t
             {}
             LEFT JOIN all_tab_modifications m ON m.table_owner = t.owner AND m.table_name = t.table_name
               AND m.partition_name IS NULL AND m.subpartition_name IS NULL
             WHERE t.temporary = 'N' AND t.nested = 'NO' AND t.secondary = 'N' AND t.dropped = 'NO'
             ORDER BY t.owner, t.table_name
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "t.owner")
        );

        let mut tables = Vec::new();
        for row in self
            .rows(
                &tables_sql,
                vec![OracleBind::Int(options.max_tables as i64)],
            )
            .await?
        {
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            if schema.is_empty() || name.is_empty() {
                continue;
            }
            let key = data_table_key(&schema, &name);
            let kind = if materialized.contains(&key) {
                asset_kind::MATERIALIZED_VIEW
            } else {
                asset_kind::TABLE
            };
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: read_count_cell(row.get("num_rows")),
                size_in_bytes: sizes.get(&key).copied(),
                write_count: read_count_cell(row.get("write_count")),
                seconds_since_change: read_count_cell(row.get("seconds_since_change")),
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let views_sql = format!(
            "SELECT v.owner AS table_schema, v.view_name AS table_name
             FROM all_views v {}
             ORDER BY v.owner, v.view_name
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "v.owner")
        );
        match self
            .rows(&views_sql, vec![OracleBind::Int(options.max_tables as i64)])
            .await
        {
            Ok(rows) => {
                for row in &rows {
                    let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
                    let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
                    if !schema.is_empty() && !name.is_empty() {
                        tables.push(RawTable {
                            schema,
                            name,
                            kind: asset_kind::VIEW.to_string(),
                            estimated_rows: None,
                            size_in_bytes: None,
                            write_count: None,
                            seconds_since_change: None,
                            read_count: None,
                            seconds_since_read: None,
                            columns_are_inferred: false,
                            is_change_time_from_data: false,
                            columns_not_read: false,
                            entity_set_name: None,
                        });
                    }
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Views were left out (ALL_VIEWS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let cols_sql = format!(
            "SELECT c.owner AS table_schema, c.table_name AS table_name, c.column_name AS column_name,
               c.data_type AS data_type, c.nullable AS is_nullable, c.column_id AS ordinal_position
             FROM all_tab_columns c {}
             ORDER BY c.owner, c.table_name, c.column_id
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "c.owner")
        );
        let columns = match self
            .rows(&cols_sql, vec![OracleBind::Int(options.max_columns as i64)])
            .await
        {
            Ok(rows) => rows.iter().filter_map(read_column_row).collect(),
            Err(err) => {
                warnings.push(format!(
                    "Columns were left out (ALL_TAB_COLUMNS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
                Vec::new()
            }
        };

        tables.sort_by_key(|a| data_table_key(&a.schema, &a.name));
        tables.truncate(options.max_tables);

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
        let binds = params.iter().cloned().map(OracleBind::Text).collect();
        self.rows(sql, binds).await
    }

    async fn close(self: Box<Self>) {
        let (reply_tx, reply_rx) = oneshot::channel();
        let _ = self.tx.send(OracleCommand::Close { reply: reply_tx }).await;
        let _ = reply_rx.await;
    }
}

impl std::fmt::Debug for OracleCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OracleCatalog").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_oracle_url_and_json_connections() {
        let url = read_oracle_connection("oracle://reader:p%40ss@db.internal:1522/ORCLPDB1");
        assert!(url.is_ok());
        if let Ok(a) = url {
            assert_eq!(a.user, "reader");
            assert_eq!(a.password, "p@ss");
            assert_eq!(a.connect_string, "db.internal:1522/ORCLPDB1");
        }

        let json = read_oracle_connection(
            r#"{"username":"ro","password":"secret","connectString":"(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=ora1.internal)(PORT=1521))(CONNECT_DATA=(SERVICE_NAME=PROD)))"}"#,
        );
        assert!(json.is_ok());
        if let Ok(a) = json {
            assert_eq!(read_oracle_hosts(&a.connect_string), vec!["ora1.internal"]);
        }

        assert!(read_oracle_connection("not-an-oracle-string").is_err());
    }

    #[test]
    fn extracts_easy_connect_and_tns_hosts() {
        assert_eq!(
            read_oracle_hosts("tcps://db1.example.com:2484,db2.example.com:2484/PROD?wallet=none"),
            vec!["db1.example.com", "db2.example.com"]
        );
        assert_eq!(
            read_oracle_hosts(
                "(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(HOST=a.internal)(PORT=1521))(ADDRESS=(HOST=b.internal)(PORT=1521))))"
            ),
            vec!["a.internal", "b.internal"]
        );
    }

    #[test]
    fn oracle_ip_pinning_fails_closed_and_rewrites_easy_connect_multihost_tcps_and_tns() {
        let empty = ApprovedHosts::default();
        // Every form fails closed when ApprovedHosts is empty.
        for conn in [
            "db.example.com:1521/ORCL",
            "tcps://db.example.com:2484/PROD",
            "db1.example.com:1521,db2.example.com:1521/PROD",
            "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=ora1.example.com)(PORT=1521))(CONNECT_DATA=(SERVICE_NAME=PROD)))",
            "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(HOST=ora1.example.com)(PORT=2484))(CONNECT_DATA=(SERVICE_NAME=PROD))(SECURITY=(SSL_SERVER_DN_MATCH=yes)(SSL_SERVER_CERT_DN=CN=ora1)))",
        ] {
            assert!(
                apply_approved_connect_string(conn, &empty).is_err(),
                "empty ApprovedHosts must fail closed for {conn}"
            );
        }

        // Partial approval on multi-host Easy Connect and multi-address TNS fails closed.
        let mut partial = ApprovedHosts::default();
        partial.approve(
            "db1.example.com",
            vec![std::net::IpAddr::from([198, 51, 100, 1])],
        );
        assert!(apply_approved_connect_string(
            "tcps://db1.example.com:2484,db2.example.com:2484/PROD",
            &partial
        )
        .is_err());
        assert!(apply_approved_connect_string(
            "(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(HOST=db1.example.com)(PORT=1521))(ADDRESS=(HOST=db2.example.com)(PORT=1521))))",
            &partial
        )
        .is_err());

        // Full approval rewrites single-host, multi-host, tcps://, and TNS (preserving TLS DN params).
        let mut approved = partial;
        approved.approve(
            "db2.example.com",
            vec![std::net::IpAddr::from([198, 51, 100, 2])],
        );
        approved.approve(
            "v6.example.com",
            vec![std::net::IpAddr::from([0x2001, 0x0db8, 0, 0, 0, 0, 0, 1])],
        );
        assert_eq!(
            apply_approved_connect_string("db1.example.com:1521/ORCL", &approved)
                .ok()
                .as_deref(),
            Some("198.51.100.1:1521/ORCL")
        );
        assert_eq!(
            apply_approved_connect_string(
                "tcps://db1.example.com:2484,db2.example.com:2484/PROD?ssl_server_dn_match=true&ssl_server_cert_dn=CN=db1",
                &approved
            )
            .ok()
            .as_deref(),
            Some("tcps://198.51.100.1:2484,198.51.100.2:2484/PROD?ssl_server_dn_match=true&ssl_server_cert_dn=CN=db1")
        );
        assert_eq!(
            apply_approved_connect_string("v6.example.com:1521/ORCL", &approved)
                .ok()
                .as_deref(),
            Some("[2001:db8::1]:1521/ORCL")
        );
        assert_eq!(
            apply_approved_connect_string(
                "(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(PROTOCOL=TCPS)(HOST = db1.example.com)(PORT=2484))(ADDRESS=(PROTOCOL=TCPS)(HOST=db2.example.com)(PORT=2484)))(CONNECT_DATA=(SERVICE_NAME=PROD))(SECURITY=(SSL_SERVER_DN_MATCH=yes)(SSL_SERVER_CERT_DN=CN=ora1)))",
                &approved
            )
            .ok()
            .as_deref(),
            Some("(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(PROTOCOL=TCPS)(HOST =198.51.100.1)(PORT=2484))(ADDRESS=(PROTOCOL=TCPS)(HOST=198.51.100.2)(PORT=2484)))(CONNECT_DATA=(SERVICE_NAME=PROD))(SECURITY=(SSL_SERVER_DN_MATCH=yes)(SSL_SERVER_CERT_DN=CN=ora1)))")
        );
        // Empty host, unclosed IPv6, and Debug redaction.
        assert!(apply_approved_connect_string("", &approved).is_err());
        assert!(apply_approved_connect_string("[2001:db8::1/ORCL", &approved).is_err());
        assert!(read_oracle_hosts("").is_empty());
        assert_eq!(read_oracle_hosts("[::1]:1521/ORCL"), vec!["::1"]);
        let json_num = read_oracle_connection(
            r#"{"user":"ro","password":12345,"connectionString":"db1.example.com:1521/ORCL"}"#,
        );
        assert!(json_num.is_ok());
        if let Ok(a) = json_num {
            let dbg = format!("{a:?}");
            assert!(dbg.contains("ro"));
            assert!(!dbg.contains("12345"));
        }
    }

    #[tokio::test]
    async fn oracle_catalog_exercises_read_fallbacks_lineage_aggregate_and_close() {
        // Open fails cleanly on invalid / unapproved connect strings.
        assert!(OracleCatalog::open("bad", &ApprovedHosts::default())
            .await
            .is_err());
        assert!(OracleCatalog::open(
            "oracle://u:p@unapproved.example.com:1521/ORCL",
            &ApprovedHosts::default()
        )
        .await
        .is_err());

        // Scenario A: Happy path with ALL_MVIEWS, DBA_SEGMENTS, ALL_TABLES, ALL_VIEWS, ALL_TAB_COLUMNS,
        // read_lineage, read_aggregate, Debug, and close.
        let (tx, mut rx) = mpsc::channel::<OracleCommand>(16);
        let worker = tokio::spawn(async move {
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    OracleCommand::Query { sql, binds, reply } => {
                        let rows = if sql.contains("all_mviews") {
                            vec![Row {
                                cells: vec![
                                    ("table_schema".into(), Cell::Text("APP".into())),
                                    ("table_name".into(), Cell::Text("MV_SALES".into())),
                                ],
                            }]
                        } else if sql.contains("dba_segments") {
                            vec![Row {
                                cells: vec![
                                    ("table_schema".into(), Cell::Text("APP".into())),
                                    ("table_name".into(), Cell::Text("ORDERS".into())),
                                    ("size_bytes".into(), Cell::Int(8192)),
                                ],
                            }]
                        } else if sql.contains("all_tables") {
                            vec![
                                Row {
                                    cells: vec![
                                        ("table_schema".into(), Cell::Text("APP".into())),
                                        ("table_name".into(), Cell::Text("ORDERS".into())),
                                        ("num_rows".into(), Cell::Int(50)),
                                        ("write_count".into(), Cell::Int(12)),
                                        ("seconds_since_change".into(), Cell::Int(30)),
                                    ],
                                },
                                Row {
                                    cells: vec![
                                        ("table_schema".into(), Cell::Text("APP".into())),
                                        ("table_name".into(), Cell::Text("MV_SALES".into())),
                                        ("num_rows".into(), Cell::Int(5)),
                                    ],
                                },
                                Row {
                                    cells: vec![
                                        ("table_schema".into(), Cell::Text("".into())),
                                        ("table_name".into(), Cell::Text("IGNORED".into())),
                                    ],
                                },
                            ]
                        } else if sql.contains("all_views") {
                            vec![Row {
                                cells: vec![
                                    ("table_schema".into(), Cell::Text("APP".into())),
                                    ("table_name".into(), Cell::Text("V_ORDERS".into())),
                                ],
                            }]
                        } else if sql.contains("all_tab_columns") {
                            vec![Row {
                                cells: vec![
                                    ("table_schema".into(), Cell::Text("APP".into())),
                                    ("table_name".into(), Cell::Text("ORDERS".into())),
                                    ("column_name".into(), Cell::Text("ID".into())),
                                    ("data_type".into(), Cell::Text("NUMBER".into())),
                                    ("is_nullable".into(), Cell::Text("N".into())),
                                    ("ordinal_position".into(), Cell::Int(1)),
                                ],
                            }]
                        } else if sql.contains("all_dependencies") {
                            vec![Row {
                                cells: vec![
                                    ("upstream_schema".into(), Cell::Text("APP".into())),
                                    ("upstream_table".into(), Cell::Text("ORDERS".into())),
                                    ("downstream_schema".into(), Cell::Text("APP".into())),
                                    ("downstream_table".into(), Cell::Text("V_ORDERS".into())),
                                ],
                            }]
                        } else {
                            let param_count = binds.len() as i64;
                            vec![Row {
                                cells: vec![("value".into(), Cell::Int(param_count))],
                            }]
                        };
                        let _ = reply.send(Ok(rows));
                    }
                    OracleCommand::Close { reply } => {
                        let _ = reply.send(());
                        break;
                    }
                }
            }
        });

        let mut cat = OracleCatalog { tx };
        assert!(format!("{cat:?}").contains("OracleCatalog"));
        let opts = TableHealthCollectOptions::new();
        let read = cat.read(&opts).await;
        assert!(read.is_ok(), "{read:?}");
        if let Ok(r) = read {
            assert!(r.warnings.is_empty());
            assert_eq!(r.tables.len(), 3);
            assert!(r
                .tables
                .iter()
                .any(|t| t.name == "ORDERS" && t.size_in_bytes == Some(8192)));
            assert!(r
                .tables
                .iter()
                .any(|t| t.name == "MV_SALES" && t.kind == asset_kind::MATERIALIZED_VIEW));
            assert!(r
                .tables
                .iter()
                .any(|t| t.name == "V_ORDERS" && t.kind == asset_kind::VIEW));
            assert_eq!(r.columns.len(), 1);
        }
        let lin = cat.read_lineage(&opts).await;
        assert_eq!(lin.ok().map(|l| l.edges.len()), Some(1));
        let agg = cat
            .read_aggregate("SELECT :1 FROM DUAL", &["ok".into()], None)
            .await;
        assert_eq!(
            agg.ok()
                .and_then(|r| r.first().map(|row| row.get("value").clone())),
            Some(Cell::Int(1))
        );
        Box::new(cat).close().await;
        let _ = worker.await;

        // Scenario B: Fallbacks & warnings (ALL_MVIEWS err, DBA_SEGMENTS err -> USER_SEGMENTS ok,
        // ALL_VIEWS err, ALL_TAB_COLUMNS err, worker drops reply, closed channel).
        let (tx_b, mut rx_b) = mpsc::channel::<OracleCommand>(16);
        let worker_b = tokio::spawn(async move {
            while let Some(cmd) = rx_b.recv().await {
                if let OracleCommand::Query { sql, reply, .. } = cmd {
                    if sql.contains("drop_reply") {
                        drop(reply);
                        break;
                    } else if sql.contains("all_mviews")
                        || sql.contains("dba_segments")
                        || sql.contains("all_views")
                        || sql.contains("all_tab_columns")
                    {
                        let _ = reply.send(Err("ORA-00942: table or view does not exist".into()));
                    } else if sql.contains("user_segments") {
                        let _ = reply.send(Ok(vec![Row {
                            cells: vec![
                                ("table_schema".into(), Cell::Text("APP".into())),
                                ("table_name".into(), Cell::Text("T1".into())),
                                ("size_bytes".into(), Cell::Int(1024)),
                            ],
                        }]));
                    } else {
                        let _ = reply.send(Ok(vec![Row {
                            cells: vec![
                                ("table_schema".into(), Cell::Text("APP".into())),
                                ("table_name".into(), Cell::Text("T1".into())),
                            ],
                        }]));
                    }
                }
            }
        });
        let mut cat_b = OracleCatalog { tx: tx_b };
        let read_b = cat_b.read(&opts).await;
        assert!(read_b.is_ok());
        if let Ok(r) = read_b {
            assert_eq!(r.warnings.len(), 3);
            assert_eq!(r.tables[0].size_in_bytes, Some(1024));
        }
        assert!(cat_b
            .read_aggregate("SELECT drop_reply", &[], None)
            .await
            .is_err());
        let _ = worker_b.await;
        assert!(cat_b.read_aggregate("SELECT 1", &[], None).await.is_err());
    }
}
