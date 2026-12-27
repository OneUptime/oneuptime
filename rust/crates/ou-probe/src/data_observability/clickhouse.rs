//! ClickHouse table-health collection over HTTP (`ClickHouseHttpApi.ts` + `ClickHouseCatalog`).

use super::egress::resolve_and_pin_host;
use super::*;
use ou_http_kit::{pinned_client, read_answer, PinnedRequestError, SsrfPolicy};

// ============================================================================
// ClickHouse over HTTP (`ClickHouseHttpApi.ts` + `ClickHouseCatalog`)
// ============================================================================

/// How much of an answer is read, in MB: a read of [`MAX_COLUMNS_PER_COLLECTION`] columns comes
/// to some 45.
const MAX_ANSWER_MB: usize = 64;

pub(super) const CLICKHOUSE_SECURE_PORT: u16 = 8443;
pub(super) const CLICKHOUSE_PLAIN_PORT: u16 = 8123;
pub(super) const CLICKHOUSE_NATIVE_PORTS: &[u16] = &[9000, 9440];
pub(super) const CLICKHOUSE_SYSTEM_DATABASES: &str =
    "('system', 'INFORMATION_SCHEMA', 'information_schema')";
pub(super) const CLICKHOUSE_FOREIGN_ENGINES: &[&str] = &[
    "MySQL",
    "PostgreSQL",
    "MaterializedPostgreSQL",
    "MongoDB",
    "Redis",
    "SQLite",
    "JDBC",
    "ODBC",
    "S3",
    "S3Queue",
    "URL",
    "HDFS",
    "AzureBlobStorage",
    "AzureQueue",
    "Kafka",
    "RabbitMQ",
    "NATS",
    "Iceberg",
    "IcebergS3",
    "IcebergAzure",
    "IcebergHDFS",
    "IcebergLocal",
    "DeltaLake",
    "DeltaLakeS3",
    "DeltaLakeAzure",
    "Hudi",
    "Hive",
];

/// Parsed ClickHouse HTTP connection (`ClickHouseConnection` in `ClickHouseHttpApi.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct ClickHouseConnection {
    /// Whether HTTPS is used.
    pub secure: bool,
    /// Hostname or IP literal.
    pub host: String,
    /// HTTP/HTTPS port (8443 or 8123 by default; never native 9000/9440).
    pub port: u16,
    /// Username (`default` if omitted).
    pub user: String,
    /// Password (empty if omitted).
    pub password: String,
    /// Optional single database filter.
    pub database: Option<String>,
}

impl std::fmt::Debug for ClickHouseConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseConnection")
            .field("secure", &self.secure)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field(
                "password",
                &if self.password.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("database", &self.database)
            .finish()
    }
}

pub(super) fn is_valid_clickhouse_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return host[1..host.len() - 1]
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

pub(super) fn is_valid_clickhouse_database(db: &str) -> bool {
    !db.is_empty()
        && db.len() <= MAX_IDENTIFIER_LENGTH
        && !db
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '`' | '"' | '\\'))
}

pub(super) fn parse_bool_flag(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn clickhouse_raw_from_url(value: &str) -> Result<Map<String, Value>, String> {
    let url = Url::parse(value).map_err(|e| e.to_string())?;
    let scheme = url.scheme().to_ascii_lowercase();
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let path_db = url
        .path()
        .trim_start_matches('/')
        .split('/')
        .next()
        .and_then(percent_decode)
        .unwrap_or_default();
    let database = if !path_db.is_empty() {
        path_db
    } else {
        params.get("database").cloned().unwrap_or_default()
    };
    let secure = match scheme.as_str() {
        "https" | "clickhouses" => Value::Bool(true),
        "http" => Value::Bool(false),
        _ => params
            .get("secure")
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::String(String::new())),
    };
    let mut map = Map::new();
    map.insert(
        "host".to_string(),
        Value::String(url.host_str().unwrap_or_default().to_string()),
    );
    if let Some(port) = url.port() {
        map.insert("port".to_string(), json!(port));
    }
    map.insert(
        "user".to_string(),
        Value::String(percent_decode(url.username()).unwrap_or_default()),
    );
    map.insert(
        "password".to_string(),
        Value::String(url.password().and_then(percent_decode).unwrap_or_default()),
    );
    map.insert("database".to_string(), Value::String(database));
    map.insert("secure".to_string(), secure);
    Ok(map)
}

