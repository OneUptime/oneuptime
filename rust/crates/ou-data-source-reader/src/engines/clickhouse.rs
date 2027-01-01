//! ClickHouse collector over its HTTP interface (Node's `ClickHouseHttpApi.ts` and
//! `ClickHouseCatalog` in `TableHealthCollector.ts` at `9d77202ce4e`).

pub use crate::clickhouse::read_clickhouse_name;
use crate::clickhouse::{
    clickhouse_insert_lineage_sql, clickhouse_view_definition_sql, clickhouse_view_definitions_sql,
    escape_clickhouse_param, is_clickhouse_view_definition_truncated,
    read_clickhouse_insert_target, read_clickhouse_materialized_view_target,
    CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS,
};
use crate::engines::http::{
    busy_of_exchange, failed_answer_error, read_error_code, read_request_id_header,
    unreached_error, DataSourceHttpRetry, EngineError, FailedAnswer,
};
pub use crate::engines::http::{
    classify_clickhouse_answer, read_clickhouse_exception, ClickHouseException,
};
use crate::engines::{
    clamp_utf16, data_table_key, extract_sql_tables_for_dialect, js_trim, json_map_to_row,
    read_column_row, read_count_cell, read_lineage_row, read_lookback, read_text_cell,
    read_view_lineage, CatalogRead, CatalogSession, CheckLimits, CollectedLineageEdge,
    EngineCollectOptions, LineageRead, RawColumn, RawTable, MAX_IDENTIFIER_LENGTH,
    MAX_LINEAGE_EDGES_PER_COLLECTION, MAX_TABLES_PER_COLLECTION,
};
use crate::sql_tables::SqlTableDialect;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use http::Method;
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::{ConnectorTransport, HttpBody, HttpRequest};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Statement timeout in seconds on ClickHouse.
pub const CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS: u64 = 30;
const SECURE_PORT: u16 = 8443;
const PLAIN_PORT: u16 = 8123;
const NATIVE_PORTS: [u16; 2] = [9000, 9440];
const CLICKHOUSE_SYSTEM_DATABASES: &str = "('system', 'INFORMATION_SCHEMA', 'information_schema')";

const CLICKHOUSE_FOREIGN_ENGINES: &[&str] = &[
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

/// Parsed ClickHouse HTTP connection (`ClickHouseConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct ClickHouseConnection {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: Option<String>,
}

impl std::fmt::Debug for ClickHouseConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseConnection")
            .field("secure", &self.secure)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return host[1..host.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'));
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_valid_database(db: &str) -> bool {
    !db.is_empty()
        && db.len() <= 240
        && !db
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '`' | '"' | '\\'))
}

fn read_secure(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn percent_decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

fn from_url(value: &str) -> Option<Map<String, Value>> {
    let url = url::Url::parse(value).ok()?;
    let scheme = url.scheme().to_ascii_lowercase();
    let database = {
        let path_db = percent_decode(
            url.path()
                .trim_start_matches('/')
                .split('/')
                .next()
                .unwrap_or_default(),
        );
        if !path_db.is_empty() {
            path_db
        } else {
            url.query_pairs()
                .find_map(|(k, v)| (k == "database").then(|| v.into_owned()))
                .unwrap_or_default()
        }
    };
    let secure_param = url
        .query_pairs()
        .find_map(|(k, v)| (k == "secure").then(|| v.into_owned()))
        .unwrap_or_default();
    let secure = match scheme.as_str() {
        "https" | "clickhouses" => Value::Bool(true),
        "http" => Value::Bool(false),
        _ => Value::String(secure_param),
    };
    let mut map = Map::new();
    map.insert(
        "host".to_string(),
        Value::String(url.host_str().unwrap_or_default().to_string()),
    );
    map.insert(
        "port".to_string(),
        Value::String(url.port().map(|p| p.to_string()).unwrap_or_default()),
    );
    map.insert(
        "user".to_string(),
        Value::String(percent_decode(url.username())),
    );
    map.insert(
        "password".to_string(),
        Value::String(percent_decode(url.password().unwrap_or_default())),
    );
    map.insert("database".to_string(), Value::String(database));
    map.insert("secure".to_string(), secure);
    Some(map)
}

fn has_url_scheme(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn is_clickhouse_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("clickhouse://")
        || lower.starts_with("clickhouses://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
}

/// Parses a ClickHouse connection string (URL or JSON) (`readClickHouseConnection`).
pub fn read_clickhouse_connection(value: &str) -> Result<ClickHouseConnection, String> {
    let text = value.trim();
    let raw: Map<String, Value> = if text.starts_with('{') {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(json)) => {
                let host = json
                    .get("host")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let mut merged = if has_url_scheme(&host) {
                    from_url(&host).unwrap_or_default()
                } else {
                    let mut m = Map::new();
                    m.insert("host".to_string(), Value::String(host));
                    m
                };
                for key in ["port", "user", "username", "password", "database", "secure"] {
                    if let Some(val) = json.get(key) {
                        if !val.is_null() && val.as_str() != Some("") {
                            merged.insert(key.to_string(), val.clone());
                        }
                    }
                }
                merged
            }
            _ => Map::new(),
        }
    } else if is_clickhouse_url(text) {
        from_url(text).unwrap_or_default()
    } else {
        Map::new()
    };

    let host = raw
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let explicit_port = match raw.get("port") {
        Some(Value::Number(n)) => n.as_u64().and_then(|p| u16::try_from(p).ok()).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u16>().unwrap_or(0),
        _ => 0,
    };
    let secure_flag = read_secure(raw.get("secure"));
    let secure = secure_flag.unwrap_or(explicit_port == SECURE_PORT || explicit_port == 443);
    let port = if explicit_port > 0 {
        explicit_port
    } else if secure {
        SECURE_PORT
    } else {
        PLAIN_PORT
    };
    let database = raw
        .get("database")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();

    if !is_valid_host(&host) {
        return Err("The ClickHouse connection needs the server's host, such as clickhouse://reader:password@abc123.us-east-1.aws.clickhouse.cloud:8443/default.".to_string());
    }
    if NATIVE_PORTS.contains(&port) {
        return Err(format!(
            "Port {port} is ClickHouse's native protocol; OneUptime reads over HTTP: use port 8443 with TLS, or 8123 without."
        ));
    }
    if !database.is_empty() && !is_valid_database(&database) {
        return Err("The ClickHouse connection names a database that is not one.".to_string());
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
        database: (!database.is_empty()).then_some(database),
    })
}

/// Appends `FORMAT JSON` if the statement doesn't already declare a format.
fn with_json_format(statement: &str) -> String {
    let trimmed = statement.trim().trim_end_matches(';').trim_end();
    if trimmed.to_ascii_uppercase().ends_with("FORMAT JSON") {
        trimmed.to_string()
    } else {
        format!("{trimmed}\nFORMAT JSON")
    }
}

