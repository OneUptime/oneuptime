//! Oracle Database table-health collector over the pure-Rust thin `oracledb` driver
//! (`OracleConnection.ts` and `OracleCatalog` in `TableHealthCollector.ts`).

use super::egress::{execute_checks_and_freshness, resolve_and_pin_host, CheckQueryRunner};
use super::*;
use async_trait::async_trait;
use oracledb::{
    Config as OracleConfig, Connection as OracleConnection, DbType as OracleDbType,
    OracleTimestamp, ToDbValue,
};
use ou_http_kit::SsrfPolicy;
use tokio::sync::{mpsc, oneshot};

/// Parsed Oracle Database connection (`OracleConnectAttributes`).
#[derive(Clone, PartialEq, Eq)]
pub struct OracleConnectAttributes {
    /// Oracle username.
    pub user: String,
    /// Oracle password.
    pub password: String,
    /// Easy Connect (`host:1521/SERVICE`) or TNS descriptor string.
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

/// Parses an Oracle URL (`oracle://user:password@host:1521/SERVICE`) or JSON
/// `{ user, password, connectString }`.
pub fn read_oracle_connection(value: &str) -> Result<OracleConnectAttributes, String> {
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
    } else if text
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("oracle://"))
    {
        let normalized = format!("http://{}", &text[9..]);
        if let Ok(url) = Url::parse(&normalized) {
            let host = url.host_str().unwrap_or("");
            let port = url.port().unwrap_or(1521);
            let service = percent_decode(url.path().trim_start_matches('/')).unwrap_or_default();
            attributes.user = percent_decode(url.username()).unwrap_or_default();
            attributes.password = percent_decode(url.password().unwrap_or("")).unwrap_or_default();
            if !host.is_empty() && !service.is_empty() {
                attributes.connect_string = format!("{host}:{port}/{service}");
            }
        }
    }

    if attributes.user.is_empty()
        || attributes.password.is_empty()
        || attributes.connect_string.is_empty()
    {
        return Err(
            "The Oracle connection needs a user, password, and connectString (oracle://user:password@host:1521/SERVICE or JSON { user, password, connectString })."
                .to_string(),
        );
    }
    Ok(attributes)
}

fn find_tns_host_spans(trimmed: &str) -> Vec<(usize, usize, String)> {
    let lower = trimmed.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let trimmed_rest = lower[i + 1..].trim_start();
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

/// Extracts every host named in an Oracle Easy Connect string or TNS `(HOST=...)` descriptor.
pub(super) fn read_oracle_hosts(connect_string: &str) -> Vec<(String, u16)> {
    let trimmed = connect_string.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let tns_spans = find_tns_host_spans(trimmed);
    if !tns_spans.is_empty() {
        for (_, _, host) in tns_spans {
            if !host.is_empty()
                && !out
                    .iter()
                    .any(|(h, _): &(String, u16)| h.eq_ignore_ascii_case(&host))
            {
                out.push((host.to_ascii_lowercase(), 1521));
            }
        }
        return out;
    }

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
        let (host, port) = if let Some(after_open) = part.strip_prefix('[') {
            let (h, rest) = after_open.split_once(']').unwrap_or((after_open, ""));
            let p = rest
                .strip_prefix(':')
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(1521);
            (h.trim(), p)
        } else if let Some((h, p_str)) = part.split_once(':') {
            (h.trim(), p_str.parse::<u16>().unwrap_or(1521))
        } else {
            (part, 1521)
        };
        if !host.is_empty() && !out.iter().any(|(h, _)| h.eq_ignore_ascii_case(host)) {
            out.push((host.to_ascii_lowercase(), port));
        }
    }
    out
}

/// Resolves every Oracle host against `policy` and rewrites Easy Connect / TNS `(HOST=...)`
/// strings with pinned IP addresses so DNS rebinding cannot pivot to a forbidden target.
pub(super) async fn pin_oracle_connect_string(
    connect_string: &str,
    policy: &SsrfPolicy,
) -> Result<String, String> {
    let trimmed = connect_string.trim();
    let hosts = read_oracle_hosts(trimmed);
    if hosts.is_empty() {
        return Err("Oracle connection string is missing a host.".to_string());
    }

    let mut pinned_map: HashMap<String, std::net::IpAddr> = HashMap::new();
    for (host, port) in &hosts {
        let ips = resolve_and_pin_host(host, *port, policy).await?;
        let Some(&first) = ips.first() else {
            return Err(format!("Database host {host} resolved to no addresses."));
        };
        pinned_map.insert(host.to_ascii_lowercase(), first);
    }

    let tns_spans = find_tns_host_spans(trimmed);
    if !tns_spans.is_empty() {
        let mut out = String::with_capacity(trimmed.len() + 32);
        let mut cursor = 0usize;
        for (start, end, host) in tns_spans {
            let ip = pinned_map
                .get(&host.to_ascii_lowercase())
                .ok_or_else(|| format!("Database host {host} could not be pinned."))?;
            out.push_str(&trimmed[cursor..start]);
            out.push_str(&ip.to_string());
            cursor = end;
        }
        out.push_str(&trimmed[cursor..]);
        return Ok(out);
    }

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
                return Err("Oracle connection string has an unclosed IPv6 host.".to_string());
            };
            (&after_open[..close], &after_open[close + 1..])
        } else {
            match part.find(':') {
                Some(idx) => (&part[..idx], &part[idx..]),
                None => (part, ""),
            }
        };
        let ip = pinned_map
            .get(&host.trim().to_ascii_lowercase())
            .ok_or_else(|| format!("Database host {host} could not be pinned."))?;
        let ip_str = if ip.is_ipv6() {
            format!("[{ip}]")
        } else {
            ip.to_string()
        };
        pinned_parts.push(format!("{ip_str}{port_suffix}"));
    }
    Ok(format!("{prefix}{}{suffix}", pinned_parts.join(",")))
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

