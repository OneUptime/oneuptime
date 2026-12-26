//! ClickHouse collector over its HTTP interface (Node's `ClickHouseHttpApi.ts` and
//! `ClickHouseCatalog` in `TableHealthCollector.ts` at `9d77202ce4e`).

use crate::data_observability::asset_facts::data_table_key;
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::engines::http::{
    busy_of_exchange, failed_answer_error, read_body_text, read_error_code, read_request_id_header,
    unreached_error, DataSourceHttpRetry, EngineError, FailedAnswer, HttpRetryVerdict,
};
use crate::data_observability::engines::{
    extract_sql_tables, json_map_to_row, read_column_row, read_count_cell, read_lineage_row,
    read_lookback, read_text_cell, read_view_lineage, CatalogRead, CatalogSession, LineageRead,
    RawColumn, RawTable, MAX_IDENTIFIER_LENGTH,
};
use crate::data_observability::js::{clamp_utf16, js_trim};
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
    MAX_TABLES_PER_COLLECTION,
};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use http::Method;
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Statement timeout in seconds on ClickHouse.
pub const CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS: u64 = 30;
const SECURE_PORT: u16 = 8443;
const PLAIN_PORT: u16 = 8123;
const NATIVE_PORTS: [u16; 2] = [9000, 9440];
const TOO_MANY_SIMULTANEOUS_QUERIES: i64 = 202;
const NETWORK_ERROR: i64 = 210;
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

/// Parsed ClickHouse exception header/body (`ClickHouseException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickHouseException {
    pub code: Option<i64>,
    pub name: Option<String>,
    pub message: String,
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

/// Parses ClickHouse exception header and body (`readClickHouseException`).
pub fn read_clickhouse_exception(response: &HttpResponse) -> ClickHouseException {
    let line = read_body_text(&response.body_text);
    let header_code = response
        .header("x-clickhouse-exception-code")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|c| *c > 0);
    let (body_code, mut message) = if let Some(rest) = line.strip_prefix("Code:") {
        let trimmed = rest.trim_start();
        if let Some((digits, tail)) = trimmed.split_once('.') {
            if let Ok(code) = digits.trim().parse::<i64>() {
                let tail = tail.trim_start();
                let tail = tail
                    .strip_prefix("DB::Exception:")
                    .unwrap_or(tail)
                    .trim_start();
                (Some(code), tail.to_string())
            } else {
                (None, line.clone())
            }
        } else {
            (None, line.clone())
        }
    } else {
        (None, line.clone())
    };
    let code = header_code.or(body_code);

    // Strip trailing ` (version ...)`.
    if let Some(pos) = message.rfind("(version ") {
        if message.trim_end().ends_with(')') {
            message = message[..pos].trim_end().to_string();
        }
    }
    // Extract trailing ` (EXCEPTION_NAME)`.
    let mut name = None;
    if let Some(open) = message.rfind('(') {
        if message.trim_end().ends_with(')') {
            let trimmed_end = message.trim_end();
            let candidate = &trimmed_end[open + 1..trimmed_end.len() - 1];
            if candidate.len() >= 3
                && candidate.len() <= 80
                && candidate
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_uppercase())
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                name = Some(candidate.to_string());
                message = message[..open].trim_end().to_string();
            }
        }
    }

    ClickHouseException {
        code,
        name,
        message: message.trim().to_string(),
    }
}

/// Classifies a ClickHouse HTTP response for retry (`classifyClickHouseAnswer`).
pub fn classify_clickhouse_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status < 400 {
        return None;
    }
    let exception = read_clickhouse_exception(response);
    if exception.code == Some(TOO_MANY_SIMULTANEOUS_QUERIES) {
        return Some(HttpRetryVerdict::throttled());
    }
    if exception.code == Some(NETWORK_ERROR) || response.status == 503 {
        return Some(HttpRetryVerdict::unavailable());
    }
    if exception.code.is_none() {
        if response.status == 429 {
            return Some(HttpRetryVerdict::throttled());
        }
        if matches!(response.status, 502 | 504) {
            return Some(HttpRetryVerdict::unavailable());
        }
    }
    None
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
    /// When the user profile has `readonly=1`, skip `readonly=2` and `max_execution_time`.
    skip_settings: bool,
}