/// ClickHouse HTTP client (`ClickHouseHttpApi`).
pub struct ClickHouseHttpApi {
    connection: ClickHouseConnection,
    retry: DataSourceHttpRetry,
    /// `Some(1)` tries `readonly=1` first (blocking inline `SETTINGS` inside queries),
    /// falling back to `Some(2)` if the ClickHouse profile already forces `readonly=2`,
    /// or `None` if the profile forbids setting `readonly`.
    readonly_mode: Option<u8>,
    /// Whether `max_execution_time` is attached independently of `readonly`.
    has_execution_timeout: bool,
    /// Whether the profile's supported settings have already been probed via static `SELECT 1`.
    readonly_probed: bool,
}

impl ClickHouseHttpApi {
    pub fn new(connection: ClickHouseConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_clickhouse_answer, "ClickHouse"),
            readonly_mode: Some(1),
            has_execution_timeout: true,
            readonly_probed: false,
        }
    }

    fn secrets(&self) -> Vec<String> {
        let mut secrets = Vec::new();
        if !self.connection.password.is_empty() {
            secrets.push(format!(
                "{}:{}",
                self.connection.user, self.connection.password
            ));
            secrets.push(self.connection.password.clone());
        }
        secrets
    }

    fn base_url(&self) -> String {
        let scheme = if self.connection.secure {
            "https"
        } else {
            "http"
        };
        format!(
            "{scheme}://{}:{}/",
            self.connection.host, self.connection.port
        )
    }

    fn auth_header(&self) -> String {
        let encoded = STANDARD.encode(format!(
            "{}:{}",
            self.connection.user, self.connection.password
        ));
        format!("Basic {encoded}")
    }

    pub async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        self.query_with_fallback(statement, params, operation, true)
            .await
    }

    /// Runs a user-supplied custom SQL statement without ever letting errors from the user's
    /// SQL downgrade `readonly_mode` or `max_execution_time` (probes static `SELECT 1` first).
    pub async fn query_user_sql(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        if !self.readonly_probed {
            let _ = self
                .query_with_fallback("SELECT 1", &[], "probing ClickHouse settings", true)
                .await;
            self.readonly_probed = true;
        }
        // The check lets a query set how it is read (`SETTINGS final = 1`), which `readonly=1`
        // refuses. `readonly=2` still holds it to reading.
        let sets_something = statement.to_ascii_lowercase().contains("settings");
        if sets_something && self.readonly_mode == Some(1) {
            self.readonly_mode = Some(2);
            let answer = self
                .query_with_fallback(statement, params, operation, false)
                .await;
            self.readonly_mode = Some(1);
            return answer;
        }
        self.query_with_fallback(statement, params, operation, false)
            .await
    }

    async fn query_with_fallback(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
        allow_settings_fallback: bool,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        loop {
            let mode = self.readonly_mode;
            let with_timeout = self.has_execution_timeout;
            match self
                .execute_once(statement, params, operation, mode, with_timeout)
                .await
            {
                Ok(rows) => {
                    self.readonly_probed = true;
                    return Ok(rows);
                }
                Err((err, exc_code, exc_msg))
                    if allow_settings_fallback
                        && is_authoritative_setting_refusal(exc_code, &exc_msg) =>
                {
                    let lower = exc_msg.to_ascii_lowercase();
                    if mode.is_some()
                        && (lower.contains("'readonly'")
                            || (exc_code == Some(164) && !lower.contains("max_execution_time")))
                    {
                        self.readonly_mode = match mode {
                            Some(1) => Some(2),
                            _ => None,
                        };
                    } else if with_timeout {
                        self.has_execution_timeout = false;
                    } else if mode.is_some() {
                        self.readonly_mode = match mode {
                            Some(1) => Some(2),
                            _ => None,
                        };
                    } else {
                        return Err(err);
                    }
                }
                Err((err, _, _)) => return Err(err),
            }
        }
    }

    async fn execute_once(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
        readonly_mode: Option<u8>,
        has_execution_timeout: bool,
    ) -> Result<Vec<Map<String, Value>>, (EngineError, Option<i64>, String)> {
        let mut query_pairs: Vec<(String, String)> = Vec::new();
        if let Some(readonly) = readonly_mode {
            query_pairs.push(("readonly".to_string(), readonly.to_string()));
        }
        if has_execution_timeout {
            query_pairs.push((
                "max_execution_time".to_string(),
                CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS.to_string(),
            ));
        }
        if let Some(db) = &self.connection.database {
            query_pairs.push(("database".to_string(), db.clone()));
        }
        for (idx, value) in params.iter().enumerate() {
            query_pairs.push((
                format!("param_p{}", idx + 1),
                escape_clickhouse_param(value),
            ));
        }
        let query_string: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&query_pairs)
            .finish();
        let url = if query_string.is_empty() {
            self.base_url()
        } else {
            format!("{}?{query_string}", self.base_url())
        };
        let body = with_json_format(statement);
        let auth = self.auth_header();
        let timeout = Duration::from_secs(CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS + 15);
        let secrets = self.secrets();

        let exchange = self
            .retry
            .exchange(true, true, |_| {
                let mut req = HttpRequest::new(Method::POST, url.clone(), timeout)
                    .header("Authorization", auth.clone())
                    .header("Accept", "application/json")
                    .header("Content-Type", "text/plain; charset=utf-8");
                req.body = Some(HttpBody::Text(body.clone()));
                async move { Ok(req) }
            })
            .await
            .map_err(|err| {
                (
                    unreached_error("ClickHouse", operation, &err.message, &secrets),
                    None,
                    String::new(),
                )
            })?;

        let response = &exchange.response;
        if response.status >= 400 {
            let exception = read_clickhouse_exception(response);
            let error_code = exception
                .name
                .clone()
                .or_else(|| exception.code.map(|c| c.to_string()))
                .and_then(|c| read_error_code(Some(&Value::String(c))));
            let request_id = read_request_id_header(response, &["x-clickhouse-query-id"]);
            let busy = busy_of_exchange(
                &exchange,
                error_code.clone(),
                chrono::Utc::now().timestamp_millis(),
            );
            return Err((
                failed_answer_error(&FailedAnswer {
                    provider: "ClickHouse",
                    status_code: response.status,
                    error_code: error_code.as_deref(),
                    operation,
                    message: &exception.message,
                    attempts: exchange.attempts,
                    request_id: request_id.as_deref(),
                    request_id_label: Some("Query ID"),
                    refused_who: Some("the login"),
                    refused_advice: None,
                    is_refusal: false,
                    secrets: &secrets,
                    busy,
                }),
                exception.code,
                exception.message,
            ));
        }

        let parsed: Value = serde_json::from_str(&response.body_text).map_err(|_| {
            (
                EngineError::plain("ClickHouse did not answer with rows."),
                None,
                String::new(),
            )
        })?;
        let data = parsed
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                (
                    EngineError::plain("ClickHouse did not answer with rows."),
                    None,
                    String::new(),
                )
            })?;
        Ok(data
            .iter()
            .filter_map(|item| item.as_object().cloned())
            .collect())
    }
}