fn oracle_row_cell(row: &oracledb::Row, idx: usize, db_type: &OracleDbType) -> Cell {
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
        if let Ok(Some(v)) = row.get::<Option<i64>>(idx) {
            return Cell::Int(v);
        }
        if let Ok(Some(v)) = row.get::<Option<f64>>(idx) {
            return Cell::Float(v);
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
    if let Ok(Some(text)) = row.get::<Option<String>>(idx) {
        return Cell::Text(text);
    }
    if let Ok(Some(bytes)) = row.get::<Option<Vec<u8>>>(idx) {
        return Cell::Bytes(bytes);
    }
    Cell::Null
}

fn run_oracle_query_blocking(
    conn: &OracleConnection,
    sql: &str,
    binds: &[OracleBind],
) -> Result<Vec<Row>, String> {
    conn.execute("SET TRANSACTION READ ONLY", &[])
        .map_err(|e| e.to_string())?;
    let bind_refs: Vec<&dyn ToDbValue> = binds
        .iter()
        .map(|b| match b {
            OracleBind::Int(n) => n as &dyn ToDbValue,
            OracleBind::Text(s) => s as &dyn ToDbValue,
        })
        .collect();
    let result = match conn.query(sql, &bind_refs) {
        Ok(cursor) => {
            let mut rows = Vec::new();
            for item in cursor {
                if rows.len() >= MAX_COLUMNS_PER_COLLECTION {
                    break;
                }
                let r = item.map_err(|e| e.to_string())?;
                let cells = r
                    .columns()
                    .iter()
                    .enumerate()
                    .map(|(idx, meta)| {
                        (
                            meta.name().to_ascii_lowercase(),
                            oracle_row_cell(&r, idx, meta.db_type()),
                        )
                    })
                    .collect();
                rows.push(Row { cells });
            }
            Ok(rows)
        }
        Err(e) => Err(e.to_string()),
    };
    let _ = conn.rollback();
    result
}

struct OracleWorker {
    tx: mpsc::Sender<OracleCommand>,
}

impl OracleWorker {
    async fn open(user: String, password: String, connect_str: String) -> Result<Self, String> {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<OracleCommand>(8);
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();

        tokio::task::spawn_blocking(move || {
            let cfg = match OracleConfig::default()
                .set_credentials(&user, &password)
                .set_transport_connect_timeout(Some(CONNECT_TIMEOUT))
                .set_connect_string(&connect_str)
            {
                Ok(c) => c,
                Err(err) => {
                    let _ = ready_tx.send(Err(err.to_string()));
                    return;
                }
            };
            let mut conn = match oracledb::connect(cfg) {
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
                        let _ = reply.send(run_oracle_query_blocking(&conn, &sql, &binds));
                    }
                    OracleCommand::Close { reply } => {
                        let _ = conn.close();
                        let _ = reply.send(());
                        break;
                    }
                }
            }
        });

        match tokio::time::timeout(CONNECT_TIMEOUT + Duration::from_secs(5), ready_rx).await {
            Ok(Ok(Ok(()))) => Ok(Self { tx: cmd_tx }),
            Ok(Ok(Err(err))) => Err(err),
            Ok(Err(_)) => Err("Oracle connection worker exited unexpectedly.".to_string()),
            Err(_) => Err("Connecting to Oracle timed out.".to_string()),
        }
    }

    async fn query(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(OracleCommand::Query {
                sql: sql.to_string(),
                binds,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "Oracle session is closed.".to_string())?;
        reply_rx
            .await
            .map_err(|_| "Oracle query worker exited unexpectedly.".to_string())?
    }

    async fn close(self) {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(OracleCommand::Close { reply: reply_tx })
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(5), reply_rx).await;
        }
    }
}

#[async_trait]
impl CheckQueryRunner for OracleWorker {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, String> {
        let binds = params.iter().cloned().map(OracleBind::Text).collect();
        self.query(sql, binds).await
    }
}