/// Parses a ClickHouse URL (`clickhouse://`, `clickhouses://`, `http://`, `https://`) or JSON
/// object (`readClickHouseConnection` in `ClickHouseHttpApi.ts`).
pub fn read_clickhouse_connection(value: &str) -> Result<ClickHouseConnection, String> {
    let text = value.trim();
    let mut raw: Map<String, Value> = Map::new();

    if text.starts_with('{') {
        if let Ok(Value::Object(json_obj)) = serde_json::from_str::<Value>(text) {
            let host_str = json_obj
                .get("host")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if is_url_scheme(host_str) {
                if let Ok(from_u) = clickhouse_raw_from_url(host_str) {
                    raw = from_u;
                }
            } else {
                raw.insert("host".to_string(), Value::String(host_str.to_string()));
            }
            for key in ["port", "user", "username", "password", "database", "secure"] {
                if let Some(v) = json_obj.get(key) {
                    if !v.is_null() && v.as_str() != Some("") {
                        raw.insert(key.to_string(), v.clone());
                    }
                }
            }
        }
    } else {
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("clickhouse://")
            || lower.starts_with("clickhouses://")
            || lower.starts_with("http://")
            || lower.starts_with("https://")
        {
            if let Ok(from_u) = clickhouse_raw_from_url(text) {
                raw = from_u;
            }
        }
    }

    let host = raw
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let explicit_port = raw
        .get("port")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0);
    let secure_flag = parse_bool_flag(raw.get("secure"));
    let secure = secure_flag.unwrap_or(matches!(explicit_port, Some(CLICKHOUSE_SECURE_PORT | 443)));
    let port = explicit_port.unwrap_or(if secure {
        CLICKHOUSE_SECURE_PORT
    } else {
        CLICKHOUSE_PLAIN_PORT
    });
    let database = raw
        .get("database")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if host.is_empty() || !is_valid_clickhouse_host(&host) {
        return Err(
            "The ClickHouse connection needs the server's host, such as clickhouse://reader:password@abc123.us-east-1.aws.clickhouse.cloud:8443/default."
                .to_string(),
        );
    }
    if CLICKHOUSE_NATIVE_PORTS.contains(&port) {
        return Err(format!(
            "Port {port} is ClickHouse's native protocol; OneUptime reads over HTTP: use port 8443 with TLS, or 8123 without."
        ));
    }
    if let Some(ref db) = database {
        if !is_valid_clickhouse_database(db) {
            return Err("The ClickHouse connection names a database that is not one.".to_string());
        }
    }

    let user = raw
        .get("user")
        .or_else(|| raw.get("username"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string();
    let password = raw
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    Ok(ClickHouseConnection {
        secure,
        host,
        port,
        user,
        password,
        database,
    })
}

pub(super) fn with_json_format(statement: &str) -> String {
    let trimmed = statement
        .trim()
        .trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    format!("{trimmed}\nFORMAT JSON")
}

pub(super) struct ClickHouseHttpClient {
    connection: ClickHouseConnection,
    http: Client,
    sends_settings: bool,
}

impl ClickHouseHttpClient {
    async fn new(
        connection: ClickHouseConnection,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
    ) -> Result<Self, String> {
        let pinned_ips = resolve_and_pin_host(&connection.host, connection.port, policy).await?;
        let address = Url::parse(&format!("http://{}:{}/", connection.host, connection.port))
            .map_err(|e| e.to_string())?;
        let builder = trusted_cas
            .trusted_by(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(
                CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS + 15,
            ));
        let http = pinned_client(builder, &address, pinned_ips)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            connection,
            http,
            sends_settings: true,
        })
    }

    fn url(&self, params: &[String]) -> Result<Url, String> {
        let scheme = if self.connection.secure {
            "https"
        } else {
            "http"
        };
        let mut url = Url::parse(&format!(
            "{scheme}://{}:{}/",
            self.connection.host, self.connection.port
        ))
        .map_err(|e| e.to_string())?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(ref db) = self.connection.database {
                pairs.append_pair("database", db);
            }
            for (index, value) in params.iter().enumerate() {
                pairs.append_pair(&format!("param_p{}", index + 1), value);
            }
            if self.sends_settings {
                pairs.append_pair("readonly", "2");
                pairs.append_pair(
                    "max_execution_time",
                    &CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS.to_string(),
                );
                pairs.append_pair("wait_end_of_query", "1");
            }
        }
        Ok(url)
    }

    async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Row>, String> {
        let body_text = with_json_format(statement);
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                self.connection.user, self.connection.password
            ))
        );

        let mut readonly_fallback_tried = false;
        let mut attempt = 0u32;
        loop {
            let url = self.url(params)?;
            let resp = match self
                .http
                .post(url)
                .header(reqwest::header::AUTHORIZATION, &auth)
                .header(reqwest::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(body_text.clone())
                .send()
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    if attempt < 2 {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                        continue;
                    }
                    return Err(format!(
                        "ClickHouse could not be reached while {operation}: {err}"
                    ));
                }
            };

            let status = resp.status();
            let exc_code = resp
                .headers()
                .get("x-clickhouse-exception-code")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u32>().ok());
            let resp_text = match read_answer(resp, MAX_ANSWER_MB * 1024 * 1024).await {
                Ok(body) => String::from_utf8_lossy(&body).into_owned(),
                Err(PinnedRequestError::TooLarge { .. }) => {
                    return Err(format!(
                        "ClickHouse's answer while {operation} was larger than {MAX_ANSWER_MB}\u{a0}MB, so it was not read."
                    ))
                }
                Err(error @ PinnedRequestError::TooManyValues { .. }) => {
                    return Err(error.to_string())
                }
                Err(_) => String::new(),
            };

            if status.is_redirection() {
                return Err(format!(
                    "ClickHouse returned HTTP {} redirect while {operation}; redirects are not followed.",
                    status.as_u16()
                ));
            }

            if status.is_client_error() || status.is_server_error() {
                if self.sends_settings
                    && !readonly_fallback_tried
                    && (resp_text.contains("(READONLY)")
                        || resp_text.to_ascii_lowercase().contains("in readonly mode"))
                {
                    self.sends_settings = false;
                    readonly_fallback_tried = true;
                    continue;
                }

                let is_retryable = matches!(exc_code, Some(202 | 210))
                    || status.as_u16() == 503
                    || (exc_code.is_none() && matches!(status.as_u16(), 429 | 502 | 504));
                if is_retryable && attempt < 2 {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
                    continue;
                }

                let first_line = resp_text.lines().next().unwrap_or_default().trim();
                return Err(format!(
                    "ClickHouse returned HTTP {} while {operation}: {first_line}",
                    status.as_u16()
                ));
            }

            let json_body: Value = serde_json::from_str(&resp_text)
                .map_err(|_| "ClickHouse did not answer with valid JSON.".to_string())?;
            let data = json_body
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| "ClickHouse did not answer with rows.".to_string())?;

            let rows = data
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    Some(Row {
                        cells: obj
                            .iter()
                            .map(|(k, v)| (k.clone(), json_value_to_cell(v)))
                            .collect(),
                    })
                })
                .collect();
            return Ok(rows);
        }
    }
}

