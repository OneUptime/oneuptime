//! ClickHouse table-health collection over HTTP (`ClickHouseHttpApi.ts` + `ClickHouseCatalog`).

use super::egress::{
    execute_checks_and_freshness_with_restarts, resolve_and_pin_host, CheckQueryRunner,
};
use super::*;
use async_trait::async_trait;
use http::Method;
use ou_data_source_reader::clickhouse::{
    clickhouse_insert_lineage_sql, clickhouse_view_definition_sql, clickhouse_view_definitions_sql,
    escape_clickhouse_param, is_clickhouse_view_definition_truncated,
    read_clickhouse_insert_target, read_clickhouse_materialized_view_target, read_clickhouse_name,
    CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS,
};
use ou_data_source_reader::http::{
    busy_of_exchange, classify_clickhouse_answer, read_clickhouse_exception, read_error_code,
    DataCheckRestarts, DataSourceHttpRetry, EngineError,
};
use ou_data_source_reader::sql_tables::{
    read_sql_tables_for_dialect, BiTableDefaults, SqlTableDialect,
};
use ou_http_kit::{pinned_client, read_answer, PinnedRequestError, SsrfPolicy};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;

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

#[derive(Debug)]
enum AnswerReadError {
    TooLarge,
    TooManyValues(String),
}

#[derive(Debug)]
struct PinnedClickHouseTransport {
    http: Client,
    answer_error: Arc<Mutex<Option<AnswerReadError>>>,
}

#[async_trait]
impl ConnectorTransport for PinnedClickHouseTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        *self.answer_error.lock() = None;
        let mut builder = self.http.request(request.method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            match body {
                HttpBody::Text(text) => builder = builder.body(text),
                HttpBody::Form(fields) => {
                    let encoded = url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish();
                    builder = builder
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .body(encoded);
                }
            }
        }
        let resp = builder
            .timeout(request.timeout)
            .send()
            .await
            .map_err(|err| TransportError::new(err.to_string()))?;
        let status = resp.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in resp.headers() {
            if let Ok(val) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), val.to_string());
            }
        }
        let body_text = match read_answer(resp, MAX_ANSWER_MB * 1024 * 1024).await {
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(PinnedRequestError::TooLarge { .. }) => {
                *self.answer_error.lock() = Some(AnswerReadError::TooLarge);
                return Err(TransportError::new(format!(
                    "answer was larger than {MAX_ANSWER_MB}\u{a0}MB, so it was not read."
                )));
            }
            Err(error @ PinnedRequestError::TooManyValues { .. }) => {
                let message = error.to_string();
                *self.answer_error.lock() = Some(AnswerReadError::TooManyValues(message.clone()));
                return Err(TransportError::new(message));
            }
            Err(_) => String::new(),
        };
        Ok(HttpResponse::new(status, body_text, headers))
    }
}