impl ClickHouseHttpApi {
    pub fn new(connection: ClickHouseConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_clickhouse_answer, "ClickHouse"),
            skip_settings: false,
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
        let first = self
            .execute_once(statement, params, operation, !self.skip_settings)
            .await;
        match first {
            Ok(rows) => Ok(rows),
            Err(err) if !self.skip_settings && is_readonly_refusal(&err.message) => {
                self.skip_settings = true;
                self.execute_once(statement, params, operation, false).await
            }
            Err(err) => Err(err),
        }
    }

    async fn execute_once(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
        include_settings: bool,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let mut query_pairs: Vec<(String, String)> = Vec::new();
        if include_settings {
            query_pairs.push(("readonly".to_string(), "2".to_string()));
            query_pairs.push((
                "max_execution_time".to_string(),
                CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS.to_string(),
            ));
        }
        if let Some(db) = &self.connection.database {
            query_pairs.push(("database".to_string(), db.clone()));
        }
        for (idx, value) in params.iter().enumerate() {
            query_pairs.push((format!("param_p{}", idx + 1), value.clone()));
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
            .map_err(|err| unreached_error("ClickHouse", operation, &err.message, &secrets))?;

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
            return Err(failed_answer_error(&FailedAnswer {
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
            }));
        }

        let parsed: Value = serde_json::from_str(&response.body_text)
            .map_err(|_| EngineError::plain("ClickHouse did not answer with rows."))?;
        let data = parsed
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| EngineError::plain("ClickHouse did not answer with rows."))?;
        Ok(data
            .iter()
            .filter_map(|item| item.as_object().cloned())
            .collect())
    }
}

fn is_readonly_refusal(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("(readonly)") || lower.contains("in readonly mode")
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

fn unquote_clickhouse_name(part: &str) -> String {
    let trimmed = part.trim();
    let quoted = ['`', '"']
        .into_iter()
        .find_map(|quote| trimmed.strip_prefix(quote)?.strip_suffix(quote));
    if let Some(inner) = quoted {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    trimmed.to_string()
}

fn split_clickhouse_parts(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == '.') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if matches!(chars[i], '`' | '"') {
            let quote = chars[i];
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '$'))
            {
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else {
            break;
        }
    }
    parts
}

/// Parses `"db.table"`, ``"`db`.`table`"``, or `"table"` relative to `current_database`.
pub fn read_clickhouse_name(value: &str, current_database: &str) -> Option<(String, String)> {
    let parts = split_clickhouse_parts(value);
    match parts.len() {
        1 if !current_database.is_empty() => Some((
            current_database.to_string(),
            unquote_clickhouse_name(&parts[0]),
        )),
        2 => Some((
            unquote_clickhouse_name(&parts[0]),
            unquote_clickhouse_name(&parts[1]),
        )),
        _ => None,
    }
}

/// Parses `INSERT INTO [TABLE] db.table ...` target (`readInsertTarget`).
pub fn read_insert_target(query: &str, current_database: &str) -> Option<(String, String)> {
    let rest = skip_keyword(query.trim_start(), "INSERT")?;
    let rest = skip_keyword(rest, "INTO")?;
    let rest = skip_keyword(rest, "TABLE").unwrap_or(rest);
    let target = take_qualified_name(rest);
    read_clickhouse_name(target, current_database)
}

/// Parses `CREATE MATERIALIZED VIEW db.view [ON CLUSTER ...] TO db.table` target
/// (`readMaterializedViewTarget`).
pub fn read_materialized_view_target(
    definition: &str,
    view_database: &str,
) -> Option<(String, String)> {
    let rest = skip_keyword(definition.trim_start(), "CREATE")?;
    let rest = skip_keyword(rest, "MATERIALIZED")?;
    let rest = skip_keyword(rest, "VIEW")?;
    let view_name = take_qualified_name(rest);
    if view_name.is_empty() {
        return None;
    }
    let mut rest = rest[view_name.len()..].trim_start();
    if let Some(after_on) = skip_keyword(rest, "ON") {
        if let Some(after_cluster) = skip_keyword(after_on, "CLUSTER") {
            let cluster_end = after_cluster
                .find(char::is_whitespace)
                .unwrap_or(after_cluster.len());
            rest = after_cluster[cluster_end..].trim_start();
        }
    }
    let after_to = skip_keyword(rest, "TO")?;
    let target = take_qualified_name(after_to);
    read_clickhouse_name(target, view_database)
}