pub(super) fn json_value_to_cell(v: &Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Cell::Int(i)
            } else if let Some(u) = n.as_u64() {
                Cell::UInt(u)
            } else if let Some(f) = n.as_f64() {
                Cell::Float(f)
            } else {
                Cell::Text(n.to_string())
            }
        }
        Value::String(s) => Cell::Text(s.clone()),
        other => Cell::Text(other.to_string()),
    }
}

pub(super) fn read_clickhouse_kind(engine: &Cell, name: &Cell) -> Option<&'static str> {
    let table_engine = engine.as_text().unwrap_or_default();
    let table_name = name.as_text().unwrap_or_default();
    if table_name.starts_with(".inner") || table_engine == "Dictionary" {
        return None;
    }
    if table_engine == "View" || table_engine == "LiveView" {
        return Some(asset_kind::VIEW);
    }
    if table_engine == "MaterializedView" {
        return Some(asset_kind::MATERIALIZED_VIEW);
    }
    if CLICKHOUSE_FOREIGN_ENGINES.contains(&table_engine.as_str()) {
        Some(asset_kind::FOREIGN_TABLE)
    } else {
        Some(asset_kind::TABLE)
    }
}

pub(super) async fn collect_clickhouse(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let connection = read_clickhouse_connection(connection_string)?;
    let database = connection.database.clone();
    let mut api = ClickHouseHttpClient::new(connection, trusted_cas, policy).await?;

    api.query("SELECT 1 AS reachable", &[], "checking the connection")
        .await?;

    let collected_at = Utc::now();
    let mut warnings = Vec::new();

    let db_filter = |col: &str| -> (String, Vec<String>) {
        match &database {
            Some(db) => (format!("{col} = {{p1:String}}"), vec![db.clone()]),
            None => (
                format!("{col} NOT IN {CLICKHOUSE_SYSTEM_DATABASES}"),
                Vec::new(),
            ),
        }
    };

    let (filter_sql, filter_params) = db_filter("t.database");
    let tables_sql = |with_parts: bool| -> String {
        let parts_col = if with_parts {
            ", p.table AS parts_table, p.write_count AS write_count"
        } else {
            ""
        };
        let parts_join = if with_parts {
            "LEFT JOIN (
               SELECT database, table, sum(partition_max) AS write_count
               FROM (
                 SELECT database, table, partition_id, max(max_block_number) AS partition_max
                 FROM system.parts
                 WHERE active
                 GROUP BY database, table, partition_id
               )
               GROUP BY database, table
             ) AS p ON p.database = t.database AND p.table = t.name"
        } else {
            ""
        };
        format!(
            "SELECT t.database AS table_schema, t.name AS table_name, t.engine AS engine,
               t.total_rows AS total_rows, t.total_bytes AS total_bytes{parts_col}
             FROM system.tables AS t
             {parts_join}
             WHERE {filter_sql} AND t.is_temporary = 0
             ORDER BY t.database, t.name
             LIMIT {}",
            work.max_tables
        )
    };

    let rows = match api
        .query(
            &tables_sql(true),
            &filter_params,
            "listing the tables (system.tables, system.parts)",
        )
        .await
    {
        Ok(r) => r,
        Err(error) => {
            let r = api
                .query(
                    &tables_sql(false),
                    &filter_params,
                    "listing the tables (system.tables)",
                )
                .await?;
            warnings.push(format!(
                "Inserts are seen by a table's rows alone (system.parts could not be read): {}",
                utf16_prefix(&error, 200),
            ));
            r
        }
    };

    // Optional part_log insert times.
    let mut inserted_ago: HashMap<String, u64> = HashMap::new();
    let (pl_sql, pl_params) = db_filter("database");
    if let Ok(pl_rows) = api
        .query(
            &format!(
                "SELECT database AS table_schema, table AS table_name,
                   dateDiff('second', max(event_time), now()) AS seconds_since_change
                 FROM system.part_log
                 WHERE event_date >= yesterday() AND event_type = 'NewPart' AND {pl_sql}
                 GROUP BY database, table"
            ),
            &pl_params,
            "reading insert times (system.part_log)",
        )
        .await
    {
        for row in pl_rows {
            if let Some(secs) = read_count(row.get("seconds_since_change")) {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                inserted_ago.insert(key, secs);
            }
        }
    }

    // Optional query_log last read times when lookback > 0.
    let mut read_ago: HashMap<String, u64> = HashMap::new();
    if work.query_history_lookback_in_seconds > 0 {
        let lookback = work.query_history_lookback_in_seconds;
        match api
            .query(
                &format!(
                    "SELECT full_name, dateDiff('second', max(event_time), now()) AS seconds_since_read
                     FROM system.query_log
                     ARRAY JOIN tables AS full_name
                     WHERE event_date >= toDate(now() - INTERVAL {lookback} SECOND)
                       AND event_time > now() - INTERVAL {lookback} SECOND
                       AND type = 'QueryFinish' AND query_kind = 'Select' AND user != currentUser()
                     GROUP BY full_name
                     LIMIT {}",
                    MAX_TABLES_PER_COLLECTION * 2
                ),
                &[],
                "reading when tables were read (system.query_log)",
            )
            .await
        {
            Ok(q_rows) => {
                for row in q_rows {
                    let full_name = row.get("full_name").as_text().unwrap_or_default();
                    if let Some((db, tbl)) = full_name.split_once('.') {
                        if let Some(secs) = read_count(row.get("seconds_since_read")) {
                            read_ago.insert(catalog_key(db, tbl), secs);
                        }
                    }
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "When each table was last read was left out (system.query_log could not be read): {}",
                    utf16_prefix(&error, 200),
                ));
            }
        }
    }

    let mut tables = Vec::new();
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
        let Some(kind) = read_clickhouse_kind(row.get("engine"), row.get("table_name")) else {
            continue;
        };
        if schema.is_empty() || name.is_empty() {
            continue;
        }
        let key = catalog_key(&schema, &name);
        let has_parts = !row
            .get("parts_table")
            .as_text()
            .unwrap_or_default()
            .is_empty();
        let holds_rows = kind == asset_kind::TABLE || kind == asset_kind::MATERIALIZED_VIEW;
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if holds_rows {
                read_count(row.get("total_rows"))
            } else {
                None
            },
            size_in_bytes: if holds_rows {
                read_count(row.get("total_bytes"))
            } else {
                None
            },
            write_count: if has_parts {
                read_count(row.get("write_count"))
            } else {
                None
            },
            seconds_since_change: inserted_ago.get(&key).copied(),
            read_count: None,
            seconds_since_read: read_ago.get(&key).copied(),
            columns: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });
    }

    let (col_filter_sql, col_filter_params) = db_filter("database");
    let columns = match api
        .query(
            &format!(
                "SELECT database AS table_schema, table AS table_name, name AS column_name,
                   type AS data_type, position AS ordinal_position,
                   if(startsWith(type, 'Nullable(') OR startsWith(type, 'LowCardinality(Nullable('), 'YES', 'NO') AS is_nullable
                 FROM system.columns
                 WHERE {col_filter_sql}
                 ORDER BY database, table, position
                 LIMIT {}",
                work.max_columns
            ),
            &col_filter_params,
            "reading the columns (system.columns)",
        )
        .await
    {
        Ok(col_rows) => col_rows.iter().filter_map(read_column_row).collect(),
        Err(error) => {
            warnings.push(format!(
                "Columns were left out (system.columns could not be read): {}",
                utf16_prefix(&error, 200),
            ));
            Vec::new()
        }
    };

    let (dep_sql, dep_params) = db_filter("database");
    let lineage = read_clickhouse_lineage(&mut api, &dep_sql, &dep_params).await;
    let (extra_warnings, reported_checks, freshness_ages) =
        run_clickhouse_checks_and_freshness(&mut api, work, secrets, collected_at).await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "clickhouse",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