struct ClickHouseHttpClient {
    connection: ClickHouseConnection,
    retry: DataSourceHttpRetry,
    answer_error: Arc<Mutex<Option<AnswerReadError>>>,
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
        let answer_error = Arc::new(Mutex::new(None));
        let transport: Arc<dyn ConnectorTransport> = Arc::new(PinnedClickHouseTransport {
            http,
            answer_error: Arc::clone(&answer_error),
        });
        Ok(Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_clickhouse_answer, "ClickHouse"),
            answer_error,
            sends_settings: true,
        })
    }

    #[cfg(test)]
    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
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
                pairs.append_pair(
                    &format!("param_p{}", index + 1),
                    &escape_clickhouse_param(value),
                );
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
    ) -> Result<Vec<Row>, EngineError> {
        let body_text = with_json_format(statement);
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                self.connection.user, self.connection.password
            ))
        );
        let timeout = Duration::from_secs(CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS + 15);

        let mut readonly_fallback_tried = false;
        loop {
            let url = self.url(params).map_err(EngineError::plain)?.to_string();
            let auth_clone = auth.clone();
            let body_clone = body_text.clone();
            let exchange = self
                .retry
                .exchange(true, true, move |_attempt| {
                    let url = url.clone();
                    let auth = auth_clone.clone();
                    let body = body_clone.clone();
                    async move {
                        let mut req = HttpRequest::new(Method::POST, url, timeout)
                            .header("Authorization", auth)
                            .header("Content-Type", "text/plain; charset=utf-8");
                        req.body = Some(HttpBody::Text(body));
                        Ok(req)
                    }
                })
                .await
                .map_err(|err| {
                    if let Some(answer_err) = self.answer_error.lock().take() {
                        return match answer_err {
                            AnswerReadError::TooLarge => EngineError::plain(format!(
                                "ClickHouse's answer while {operation} was larger than {MAX_ANSWER_MB}\u{a0}MB, so it was not read."
                            )),
                            AnswerReadError::TooManyValues(message) => EngineError::plain(message),
                        };
                    }
                    EngineError::network(format!(
                        "ClickHouse could not be reached while {operation}: {}",
                        err.message
                    ))
                })?;

            let resp = &exchange.response;
            if (300..400).contains(&resp.status) {
                return Err(EngineError::plain(format!(
                    "ClickHouse returned HTTP {} redirect while {operation}; redirects are not followed.",
                    resp.status
                )));
            }

            if resp.status >= 400 {
                if self.sends_settings
                    && !readonly_fallback_tried
                    && (resp.body_text.contains("(READONLY)")
                        || resp
                            .body_text
                            .to_ascii_lowercase()
                            .contains("in readonly mode"))
                {
                    self.sends_settings = false;
                    readonly_fallback_tried = true;
                    continue;
                }

                let exception = read_clickhouse_exception(resp);
                let error_code = read_error_code(
                    exception
                        .name
                        .as_ref()
                        .map(|n| Value::String(n.clone()))
                        .or_else(|| exception.code.map(|c| Value::String(c.to_string())))
                        .as_ref(),
                );
                let first_line = resp.body_text.lines().next().unwrap_or_default().trim();
                let message = format!(
                    "ClickHouse returned HTTP {} while {operation}: {first_line}",
                    resp.status
                );
                let busy = busy_of_exchange(&exchange, error_code, Utc::now().timestamp_millis());
                return Err(match busy {
                    Some(busy) => EngineError::busy(message, busy),
                    None => EngineError::plain(message),
                });
            }

            let json_body: Value = serde_json::from_str(&resp.body_text)
                .map_err(|_| EngineError::plain("ClickHouse did not answer with valid JSON."))?;
            let data = json_body
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| EngineError::plain("ClickHouse did not answer with rows."))?;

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

#[async_trait]
impl CheckQueryRunner for ClickHouseHttpClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        self.query(sql, params, "running a check").await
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
    #[cfg(test)]
    {
        api = api.without_sleep();
    }

    api.query("SELECT 1 AS reachable", &[], "checking the connection")
        .await
        .map_err(EngineError::into_message)?;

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
                .await
                .map_err(EngineError::into_message)?;
            warnings.push(format!(
                "Inserts are seen by a table's rows alone (system.parts could not be read): {}",
                utf16_prefix(&error.message, 200),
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
                    utf16_prefix(&error.message, 200),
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
            columns_are_inferred: None,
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
                utf16_prefix(&error.message, 200),
            ));
            Vec::new()
        }
    };

    let has_regular_views = tables.iter().any(|t| t.kind == asset_kind::VIEW);
    let (dep_sql, dep_params) = db_filter("database");
    let lineage = read_clickhouse_lineage(
        &mut api,
        &dep_sql,
        &dep_params,
        has_regular_views,
        work.query_history_lookback_in_seconds,
    )
    .await;
    #[cfg(test)]
    let restarts = DataCheckRestarts::new().without_sleep();
    #[cfg(not(test))]
    let restarts = DataCheckRestarts::new();
    let (extra_warnings, reported_checks, freshness_ages) =
        execute_checks_and_freshness_with_restarts(work, secrets, collected_at, &mut api, restarts)
            .await;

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
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