/// Returns `true` only for authoritative ClickHouse settings-refusal codes (`164` READONLY or
/// `452` SETTING_CONSTRAINT_VIOLATION) accompanied by ClickHouse's setting-modification message,
/// rejecting user-controlled exception codes such as `395` (`throwIf`).
fn is_authoritative_setting_refusal(code: Option<i64>, message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    match code {
        Some(164) => lower.contains("in readonly mode") || lower.contains("(readonly)"),
        Some(452) => true,
        None => lower.starts_with("cannot modify") && lower.contains("in readonly mode"),
        Some(_) => false,
    }
}

/// ClickHouse table kind (`readClickHouseKind`).
pub fn read_clickhouse_kind(engine: &str, name: &str) -> Option<&'static str> {
    if name.starts_with(".inner") || engine == "Dictionary" {
        return None;
    }
    if matches!(engine, "View" | "LiveView") {
        return Some("View");
    }
    if engine == "MaterializedView" {
        return Some("Materialized View");
    }
    if CLICKHOUSE_FOREIGN_ENGINES.contains(&engine) {
        return Some("Foreign Table");
    }
    Some("Table")
}

/// Parses `INSERT INTO [TABLE] db.table ...` target (`readInsertTarget`).
pub fn read_insert_target(query: &str, current_database: &str) -> Option<(String, String)> {
    read_clickhouse_insert_target(query, current_database)
}

/// Parses `CREATE MATERIALIZED VIEW db.view [ON CLUSTER ...] TO db.table` target
/// (`readMaterializedViewTarget`).
pub fn read_materialized_view_target(
    definition: &str,
    view_database: &str,
) -> Option<(String, String)> {
    read_clickhouse_materialized_view_target(definition, view_database)
}