fn skip_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let trimmed = input.trim_start();
    let prefix = trimmed.get(..keyword.len())?;
    if !prefix.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let after = &trimmed[keyword.len()..];
    if after.is_empty() || after.starts_with(char::is_whitespace) {
        Some(after.trim_start())
    } else {
        None
    }
}

fn take_qualified_name(input: &str) -> &str {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() && count < 2 {
        let start_i = i;
        if matches!(bytes[i], b'`' | b'"') {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$'))
            {
                i += 1;
            }
        } else {
            break;
        }
        if i == start_i {
            break;
        }
        count += 1;
        let saved = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        } else {
            i = saved;
            break;
        }
    }
    &input[..i]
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
        let Some(tables) = row.get("tables").and_then(Value::as_array) else {
            continue;
        };
        for name in tables {
            let Some(text) = name.as_str() else {
                continue;
            };
            let Some((up_schema, up_table)) = text.split_once('.') else {
                continue;
            };
            if up_schema.is_empty() || up_table.is_empty() {
                continue;
            }
            let mut edge_map = Map::new();
            edge_map.insert(
                "upstream_schema".to_string(),
                Value::String(up_schema.to_string()),
            );
            edge_map.insert(
                "upstream_table".to_string(),
                Value::String(up_table.to_string()),
            );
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

/// Extracts view lineage from regular ClickHouse views (`CREATE VIEW ... AS SELECT ...`).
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
        let sql = split_after_as(definition).unwrap_or(definition);
        for table_ref in extract_sql_tables(sql) {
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

fn split_after_as(definition: &str) -> Option<&str> {
    let bytes = definition.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
        if before_ok
            && bytes[i..i + 2].eq_ignore_ascii_case(b"AS")
            && bytes[i + 2].is_ascii_whitespace()
        {
            return Some(definition[i + 2..].trim_start());
        }
        i += 1;
    }
    None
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
        options: &TableHealthCollectOptions,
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
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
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
        options: &TableHealthCollectOptions,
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
            let v_sql = format!(
                "SELECT database, name, substring(create_table_query, 1, 4000) AS definition
                 FROM system.tables
                 WHERE {v_filter_sql} AND engine = 'View'
                 LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
            );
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
        let ins_sql = format!(
            "SELECT any(substring(query, 1, 2000)) AS query_text, any(tables) AS tables,
                    any(current_database) AS current_database, argMax(user, event_time) AS seen_by,
                    dateDiff('second', max(event_time), now()) AS seconds_since_seen
             FROM system.query_log
             WHERE event_date >= toDate(now() - INTERVAL {lookback} SECOND)
               AND event_time > now() - INTERVAL {lookback} SECOND
               AND type = 'QueryFinish' AND query_kind = 'Insert' AND length(tables) > 1
             GROUP BY normalized_query_hash
             ORDER BY seconds_since_seen
             LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
        );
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
        let rows = self.api.query(sql, params, "running a check").await?;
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
    use ou_security_connectors::testing::{answer, timed_out, with_header, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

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

        // ClickHouseHttpApi: readonly=1 fallback retry, non-JSON error, HTTP error with query-id, transport error.
        let ch_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, before| {
            if req.url.contains("readonly=2") && before == 0 {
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
            let mut opts = TableHealthCollectOptions::new();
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
            } else if body.contains("create_table_query") {
                Ok(answer(
                    200,
                    &json!({"data": [{"database": "analytics", "name": "v_events", "engine": "View", "definition": "CREATE VIEW analytics.v_events AS SELECT * FROM analytics.events"}]}),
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
        let mut opts = TableHealthCollectOptions::new();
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
}