async fn read_clickhouse_dependency_lineage(
    api: &mut ClickHouseHttpClient,
    dep_sql: &str,
    dep_params: &[String],
    edges: &mut Vec<CollectedLineageEdge>,
    warnings: &mut Vec<String>,
) -> bool {
    let dep_res = api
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
        .await;
    let mv_res = if dep_res.is_ok() {
        api.query(
            &format!(
                "SELECT database, name, substring(create_table_query, 1, 4000) AS definition
                 FROM system.tables
                 WHERE {dep_sql} AND engine = 'MaterializedView'
                 LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
            ),
            dep_params,
            "reading materialized view lineage (system.tables)",
        )
        .await
    } else {
        Ok(Vec::new())
    };

    match (dep_res, mv_res) {
        (Ok(dep_rows), Ok(mv_rows)) => {
            let mut raw_edge_count = 0usize;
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
                    raw_edge_count += 1;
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
                            column_mappings: Vec::new(),
                        });
                    }
                }
            }
            for row in &mv_rows {
                let def = row.get("definition").as_text().unwrap_or_default();
                let db = row.get("database").as_text().unwrap_or_default();
                let name = row.get("name").as_text().unwrap_or_default();
                if let Some((to_schema, to_table)) =
                    read_clickhouse_materialized_view_target(&def, &db)
                {
                    raw_edge_count += 1;
                    if !db.is_empty()
                        && !name.is_empty()
                        && !to_table.is_empty()
                        && !(db == to_schema && name == to_table)
                    {
                        edges.push(CollectedLineageEdge {
                            source: VIEW_DEFINITION_SOURCE.to_string(),
                            upstream_database: None,
                            upstream_schema: db,
                            upstream_table: name,
                            downstream_schema: to_schema,
                            downstream_table: to_table,
                            seconds_since_seen: None,
                            seen_by: None,
                            column_mappings: Vec::new(),
                        });
                    }
                }
            }
            raw_edge_count < MAX_LINEAGE_EDGES_PER_COLLECTION
        }
        (Err(error), _) | (_, Err(error)) => {
            warnings.push(format!(
                "The lineage of views was left out: {}",
                utf16_prefix(&error.message, 200)
            ));
            false
        }
    }
}