async fn read_clickhouse_lineage(
    api: &mut ClickHouseHttpClient,
    dep_sql: &str,
    dep_params: &[String],
) -> Option<LineageRead> {
    match api
        .query(
            &format!(
                "SELECT database, name, dependencies_database, dependencies_table
                 FROM system.tables
                 WHERE {dep_sql} AND length(dependencies_table) > 0
                 LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
            ),
            dep_params,
            "reading view lineage (system.tables)",
        )
        .await
    {
        Ok(dep_rows) => {
            let mut edges = Vec::new();
            for row in &dep_rows {
                let up_db = row.get("database").as_text().unwrap_or_default();
                let up_tbl = row.get("name").as_text().unwrap_or_default();
                let dep_dbs: Vec<String> = row
                    .get("dependencies_database")
                    .as_text()
                    .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                    .unwrap_or_default();
                let dep_tbls: Vec<String> = row
                    .get("dependencies_table")
                    .as_text()
                    .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                    .unwrap_or_default();
                for (idx, dep_tbl) in dep_tbls.into_iter().enumerate() {
                    let dep_db = dep_dbs.get(idx).cloned().unwrap_or_else(|| up_db.clone());
                    if !up_tbl.is_empty()
                        && !dep_tbl.is_empty()
                        && !(up_db == dep_db && up_tbl == dep_tbl)
                    {
                        edges.push(CollectedLineageEdge {
                            source: VIEW_DEFINITION_SOURCE.to_string(),
                            upstream_database: None,
                            upstream_schema: up_db.clone(),
                            upstream_table: up_tbl.clone(),
                            downstream_schema: dep_db,
                            downstream_table: dep_tbl,
                            seconds_since_seen: None,
                            seen_by: None,
                        });
                    }
                }
            }
            let is_complete = dep_rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION;
            Some(LineageRead {
                edges,
                is_view_lineage_complete: is_complete,
                warnings: Vec::new(),
            })
        }
        Err(_) => Some(LineageRead::empty()),
    }
}