pub(super) async fn collect_oracle(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let attrs = read_oracle_connection(connection_string)?;
    let pinned_connect = pin_oracle_connect_string(&attrs.connect_string, policy).await?;
    let mut worker = OracleWorker::open(attrs.user, attrs.password, pinned_connect).await?;
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let mut materialized = HashSet::new();

    let mv_sql = format!(
        "SELECT m.owner AS table_schema, m.mview_name AS table_name FROM all_mviews m {}",
        oracle_user_join("u", "m.owner")
    );
    match worker.query(&mv_sql, Vec::new()).await {
        Ok(rows) => {
            for row in &rows {
                materialized.insert(catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                ));
            }
        }
        Err(err) => warnings.push(format!(
            "Materialized views were read as tables (ALL_MVIEWS could not be read): {}",
            utf16_prefix(&err, 200)
        )),
    }

    let mut sizes: HashMap<String, u64> = HashMap::new();
    for size_sql in [
        "SELECT owner AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
         FROM dba_segments WHERE segment_type LIKE 'TABLE%' GROUP BY owner, segment_name",
        "SELECT USER AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
         FROM user_segments WHERE segment_type LIKE 'TABLE%' GROUP BY segment_name",
    ] {
        if let Ok(rows) = worker.query(size_sql, Vec::new()).await {
            for row in &rows {
                if let Some(size) = read_count(row.get("size_bytes")) {
                    sizes.insert(
                        catalog_key(
                            &row.get("table_schema").as_text().unwrap_or_default(),
                            &row.get("table_name").as_text().unwrap_or_default(),
                        ),
                        size,
                    );
                }
            }
            break;
        }
    }

    let tables_sql = format!(
        "SELECT t.owner AS table_schema, t.table_name AS table_name, t.num_rows AS num_rows,
           m.inserts + m.updates + m.deletes AS write_count,
           ROUND((SYSDATE - m.timestamp) * 86400) AS seconds_since_change
         FROM all_tables t {}
         LEFT JOIN all_tab_modifications m ON m.table_owner = t.owner AND m.table_name = t.table_name
           AND m.partition_name IS NULL AND m.subpartition_name IS NULL
         WHERE t.temporary = 'N' AND t.nested = 'NO' AND t.secondary = 'N' AND t.dropped = 'NO'
         ORDER BY t.owner, t.table_name
         FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "t.owner")
    );
    let table_rows = match worker
        .query(&tables_sql, vec![OracleBind::Int(work.max_tables as i64)])
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            worker.close().await;
            return Err(err);
        }
    };

    let mut tables = Vec::new();
    for row in &table_rows {
        let schema = utf16_prefix(
            &row.get("table_schema").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("table_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        if schema.is_empty() || name.is_empty() {
            continue;
        }
        let key = catalog_key(&schema, &name);
        let kind = if materialized.contains(&key) {
            asset_kind::MATERIALIZED_VIEW
        } else {
            asset_kind::TABLE
        };
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: read_count(row.get("num_rows")),
            size_in_bytes: sizes.get(&key).copied(),
            write_count: read_count(row.get("write_count")),
            seconds_since_change: read_count(row.get("seconds_since_change")),
            read_count: None,
            seconds_since_read: None,
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let views_sql = format!(
        "SELECT v.owner AS table_schema, v.view_name AS table_name FROM all_views v {}
         ORDER BY v.owner, v.view_name FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "v.owner")
    );
    match worker
        .query(&views_sql, vec![OracleBind::Int(work.max_tables as i64)])
        .await
    {
        Ok(rows) => {
            for row in &rows {
                let schema = utf16_prefix(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                let name = utf16_prefix(
                    &row.get("table_name").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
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
                        columns: None,
                        is_change_time_from_data: None,
                    });
                }
            }
        }
        Err(err) => warnings.push(format!(
            "Views were left out (ALL_VIEWS could not be read): {}",
            utf16_prefix(&err, 200)
        )),
    }

    let cols_sql = format!(
        "SELECT c.owner AS table_schema, c.table_name AS table_name, c.column_name AS column_name,
           c.data_type AS data_type, c.nullable AS is_nullable, c.column_id AS ordinal_position
         FROM all_tab_columns c {} ORDER BY c.owner, c.table_name, c.column_id FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "c.owner")
    );
    let columns = match worker
        .query(&cols_sql, vec![OracleBind::Int(work.max_columns as i64)])
        .await
    {
        Ok(rows) => rows.iter().filter_map(read_column_row).collect(),
        Err(err) => {
            warnings.push(format!(
                "Columns were left out (ALL_TAB_COLUMNS could not be read): {}",
                utf16_prefix(&err, 200)
            ));
            Vec::new()
        }
    };

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let limit = work.max_tables.min(MAX_LINEAGE_EDGES_PER_COLLECTION) as i64;
        let dep_sql = format!(
            "SELECT d.referenced_owner AS upstream_schema, d.referenced_name AS upstream_table,
               d.owner AS downstream_schema, d.name AS downstream_table
             FROM all_dependencies d {}
             WHERE d.type IN ('VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_link_name IS NULL
             ORDER BY 3, 4, 1, 2 FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "d.owner")
        );
        match worker.query(&dep_sql, vec![OracleBind::Int(limit)]).await {
            Ok(rows) => Some(LineageRead {
                is_view_lineage_complete: rows.len() < limit as usize,
                edges: read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE),
                warnings: Vec::new(),
            }),
            Err(_) => Some(LineageRead::empty()),
        }
    } else {
        None
    };

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut worker).await;

    worker.close().await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "oracle",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