async fn read_clickhouse_regular_view_lineage(
    api: &mut ClickHouseHttpClient,
    dep_sql: &str,
    dep_params: &[String],
    edges: &mut Vec<CollectedLineageEdge>,
    warnings: &mut Vec<String>,
) -> bool {
    let v_sql = clickhouse_view_definitions_sql(dep_sql, MAX_LINEAGE_EDGES_PER_COLLECTION);
    match api
        .query(
            &v_sql,
            dep_params,
            "reading view definitions (system.tables)",
        )
        .await
    {
        Ok(regular_rows) => {
            let count = regular_rows.len();
            let mut truncated_count = 0usize;
            let mut seen: HashSet<String> = HashSet::new();
            for row in &regular_rows {
                let mut trunc_map = Map::new();
                match row.get("is_truncated") {
                    Cell::Bool(b) => {
                        trunc_map.insert("is_truncated".to_string(), Value::Bool(*b));
                    }
                    Cell::Int(i) => {
                        trunc_map.insert("is_truncated".to_string(), Value::from(*i));
                    }
                    other => {
                        if let Some(txt) = other.as_text() {
                            trunc_map.insert("is_truncated".to_string(), Value::String(txt));
                        }
                    }
                }
                if is_clickhouse_view_definition_truncated(&trunc_map) {
                    truncated_count += 1;
                }
                let database = utf16_prefix(
                    js_trim(&row.get("database").as_text().unwrap_or_default()),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                let view_name = utf16_prefix(
                    js_trim(&row.get("name").as_text().unwrap_or_default()),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                let definition = row.get("definition").as_text().unwrap_or_default();
                if database.is_empty() || view_name.is_empty() || definition.is_empty() {
                    continue;
                }
                let sql = clickhouse_view_definition_sql(&definition);
                for table_ref in read_sql_tables_for_dialect(
                    sql,
                    &BiTableDefaults::default(),
                    SqlTableDialect::ClickHouse,
                ) {
                    let up_schema = table_ref.schema.unwrap_or_else(|| database.clone());
                    let up_table = table_ref.table;
                    let same_db = up_schema.eq_ignore_ascii_case(&database);
                    if same_db && up_table.eq_ignore_ascii_case(&view_name) {
                        continue;
                    }
                    let dedup =
                        format!("{up_schema}\0{up_table}\0{database}\0{view_name}").to_lowercase();
                    if !seen.insert(dedup) {
                        continue;
                    }
                    edges.push(CollectedLineageEdge {
                        source: VIEW_DEFINITION_SOURCE.to_string(),
                        upstream_database: (!same_db).then(|| up_schema.clone()),
                        upstream_schema: up_schema,
                        upstream_table: up_table,
                        downstream_schema: database.clone(),
                        downstream_table: view_name.clone(),
                        seconds_since_seen: None,
                        seen_by: None,
                        column_mappings: Vec::new(),
                    });
                }
            }
            let mut complete = count < MAX_LINEAGE_EDGES_PER_COLLECTION;
            if truncated_count > 0 {
                complete = false;
                warnings.push(format!(
                    "The lineage of {truncated_count} view(s) may be incomplete because their definition is longer than {CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS} characters."
                ));
            }
            edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
            complete
        }
        Err(error) => {
            warnings.push(format!(
                "The lineage of regular views was left out: {}",
                utf16_prefix(&error.message, 200)
            ));
            false
        }
    }
}

async fn read_clickhouse_insert_lineage(
    api: &mut ClickHouseHttpClient,
    lookback: u64,
    edges: &mut Vec<CollectedLineageEdge>,
    warnings: &mut Vec<String>,
) {
    let ins_sql = clickhouse_insert_lineage_sql(lookback, MAX_LINEAGE_EDGES_PER_COLLECTION);
    match api
        .query(&ins_sql, &[], "reading insert lineage (system.query_log)")
        .await
    {
        Ok(rows) => {
            for row in &rows {
                let query_text = row.get("query_text").as_text().unwrap_or_default();
                let current_db = row.get("current_database").as_text().unwrap_or_default();
                let Some((down_schema, down_table)) =
                    read_clickhouse_insert_target(&query_text, &current_db)
                else {
                    continue;
                };
                let tables_raw = row
                    .get("query_tables")
                    .as_text()
                    .or_else(|| row.get("tables").as_text())
                    .unwrap_or_default();
                let tables: Vec<String> = serde_json::from_str(&tables_raw).unwrap_or_default();
                let secs = read_count(row.get("seconds_since_seen"));
                let seen_by = row
                    .get("seen_by")
                    .as_text()
                    .map(|s| utf16_prefix(s.trim(), MAX_SEEN_BY_LENGTH).to_string())
                    .filter(|s| !s.is_empty());
                for text in tables {
                    let Some((up_schema, up_table)) =
                        read_clickhouse_name(&text, "").or_else(|| {
                            text.split_once('.')
                                .filter(|(s, t)| !s.is_empty() && !t.is_empty())
                                .map(|(s, t)| (s.to_string(), t.to_string()))
                        })
                    else {
                        continue;
                    };
                    if up_schema.is_empty()
                        || up_table.is_empty()
                        || (up_schema == down_schema && up_table == down_table)
                    {
                        continue;
                    }
                    edges.push(CollectedLineageEdge {
                        source: QUERY_HISTORY_SOURCE.to_string(),
                        upstream_database: None,
                        upstream_schema: up_schema,
                        upstream_table: up_table,
                        downstream_schema: down_schema.clone(),
                        downstream_table: down_table.clone(),
                        seconds_since_seen: secs,
                        seen_by: seen_by.clone(),
                        column_mappings: Vec::new(),
                    });
                }
            }
            edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
        }
        Err(error) => {
            warnings.push(format!(
                "Lineage from query history was left out (system.query_log could not be read): {}",
                utf16_prefix(&error.message, 200)
            ));
        }
    }
}

async fn read_clickhouse_lineage(
    api: &mut ClickHouseHttpClient,
    dep_sql: &str,
    dep_params: &[String],
    has_regular_views: bool,
    lookback: u64,
) -> Option<LineageRead> {
    let mut edges = Vec::new();
    let mut warnings = Vec::new();
    let mut is_view_lineage_complete =
        read_clickhouse_dependency_lineage(api, dep_sql, dep_params, &mut edges, &mut warnings)
            .await;

    if has_regular_views {
        let regular_complete = read_clickhouse_regular_view_lineage(
            api,
            dep_sql,
            dep_params,
            &mut edges,
            &mut warnings,
        )
        .await;
        is_view_lineage_complete = is_view_lineage_complete && regular_complete;
    }

    if lookback > 0 {
        read_clickhouse_insert_lineage(api, lookback, &mut edges, &mut warnings).await;
    }

    Some(LineageRead {
        edges,
        is_view_lineage_complete,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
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
        .map_err(|e| format!("client init failed: {e}"))?
        .without_sleep();

        let err = client
            .query("SELECT 1", &[], "running health check")
            .await
            .err()
            .ok_or("expected unreachable error")?;
        assert!(err.message.contains("ClickHouse could not be reached"));
        assert!(err.message.contains("running health check"));
        assert!(err.busy.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_check_restarts_once_after_exhausted_busy_retries_and_reports_restarted_after(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new().route(
            "/",
            post(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                    // First 3 tries exhaust DataSourceHttpRetry (HTTP 503); 4th try is the
                    // DataCheckRestarts restart and succeeds.
                    if n <= 3 {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Code: 202. DB::Exception: Too many simultaneous queries (TOO_MANY_SIMULTANEOUS_QUERIES)",
                        )
                            .into_response()
                    } else {
                        (StatusCode::OK, Json(json!({ "data": [{ "value": 7 }] }))).into_response()
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let connection =
            read_clickhouse_connection(&format!("http://default:secret@{addr}/default"))
                .map_err(|e| format!("parse conn: {e}"))?;
        let mut client = ClickHouseHttpClient::new(
            connection,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .await
        .map_err(|e| format!("init: {e}"))?
        .without_sleep();

        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-ch".to_string(),
            engine: Some("clickhouse".to_string()),
            probe_connection_variable: "CH_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![PlannedDataCheck {
                check_id: "chk-ch-1".to_string(),
                check_type: "null_rate".to_string(),
                is_segmented: false,
                sql: "SELECT 7 AS value".to_string(),
                params: Vec::new(),
                sample: None,
                limits: None,
            }],
            freshness_reads: Vec::new(),
            wait_when_busy: false,
            query_history_lookback_in_seconds: 0,
            watched_tables: Vec::new(),
            skipped_tables: None,
        };

        let (_, results, _) = execute_checks_and_freshness_with_restarts(
            &work,
            &["secret".to_string()],
            Utc::now(),
            &mut client,
            DataCheckRestarts::new().without_sleep(),
        )
        .await;
        let checks = results.ok_or("expected check results")?;
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].error, None);
        assert_eq!(checks[0].values.len(), 1);
        assert_eq!(checks[0].values[0].value, 7.0);
        assert!(
            checks[0]
                .restarted_after
                .as_deref()
                .is_some_and(|note| note.contains("HTTP 503")),
            "expected restarted_after note, got {:?}",
            checks[0].restarted_after
        );
        assert_eq!(hits.load(Ordering::SeqCst), 4);
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_probe_client_escapes_backslashes_and_control_chars_in_query_params(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let connection = read_clickhouse_connection("http://default:secret@127.0.0.1:8123/default")
            .map_err(|e| format!("parse conn: {e}"))?;
        let client = ClickHouseHttpClient::new(
            connection,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .await
        .map_err(|e| format!("init: {e}"))?;
        let url = client
            .url(&[
                r"\bfoo\b".to_string(),
                r"C:\temp".to_string(),
                r"^C:\\temp$".to_string(),
                r"a\".to_string(),
                "a\tb\nc\rd\0e".to_string(),
            ])
            .map_err(|e| format!("url: {e}"))?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(
            params.get("param_p1").map(String::as_str),
            Some(r"\\bfoo\\b")
        );
        assert_eq!(
            params.get("param_p2").map(String::as_str),
            Some(r"C:\\temp")
        );
        assert_eq!(
            params.get("param_p3").map(String::as_str),
            Some(r"^C:\\\\temp$")
        );
        assert_eq!(params.get("param_p4").map(String::as_str), Some(r"a\\"));
        assert_eq!(
            params.get("param_p5").map(String::as_str),
            Some(r"a\tb\nc\rd\0e")
        );
        Ok(())
    }
}