/// Extracts `INSERT ... SELECT` lineage from `system.query_log` rows.
pub fn read_clickhouse_insert_lineage(rows: &[Map<String, Value>]) -> Vec<CollectedLineageEdge> {
    let mut edges = Vec::new();
    for row in rows {
        let query_text = row
            .get("query_text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let current_db = row
            .get("current_database")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some((down_schema, down_table)) = read_insert_target(query_text, current_db) else {
            continue;
        };
        let Some(tables) = row
            .get("query_tables")
            .or_else(|| row.get("tables"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for name in tables {
            let Some(text) = name.as_str() else {
                continue;
            };
            let Some((up_schema, up_table)) = read_clickhouse_name(text, "").or_else(|| {
                text.split_once('.')
                    .filter(|(s, t)| !s.is_empty() && !t.is_empty())
                    .map(|(s, t)| (s.to_string(), t.to_string()))
            }) else {
                continue;
            };
            if up_schema.is_empty() || up_table.is_empty() {
                continue;
            }
            let mut edge_map = Map::new();
            edge_map.insert("upstream_schema".to_string(), Value::String(up_schema));
            edge_map.insert("upstream_table".to_string(), Value::String(up_table));
            edge_map.insert(
                "downstream_schema".to_string(),
                Value::String(down_schema.clone()),
            );
            edge_map.insert(
                "downstream_table".to_string(),
                Value::String(down_table.clone()),
            );
            if let Some(secs) = row.get("seconds_since_seen") {
                edge_map.insert("seconds_since_seen".to_string(), secs.clone());
            }
            if let Some(seen_by) = row.get("seen_by") {
                edge_map.insert("seen_by".to_string(), seen_by.clone());
            }
            if let Some(edge) = read_lineage_row(&json_map_to_row(&edge_map), "Query History") {
                edges.push(edge);
            }
        }
    }
    edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
    edges
}

/// Extracts view lineage from regular ClickHouse views (`as_select` or legacy `CREATE VIEW ... AS`).
pub fn read_clickhouse_view_lineage(rows: &[Map<String, Value>]) -> Vec<CollectedLineageEdge> {
    let mut edges = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows {
        let database = row
            .get("database")
            .and_then(Value::as_str)
            .map(|s| clamp_utf16(js_trim(s), MAX_IDENTIFIER_LENGTH).into_owned())
            .unwrap_or_default();
        let view_name = row
            .get("name")
            .and_then(Value::as_str)
            .map(|s| clamp_utf16(js_trim(s), MAX_IDENTIFIER_LENGTH).into_owned())
            .unwrap_or_default();
        let definition = row
            .get("definition")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if database.is_empty() || view_name.is_empty() || definition.is_empty() {
            continue;
        }
        let sql = clickhouse_view_definition_sql(definition);
        for table_ref in extract_sql_tables_for_dialect(sql, SqlTableDialect::ClickHouse) {
            let up_schema = table_ref.schema.unwrap_or_else(|| database.clone());
            let up_table = table_ref.table;
            let same_db = up_schema.eq_ignore_ascii_case(&database);
            if same_db && up_table.eq_ignore_ascii_case(&view_name) {
                continue;
            }
            let dedup = format!("{up_schema}\0{up_table}\0{database}\0{view_name}").to_lowercase();
            if !seen.insert(dedup) {
                continue;
            }
            let mut edge_map = Map::new();
            if !same_db {
                edge_map.insert(
                    "upstream_database".to_string(),
                    Value::String(up_schema.clone()),
                );
            }
            edge_map.insert("upstream_schema".to_string(), Value::String(up_schema));
            edge_map.insert("upstream_table".to_string(), Value::String(up_table));
            edge_map.insert(
                "downstream_schema".to_string(),
                Value::String(database.clone()),
            );
            edge_map.insert(
                "downstream_table".to_string(),
                Value::String(view_name.clone()),
            );
            if let Some(edge) = read_lineage_row(&json_map_to_row(&edge_map), "View Definition") {
                edges.push(edge);
            }
        }
    }
    edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
    edges
}

/// ClickHouse catalog session (`ClickHouseCatalog`).
pub struct ClickHouseCatalog {
    api: ClickHouseHttpApi,
    database: Option<String>,
    has_regular_views: bool,
}

impl ClickHouseCatalog {
    pub async fn open(
        connection_string: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection =
            read_clickhouse_connection(connection_string).map_err(EngineError::plain)?;
        let database = connection.database.clone();
        let mut session = Self {
            api: ClickHouseHttpApi::new(connection, transport),
            database,
            has_regular_views: false,
        };
        session
            .api
            .query("SELECT 1 AS reachable", &[], "checking the connection")
            .await?;
        Ok(session)
    }

    fn database_filter(&self, column: &str) -> (String, Vec<String>) {
        match &self.database {
            Some(db) => (format!("{column} = {{p1:String}}"), vec![db.clone()]),
            None => (
                format!("{column} NOT IN {CLICKHOUSE_SYSTEM_DATABASES}"),
                Vec::new(),
            ),
        }
    }

    async fn read_times(
        &mut self,
        options: &EngineCollectOptions,
        warnings: &mut Vec<String>,
    ) -> HashMap<String, u64> {
        let lookback = read_lookback(options);
        let mut times = HashMap::new();
        if lookback == 0 {
            return times;
        }
        let sql = format!(
            "SELECT full_name, dateDiff('second', max(event_time), now()) AS seconds_since_read
             FROM system.query_log
             ARRAY JOIN tables AS full_name
             WHERE event_date >= toDate(now() - INTERVAL {lookback} SECOND)
               AND event_time > now() - INTERVAL {lookback} SECOND
               AND type = 'QueryFinish' AND query_kind = 'Select' AND user != currentUser()
             GROUP BY full_name
             LIMIT {}",
            MAX_TABLES_PER_COLLECTION * 2
        );
        match self
            .api
            .query(
                &sql,
                &[],
                "reading when tables were read (system.query_log)",
            )
            .await
        {
            Ok(rows) => {
                for row_map in rows {
                    let row = json_map_to_row(&row_map);
                    let name = read_text_cell(row.get("full_name"), MAX_IDENTIFIER_LENGTH * 2);
                    if let (Some((s, t)), Some(secs)) = (
                        name.split_once('.').filter(|(s, _)| !s.is_empty()),
                        read_count_cell(row.get("seconds_since_read")),
                    ) {
                        times.insert(data_table_key(s, t), secs);
                    }
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "When each table was last read was left out (system.query_log could not be read): {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }
        times
    }
}

#[async_trait]
impl CatalogSession for ClickHouseCatalog {
    async fn read(&mut self, options: &EngineCollectOptions) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let (filter_sql, filter_params) = self.database_filter("t.database");
        let tables_sql = |with_parts: bool| {
            let parts_cols = if with_parts {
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
                        t.total_rows AS total_rows, t.total_bytes AS total_bytes{parts_cols}
                 FROM system.tables AS t
                 {parts_join}
                 WHERE {filter_sql} AND t.is_temporary = 0
                 ORDER BY t.database, t.name
                 LIMIT {}",
                options.max_tables
            )
        };
        let rows = match self
            .api
            .query(
                &tables_sql(true),
                &filter_params,
                "listing the tables (system.tables, system.parts)",
            )
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                let fallback = self
                    .api
                    .query(
                        &tables_sql(false),
                        &filter_params,
                        "listing the tables (system.tables)",
                    )
                    .await?;
                warnings.push(format!(
                    "Inserts are seen by a table's rows alone (system.parts could not be read): {}",
                    clamp_utf16(&error.message, 200)
                ));
                fallback
            }
        };

        let mut inserted_ago: HashMap<String, u64> = HashMap::new();
        let (part_filter_sql, part_filter_params) = self.database_filter("database");
        let part_log_sql = format!(
            "SELECT database AS table_schema, table AS table_name,
                    dateDiff('second', max(event_time), now()) AS seconds_since_change
             FROM system.part_log
             WHERE event_date >= yesterday() AND event_type = 'NewPart' AND {part_filter_sql}
             GROUP BY database, table"
        );
        if let Ok(part_rows) = self
            .api
            .query(
                &part_log_sql,
                &part_filter_params,
                "reading insert times (system.part_log)",
            )
            .await
        {
            for row_map in part_rows {
                let row = json_map_to_row(&row_map);
                if let Some(secs) = read_count_cell(row.get("seconds_since_change")) {
                    let s = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
                    let t = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
                    inserted_ago.insert(data_table_key(&s, &t), secs);
                }
            }
        }

        let read_ago = self.read_times(options, &mut warnings).await;
        let mut tables = Vec::new();
        for row_map in rows {
            let row = json_map_to_row(&row_map);
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            let engine = read_text_cell(row.get("engine"), 100);
            let Some(kind) = read_clickhouse_kind(&engine, &name) else {
                continue;
            };
            if schema.is_empty() || name.is_empty() {
                continue;
            }
            let key = data_table_key(&schema, &name);
            let has_parts =
                !read_text_cell(row.get("parts_table"), MAX_IDENTIFIER_LENGTH).is_empty();
            let holds_rows = matches!(kind, "Table" | "Materialized View");
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: holds_rows
                    .then(|| read_count_cell(row.get("total_rows")))
                    .flatten(),
                size_in_bytes: holds_rows
                    .then(|| read_count_cell(row.get("total_bytes")))
                    .flatten(),
                write_count: has_parts
                    .then(|| read_count_cell(row.get("write_count")))
                    .flatten(),
                seconds_since_change: inserted_ago.get(&key).copied(),
                read_count: None,
                seconds_since_read: read_ago.get(&key).copied(),
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let mut columns: Vec<RawColumn> = Vec::new();
        let (col_filter_sql, col_filter_params) = self.database_filter("database");
        let col_sql = format!(
            "SELECT database AS table_schema, table AS table_name, name AS column_name,
                    type AS data_type, position AS ordinal_position,
                    if(startsWith(type, 'Nullable(') OR startsWith(type, 'LowCardinality(Nullable('), 'YES', 'NO') AS is_nullable
             FROM system.columns
             WHERE {col_filter_sql}
             ORDER BY database, table, position
             LIMIT {}",
            options.max_columns
        );
        match self
            .api
            .query(
                &col_sql,
                &col_filter_params,
                "reading the columns (system.columns)",
            )
            .await
        {
            Ok(col_rows) => {
                for row_map in col_rows {
                    let row = json_map_to_row(&row_map);
                    if let Some(col) = read_column_row(&row) {
                        columns.push(col);
                    }
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "Columns were left out (system.columns could not be read): {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }

        self.has_regular_views = tables.iter().any(|t| t.kind == "View");
        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            ..CatalogRead::default()
        })
    }

    async fn read_lineage(
        &mut self,
        options: &EngineCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        let (filter_sql, filter_params) = self.database_filter("database");
        let mut views = read_view_lineage(|| async {
            let mut edges: Vec<Row> = Vec::new();
            let dep_sql = format!(
                "SELECT database, name, dependencies_database, dependencies_table
                 FROM system.tables
                 WHERE {filter_sql} AND length(dependencies_table) > 0
                 LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
            );
            for row_map in self
                .api
                .query(
                    &dep_sql,
                    &filter_params,
                    "reading view lineage (system.tables)",
                )
                .await?
            {
                let dbs = row_map
                    .get("dependencies_database")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let deps = row_map
                    .get("dependencies_table")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let up_db = row_map.get("database").cloned().unwrap_or(Value::Null);
                let up_name = row_map.get("name").cloned().unwrap_or(Value::Null);
                for (idx, dep) in deps.into_iter().enumerate() {
                    let down_db = dbs.get(idx).cloned().unwrap_or_else(|| up_db.clone());
                    let mut m = Map::new();
                    m.insert("upstream_schema".to_string(), up_db.clone());
                    m.insert("upstream_table".to_string(), up_name.clone());
                    m.insert("downstream_schema".to_string(), down_db);
                    m.insert("downstream_table".to_string(), dep);
                    edges.push(json_map_to_row(&m));
                }
            }
            let mv_sql = format!(
                "SELECT database, name, substring(create_table_query, 1, 4000) AS definition
                 FROM system.tables
                 WHERE {filter_sql} AND engine = 'MaterializedView'
                 LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
            );
            for row_map in self
                .api
                .query(
                    &mv_sql,
                    &filter_params,
                    "reading materialized view lineage (system.tables)",
                )
                .await?
            {
                let def = row_map
                    .get("definition")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let db = row_map
                    .get("database")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some((to_schema, to_table)) = read_materialized_view_target(def, db) {
                    let mut m = Map::new();
                    m.insert("upstream_schema".to_string(), Value::String(db.to_string()));
                    m.insert(
                        "upstream_table".to_string(),
                        row_map.get("name").cloned().unwrap_or(Value::Null),
                    );
                    m.insert("downstream_schema".to_string(), Value::String(to_schema));
                    m.insert("downstream_table".to_string(), Value::String(to_table));
                    edges.push(json_map_to_row(&m));
                }
            }
            Ok(edges)
        })
        .await;

        if self.has_regular_views {
            let (v_filter_sql, v_filter_params) = self.database_filter("database");
            let v_sql =
                clickhouse_view_definitions_sql(&v_filter_sql, MAX_LINEAGE_EDGES_PER_COLLECTION);
            match self
                .api
                .query(
                    &v_sql,
                    &v_filter_params,
                    "reading view definitions (system.tables)",
                )
                .await
            {
                Ok(regular_rows) => {
                    let count = regular_rows.len();
                    let truncated_count = regular_rows
                        .iter()
                        .filter(|row| is_clickhouse_view_definition_truncated(row))
                        .count();
                    if truncated_count > 0 {
                        views.is_view_lineage_complete = false;
                        views.warnings.push(format!(
                            "The lineage of {truncated_count} view(s) may be incomplete because their definition is longer than {CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS} characters."
                        ));
                    }
                    views
                        .edges
                        .extend(read_clickhouse_view_lineage(&regular_rows));
                    views.edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
                    views.is_view_lineage_complete =
                        views.is_view_lineage_complete && count < MAX_LINEAGE_EDGES_PER_COLLECTION;
                }
                Err(error) => {
                    views.is_view_lineage_complete = false;
                    views.warnings.push(format!(
                        "The lineage of regular views was left out: {}",
                        clamp_utf16(&error.message, 200)
                    ));
                }
            }
        }

        let lookback = read_lookback(options);
        if lookback == 0 {
            return Ok(views);
        }
        let ins_sql = clickhouse_insert_lineage_sql(lookback, MAX_LINEAGE_EDGES_PER_COLLECTION);
        match self
            .api
            .query(&ins_sql, &[], "reading insert lineage (system.query_log)")
            .await
        {
            Ok(rows) => {
                views.edges.extend(read_clickhouse_insert_lineage(&rows));
                Ok(views)
            }
            Err(error) => {
                views.warnings.push(format!(
                    "Lineage from query history was left out (system.query_log could not be read): {}",
                    clamp_utf16(&error.message, 200)
                ));
                Ok(views)
            }
        }
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self
            .api
            .query_user_sql(sql, params, "running a check")
            .await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }

    async fn close(self: Box<Self>) {}
}

impl std::fmt::Debug for ClickHouseHttpApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseHttpApi")
            .field("host", &self.connection.host)
            .field("port", &self.connection.port)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ClickHouseCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::MAX_PROVIDER_MESSAGE_LENGTH;
    use ou_http_kit::AllowlistEntry;
    use ou_security_connectors::testing::{answer, timed_out, with_header, FakeApi};
    use ou_security_connectors::transport::{GuardedTransport, HttpResponse};
    use ou_testkit::{or_skip, run_detached, unique_name, ClickHouseServer};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::time::Instant;

    #[test]
    fn parses_clickhouse_connections_and_rejects_native_ports() {
        let conn = read_clickhouse_connection(
            "clickhouse://reader:pass@abc.clickhouse.cloud:8443/analytics",
        );
        assert_eq!(
            conn,
            Ok(ClickHouseConnection {
                secure: true,
                host: "abc.clickhouse.cloud".to_string(),
                port: 8443,
                user: "reader".to_string(),
                password: "pass".to_string(),
                database: Some("analytics".to_string()),
            })
        );
        assert!(read_clickhouse_connection("clickhouse://u:p@host:9000/db").is_err());
    }

    #[test]
    fn parses_clickhouse_insert_and_materialized_view_targets() {
        assert_eq!(
            read_insert_target(
                "INSERT INTO analytics.daily_orders SELECT * FROM raw.orders",
                "default"
            ),
            Some(("analytics".to_string(), "daily_orders".to_string()))
        );
        assert_eq!(
            read_materialized_view_target(
                "CREATE MATERIALIZED VIEW analytics.mv_orders TO analytics.rollup AS SELECT * FROM raw.orders",
                "analytics"
            ),
            Some(("analytics".to_string(), "rollup".to_string()))
        );
    }

    #[test]
    fn parses_clickhouse_exception_code_and_name() {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("x-clickhouse-exception-code".to_string(), "202".to_string());
        let resp = HttpResponse::new(
            429,
            "Code: 202. DB::Exception: Too many simultaneous queries. (TOO_MANY_SIMULTANEOUS_QUERIES) (version 24.3.1)",
            headers,
        );
        let exc = read_clickhouse_exception(&resp);
        assert_eq!(exc.code, Some(202));
        assert_eq!(exc.name.as_deref(), Some("TOO_MANY_SIMULTANEOUS_QUERIES"));
        assert_eq!(exc.message, "Too many simultaneous queries.");
        assert!(classify_clickhouse_answer(&resp).is_some());
    }

    #[test]
    fn debug_redacts_password() {
        let conn = ClickHouseConnection {
            secure: true,
            host: "abc.clickhouse.cloud".to_string(),
            port: 8443,
            user: "reader".to_string(),
            password: "SUPER_SECRET_CH_PASSWORD".to_string(),
            database: Some("analytics".to_string()),
        };
        let rendered = format!("{conn:?}");
        assert!(rendered.contains("abc.clickhouse.cloud"));
        assert!(!rendered.contains("SUPER_SECRET_CH_PASSWORD"));
    }

    #[tokio::test]
    async fn covers_clickhouse_connection_parsing_exceptions_retries_and_catalog_flows() {
        // JSON connection with URL host, numeric & string secure flags, IPv6 host, invalid DB/host.
        let j = read_clickhouse_connection(
            r#"{"host":"https://reader:pw@ch.example.com:8443/analytics","database":"override_db","secure":"true"}"#,
        );
        assert!(j.is_ok());
        if let Ok(c) = j {
            assert!(c.secure);
            assert_eq!(c.port, 8443);
            assert_eq!(c.database.as_deref(), Some("override_db"));
        }
        let v6 = read_clickhouse_connection("http://[::1]:8123/?database=logs");
        assert!(v6.is_ok());
        if let Ok(c) = v6 {
            assert!(!c.secure);
            assert_eq!(c.host, "[::1]");
            assert_eq!(c.database.as_deref(), Some("logs"));
        }
        assert_eq!(read_secure(Some(&json!(1))), Some(true));
        assert_eq!(read_secure(Some(&json!(0))), Some(false));
        assert_eq!(read_secure(Some(&json!(2))), None);
        assert_eq!(read_secure(Some(&json!("no"))), Some(false));
        assert_eq!(read_secure(Some(&json!("maybe"))), None);
        assert!(read_clickhouse_connection("not-a-url").is_err());
        assert!(
            read_clickhouse_connection(r#"{"host":"ch.example.com","database":"bad db"}"#).is_err()
        );
        assert!(read_clickhouse_connection(r#"{"host":"bad host!"}"#).is_err());

        // Exception & retry classification across codes 202, 210, 429, 502, 503, 504.
        assert!(classify_clickhouse_answer(&HttpResponse::new(200, "", BTreeMap::new())).is_none());
        assert!(
            classify_clickhouse_answer(&HttpResponse::new(503, "down", BTreeMap::new())).is_some()
        );
        assert!(
            classify_clickhouse_answer(&HttpResponse::new(429, "limit", BTreeMap::new())).is_some()
        );
        assert!(
            classify_clickhouse_answer(&HttpResponse::new(502, "bad gw", BTreeMap::new()))
                .is_some()
        );
        let net_exc = HttpResponse::new(
            500,
            "Code: 210. DB::Exception: Net fail (NETWORK_ERROR)",
            BTreeMap::new(),
        );
        assert!(classify_clickhouse_answer(&net_exc).is_some());
        assert_eq!(
            with_json_format("SELECT 1 FORMAT JSON;"),
            "SELECT 1 FORMAT JSON"
        );

        // Table kinds, quoted names, ON CLUSTER materialized view, insert & view lineage.
        assert_eq!(read_clickhouse_kind("Dictionary", "dict1"), None);
        assert_eq!(read_clickhouse_kind("MergeTree", ".inner_id.abc"), None);
        assert_eq!(
            read_clickhouse_kind("MaterializedView", "mv"),
            Some("Materialized View")
        );
        assert_eq!(read_clickhouse_kind("S3", "ext"), Some("Foreign Table"));
        assert_eq!(
            read_clickhouse_name("`my\\`db`.`orders`", "default"),
            Some(("my`db".to_string(), "orders".to_string()))
        );
        assert_eq!(
            read_clickhouse_name("orders", "analytics"),
            Some(("analytics".to_string(), "orders".to_string()))
        );
        assert_eq!(read_clickhouse_name("", ""), None);
        // A quote that nothing closes is no quoted name.
        for value in ["`", "\""] {
            assert_eq!(
                read_clickhouse_name(value, "analytics"),
                Some(("analytics".into(), value.into()))
            );
        }
        assert_eq!(
            read_materialized_view_target(
                "CREATE MATERIALIZED VIEW analytics.mv ON CLUSTER prod TO `analytics`.`rollup` AS SELECT 1",
                "analytics"
            ),
            Some(("analytics".to_string(), "rollup".to_string()))
        );

        let mut ins_row = Map::new();
        ins_row.insert(
            "query_text".to_string(),
            json!("INSERT INTO analytics.daily SELECT * FROM raw.events"),
        );
        ins_row.insert("current_database".to_string(), json!("default"));
        ins_row.insert("tables".to_string(), json!(["raw.events", "badname", 123]));
        ins_row.insert("seconds_since_seen".to_string(), json!(30));
        ins_row.insert("seen_by".to_string(), json!("etl"));
        let ins_edges = read_clickhouse_insert_lineage(&[ins_row]);
        assert_eq!(ins_edges.len(), 1);
        assert_eq!(ins_edges[0].upstream_table, "events");
        assert_eq!(ins_edges[0].downstream_table, "daily");

        let mut view_row = Map::new();
        view_row.insert("database".to_string(), json!("analytics"));
        view_row.insert("name".to_string(), json!("v_orders"));
        view_row.insert("definition".to_string(), json!("CREATE VIEW analytics.v_orders AS SELECT * FROM raw.orders JOIN analytics.v_orders ON 1=1"));
        let view_edges = read_clickhouse_view_lineage(&[view_row]);
        assert_eq!(view_edges.len(), 1);
        assert_eq!(view_edges[0].upstream_database.as_deref(), Some("raw"));

        // ClickHouseHttpApi: readonly=1 -> readonly=2 -> no-settings fallback retry, non-JSON error, HTTP error with query-id, transport error.
        let ch_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, before| {
            if (req.url.contains("readonly=1") || req.url.contains("readonly=2")) && before < 2 {
                Ok(HttpResponse::new(
                    403,
                    "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode. (READONLY)",
                    BTreeMap::new(),
                ))
            } else if req.url.contains("param_p1=badjson") {
                Ok(HttpResponse::new(200, "not-json", BTreeMap::new()))
            } else if req.url.contains("param_p1=nodata") {
                Ok(answer(200, &json!({"meta": []})))
            } else if req.url.contains("param_p1=fail500") {
                Ok(with_header(
                    HttpResponse::new(
                        500,
                        "Code: 60. DB::Exception: Missing table (UNKNOWN_TABLE)",
                        BTreeMap::new(),
                    ),
                    "x-clickhouse-query-id",
                    "q-999",
                ))
            } else if req.url.contains("param_p1=timeout") {
                Err(timed_out())
            } else {
                Ok(answer(200, &json!({"data": [{"ok": 1}]})))
            }
        });
        let conn = read_clickhouse_connection("http://default:secret@ch.internal:8123/default");
        if let Ok(conn) = conn {
            let mut api = ClickHouseHttpApi::new(conn, Arc::clone(&ch_mock));
            api.retry = api.retry.without_sleep();
            assert!(format!("{api:?}").contains("ch.internal"));
            assert_eq!(
                api.query("SELECT 1", &[], "test")
                    .await
                    .ok()
                    .map(|r| r.len()),
                Some(1)
            );
            assert!(api
                .query("SELECT 1", &["badjson".into()], "test")
                .await
                .is_err());
            assert!(api
                .query("SELECT 1", &["nodata".into()], "test")
                .await
                .is_err());
            assert!(api
                .query("SELECT 1", &["fail500".into()], "test")
                .await
                .is_err());
            assert!(api
                .query("SELECT 1", &["timeout".into()], "test")
                .await
                .is_err());
        }

        // ClickHouseCatalog: Debug, lineage warning fallback when system.query_log is forbidden, read_aggregate.
        let cat_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let body = match &req.body {
                Some(HttpBody::Text(t)) => t.as_str(),
                _ => "",
            };
            if body.contains("system.query_log") {
                Ok(HttpResponse::new(
                    403,
                    "Code: 497. DB::Exception: Access denied",
                    BTreeMap::new(),
                ))
            } else if body.contains("system.tables") && body.contains("create_table_query") {
                Ok(answer(
                    200,
                    &json!({"data": [
                        {"database": "analytics", "name": "mv_a", "engine": "MaterializedView", "definition": "CREATE MATERIALIZED VIEW analytics.mv_a TO analytics.dst AS SELECT * FROM raw.src"}
                    ]}),
                ))
            } else {
                Ok(answer(200, &json!({"data": [{"value": 7}]})))
            }
        });
        if let Ok(mut cat) =
            ClickHouseCatalog::open("http://default:@ch.internal:8123", cat_mock).await
        {
            assert!(format!("{cat:?}").contains("ClickHouseCatalog"));
            let mut opts = EngineCollectOptions::new();
            opts.query_history_lookback_in_seconds = 3600;
            if let Ok(lin) = cat.read_lineage(&opts).await {
                assert!(!lin.warnings.is_empty());
                assert!(!lin.edges.is_empty());
            }
            assert_eq!(
                cat.read_aggregate("SELECT 7 AS value", &[], None)
                    .await
                    .ok()
                    .map(|r| r.len()),
                Some(1)
            );
            Box::new(cat).close().await;
        }
    }

    /// The page that a server answers with is read in a time that follows its size, whatever is in
    /// it, and what it says is shown.
    #[tokio::test]
    async fn an_error_page_is_read_as_fast_whatever_is_in_it() -> Result<(), String> {
        for (part, parts, is_shown) in [
            ("<", 32 * 1024, true),
            ("<style>", 16 * 1024, false),
            ("eyJ", 32 * 1024, true),
        ] {
            let text = format!("Down for an hour {}", part.repeat(parts));
            let page = format!("<html><p>{text}");
            let server =
                FakeApi::new(move |_, _| Ok(HttpResponse::new(404, page.clone(), BTreeMap::new())));
            let asked = Instant::now();
            let opened = ClickHouseCatalog::open("http://default:@ch.internal:8123", server).await;
            let took = asked.elapsed();
            let error = opened.err().ok_or("it was opened")?;
            let said: String = if is_shown {
                text.chars().take(MAX_PROVIDER_MESSAGE_LENGTH).collect()
            } else {
                "Down for an hour".to_string()
            };
            assert_eq!(
                error.message,
                format!("ClickHouse answered 404 while checking the connection: {said}.")
            );
            assert!(took < Duration::from_secs(3), "{part}: {took:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_catalog_read_lineage_and_connection_parsing_cover_remaining_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Connection JSON with numeric port, `username`, and https secure default port.
        let json_conn = read_clickhouse_connection(
            &json!({
                "host": "ch.example.test",
                "port": 8443,
                "username": "reader",
                "password": "pw",
                "database": "analytics",
                "secure": true
            })
            .to_string(),
        )?;
        assert_eq!(json_conn.port, 8443);
        assert!(json_conn.secure);
        let https_default = read_clickhouse_connection("https://ch.example.test/analytics")?;
        assert_eq!(https_default.port, SECURE_PORT);
        assert_eq!(read_clickhouse_kind("View", "v_orders"), Some("View"));

        let mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let body = match &req.body {
                Some(HttpBody::Text(t)) => t.as_str(),
                _ => "",
            };
            if body.contains("system.part_log") {
                Ok(answer(
                    200,
                    &json!({"data": [{"table_schema": "analytics", "table_name": "events", "seconds_since_change": 15}]}),
                ))
            } else if body.contains("system.query_log") {
                Ok(answer(
                    200,
                    &json!({"data": [{"table_schema": "analytics", "table_name": "events", "seconds_since_read": 20}]}),
                ))
            } else if body.contains("system.columns") {
                Ok(answer(
                    200,
                    &json!({"data": [{"table_schema": "analytics", "table_name": "events", "column_name": "id", "data_type": "UInt64", "ordinal_position": 1, "is_nullable": "NO"}]}),
                ))
            } else if body.contains("dependencies_table") {
                Ok(answer(
                    200,
                    &json!({"data": [{"database": "analytics", "name": "events", "dependencies_database": ["analytics"], "dependencies_table": ["mv_events"]}]}),
                ))
            } else if body.contains("as_select") {
                Ok(answer(
                    200,
                    &json!({"data": [{"database": "analytics", "name": "v_events", "definition": "SELECT * FROM analytics.events", "is_truncated": 0}]}),
                ))
            } else if body.contains("create_table_query") {
                Ok(answer(
                    200,
                    &json!({"data": [{"database": "analytics", "name": "mv_events", "definition": "CREATE MATERIALIZED VIEW analytics.mv_events TO analytics.rollup AS SELECT * FROM analytics.events"}]}),
                ))
            } else if body.contains("system.tables") {
                Ok(answer(
                    200,
                    &json!({"data": [
                        {"table_schema": "analytics", "table_name": "events", "engine": "MergeTree", "total_rows": 500, "total_bytes": 4096, "parts_table": "events", "write_count": 3},
                        {"table_schema": "analytics", "table_name": "v_events", "engine": "View", "total_rows": 0, "total_bytes": 0, "parts_table": "", "write_count": 0}
                    ]}),
                ))
            } else {
                Ok(answer(200, &json!({"data": [{"ok": 1}]})))
            }
        });

        let mut cat = ClickHouseCatalog::open("https://default:@ch.internal/analytics", mock)
            .await
            .map_err(EngineError::into_message)?;
        let mut opts = EngineCollectOptions::new();
        opts.query_history_lookback_in_seconds = 3600;
        let read = cat.read(&opts).await.map_err(EngineError::into_message)?;
        assert_eq!(read.tables.len(), 2);
        assert_eq!(read.columns.len(), 1);
        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!lin.edges.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_truncated_view_definition_warns_and_marks_view_lineage_incomplete(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let body = match &req.body {
                Some(HttpBody::Text(t)) => t.as_str(),
                _ => "",
            };
            if body.contains("as_select") {
                Ok(answer(
                    200,
                    &json!({"data": [{"database": "analytics", "name": "v_huge", "definition": "SELECT 1", "is_truncated": 1}]}),
                ))
            } else if body.contains("dependencies_table")
                || body.contains("create_table_query")
                || body.contains("system.columns")
            {
                Ok(answer(200, &json!({"data": []})))
            } else if body.contains("system.tables") {
                Ok(answer(
                    200,
                    &json!({"data": [{"table_schema": "analytics", "table_name": "v_huge", "engine": "View", "total_rows": 0, "total_bytes": 0, "parts_table": "", "write_count": 0}]}),
                ))
            } else {
                Ok(answer(200, &json!({"data": [{"ok": 1}]})))
            }
        });

        let mut cat = ClickHouseCatalog::open("http://default:@ch.internal:8123/analytics", mock)
            .await
            .map_err(EngineError::into_message)?;
        let opts = EngineCollectOptions::new();
        let _ = cat.read(&opts).await.map_err(EngineError::into_message)?;
        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!lin.is_view_lineage_complete);
        assert!(
            lin.warnings.iter().any(|w| w.contains("1 view(s)")),
            "expected truncation warning, got {:?}",
            lin.warnings
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_clickhouse_collects_query_log_lineage_wide_and_quoted_views_and_backslash_params(
    ) -> Result<(), Box<dyn std::error::Error>> {
        struct DropDbs {
            server: ClickHouseServer,
            dbs: Vec<String>,
        }
        impl Drop for DropDbs {
            fn drop(&mut self) {
                let server = self.server.clone();
                let dbs = std::mem::take(&mut self.dbs);
                run_detached(move || async move {
                    for db in dbs {
                        let escaped = db.replace('`', "``");
                        let _ = server
                            .execute(&format!("DROP DATABASE IF EXISTS `{escaped}` SYNC"))
                            .await;
                    }
                });
            }
        }

        let server = or_skip!(ClickHouseServer::from_env()?);
        let db = unique_name("ou_ch_lin");
        let weird_db = format!("we-ird {}", unique_name("db"));
        let _cleanup = DropDbs {
            server: server.clone(),
            dbs: vec![db.clone(), weird_db.clone()],
        };

        server.execute(&format!("CREATE DATABASE `{db}`")).await?;
        server
            .execute(&format!("CREATE DATABASE `{weird_db}`"))
            .await?;

        // 1. Tables for query_log INSERT ... SELECT lineage and backslash check tests.
        server
            .execute(&format!(
                "CREATE TABLE `{db}`.src (id UInt64, v String) ENGINE = MergeTree ORDER BY id"
            ))
            .await?;
        server
            .execute(&format!(
                "CREATE TABLE `{db}`.dst (id UInt64, v String) ENGINE = MergeTree ORDER BY id"
            ))
            .await?;
        server
            .execute(&format!(
                "INSERT INTO `{db}`.src VALUES (1, 'foo bar'), (2, 'a foo'), (3, '123'), (4, 'C:\\\\temp'), (5, 'a.b')"
            ))
            .await?;
        server
            .execute(&format!(
                "INSERT INTO `{db}`.dst SELECT id, v FROM `{db}`.src"
            ))
            .await?;
        server.execute("SYSTEM FLUSH LOGS").await?;

        // 2. Wide regular view (>4000 chars before FROM in create_table_query, 150 columns).
        let wide_cols_def: Vec<String> = (1..=150)
            .map(|i| format!("long_descriptive_column_name_{i:03} UInt64"))
            .collect();
        let wide_cols_sel: Vec<String> = (1..=150)
            .map(|i| format!("id AS long_descriptive_column_name_{i:03}"))
            .collect();
        server
            .execute(&format!(
                "CREATE TABLE `{db}`.wide_src (id UInt64) ENGINE = MergeTree ORDER BY id"
            ))
            .await?;
        server
            .execute(&format!(
                "CREATE VIEW `{db}`.v_wide ({}) AS SELECT {} FROM `{db}`.wide_src",
                wide_cols_def.join(", "),
                wide_cols_sel.join(", ")
            ))
            .await?;

        // 3. Regular view containing '--' inside a string literal before FROM.
        server
            .execute(&format!(
                "CREATE VIEW `{db}`.v_dash AS SELECT '--' AS sep, id FROM `{db}`.src"
            ))
            .await?;

        // 4. Regular view referencing a weirdly named database and table with spaces, hyphens, dots.
        server
            .execute(&format!(
                "CREATE TABLE `{weird_db}`.`t.ab le` (id UInt64) ENGINE = MergeTree ORDER BY id"
            ))
            .await?;
        server
            .execute(&format!(
                "CREATE VIEW `{db}`.v_weird AS SELECT id FROM `{weird_db}`.`t.ab le`"
            ))
            .await?;

        let conn_str = json!({
            "host": server.base_url,
            "user": server.username,
            "password": server.password,
            "database": db,
        })
        .to_string();
        let allow_loopback =
            AllowlistEntry::parse("127.0.0.1/32").ok_or("failed to parse loopback allowlist")?;
        let transport: Arc<dyn ConnectorTransport> =
            Arc::new(GuardedTransport::new(false, "oneuptime-test").reaching(vec![allow_loopback]));
        let mut cat = ClickHouseCatalog::open(&conn_str, transport)
            .await
            .map_err(EngineError::into_message)?;

        let mut opts = EngineCollectOptions::new();
        opts.query_history_lookback_in_seconds = 3600;
        let _ = cat.read(&opts).await.map_err(EngineError::into_message)?;
        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;

        assert!(
            !lin.warnings
                .iter()
                .any(|w| w.contains("ILLEGAL_AGGREGATION") || w.contains("query history")),
            "unexpected query_log lineage warning: {:?}",
            lin.warnings
        );
        assert!(
            lin.edges.iter().any(|e| {
                e.source == "Query History"
                    && e.upstream_schema == db
                    && e.upstream_table == "src"
                    && e.downstream_schema == db
                    && e.downstream_table == "dst"
            }),
            "missing Query History src -> dst edge in {:?}",
            lin.edges
        );
        assert!(
            lin.edges.iter().any(|e| {
                e.source == "View Definition"
                    && e.upstream_schema == db
                    && e.upstream_table == "wide_src"
                    && e.downstream_table == "v_wide"
            }),
            "missing wide view edge in {:?}",
            lin.edges
        );
        assert!(
            lin.edges.iter().any(|e| {
                e.source == "View Definition"
                    && e.upstream_schema == db
                    && e.upstream_table == "src"
                    && e.downstream_table == "v_dash"
            }),
            "missing '--'-string view edge in {:?}",
            lin.edges
        );
        assert!(
            lin.edges.iter().any(|e| {
                e.source == "View Definition"
                    && e.upstream_database.as_deref() == Some(weird_db.as_str())
                    && e.upstream_schema == weird_db
                    && e.upstream_table == "t.ab le"
                    && e.downstream_table == "v_weird"
            }),
            "missing quoted weird-name view edge in {:?}",
            lin.edges
        );

        // 5. Backslash parameter escaping in ClickHouse checks (#21802).
        let mismatch_pct = |rows: &[Row]| -> Option<u64> {
            rows.first().and_then(|r| read_count_cell(r.get("value")))
        };
        let r_word = cat
            .read_aggregate(
                &format!(
                    "SELECT countIf(NOT match(v, {{p1:String}})) * 100 / count() AS value FROM `{db}`.src"
                ),
                &[r"\bfoo\b".to_string()],
                None,
            )
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(mismatch_pct(&r_word), Some(60));

        let r_path_re = cat
            .read_aggregate(
                &format!(
                    "SELECT countIf(NOT match(v, {{p1:String}})) * 100 / count() AS value FROM `{db}`.src"
                ),
                &[r"^C:\\temp$".to_string()],
                None,
            )
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(mismatch_pct(&r_path_re), Some(80));

        let r_path_val = cat
            .read_aggregate(
                &format!(
                    "SELECT countIf(v != {{p1:String}}) * 100 / count() AS value FROM `{db}`.src"
                ),
                &[r"C:\temp".to_string()],
                None,
            )
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(mismatch_pct(&r_path_val), Some(80));

        let r_trailing = cat
            .read_aggregate(
                &format!("SELECT countIf(v = {{p1:String}}) AS value FROM `{db}`.src"),
                &[r"a\".to_string()],
                None,
            )
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(mismatch_pct(&r_trailing), Some(0));

        Box::new(cat).close().await;
        Ok(())
    }
}