async fn run_clickhouse_checks_and_freshness(
    api: &mut ClickHouseHttpClient,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    collected_at: DateTime<Utc>,
) -> (
    Vec<String>,
    Option<Vec<DataCheckRunResult>>,
    HashMap<String, Option<u64>>,
) {
    let mut extra_warnings = Vec::new();
    let mut check_results = Vec::new();
    for check in &work.checks {
        match api
            .query(&check.sql, &check.params, "running a check")
            .await
        {
            Ok(rows) => {
                let values: Vec<DataCheckSegmentValue> =
                    read_check_rows(&check.check_type, check.is_segmented, &rows)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                let failing_rows = match &check.sample {
                    None => None,
                    Some(sample) => {
                        if values.iter().any(|v| v.value > 0.0) {
                            match api
                                .query(&sample.sql, &sample.params, "reading failing rows")
                                .await
                            {
                                Ok(sample_rows) => {
                                    Some(mask_failing_rows(&sample_rows, &sample.masked_columns))
                                }
                                Err(_) => None,
                            }
                        } else {
                            Some(Vec::new())
                        }
                    }
                };
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values,
                    error: None,
                    failing_rows,
                    restarted_after: None,
                });
            }
            Err(error) => {
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values: Vec::new(),
                    error: Some(
                        utf16_prefix(
                            &sanitize_error_message(&error, secrets),
                            MAX_CHECK_ERROR_LENGTH,
                        )
                        .to_string(),
                    ),
                    failing_rows: None,
                    restarted_after: None,
                });
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    for read in &work.freshness_reads {
        let Some(sql) = read.sql.as_deref() else {
            freshness_ages.insert(read.table_key.clone(), None);
            continue;
        };
        match api
            .query(sql, &read.params, "reading a freshness column")
            .await
        {
            Ok(rows) => {
                let age = rows
                    .first()
                    .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                freshness_ages.insert(read.table_key.clone(), age);
            }
            Err(error) => {
                extra_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    read.table_key,
                    utf16_prefix(&error, 200),
                ));
            }
        }
    }

    let reported_checks = (!work.checks.is_empty()).then_some(check_results);
    (extra_warnings, reported_checks, freshness_ages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn query_retries_transient_connection_failure_and_reports_unreachable(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let connection =
            read_clickhouse_connection(&format!("http://default:secret@127.0.0.1:{port}/default"))
                .map_err(|e| format!("parse clickhouse conn failed: {e}"))?;
        let mut client = ClickHouseHttpClient::new(
            connection,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .await
        .map_err(|e| format!("client init failed: {e}"))?;

        let err = client
            .query("SELECT 1", &[], "running health check")
            .await
            .err()
            .ok_or("expected unreachable error")?;
        assert!(err.contains("ClickHouse could not be reached"));
        assert!(err.contains("running health check"));
        Ok(())
    }
}
