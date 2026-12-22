//! Databricks Unity Catalog + SQL Statement Execution API collector (Node's `DatabricksApi.ts`
//! and `DatabricksCatalog` in `TableHealthCollector.ts` at `9d77202ce4e`).

use crate::data_observability::asset_facts::{data_table_key, DataAssetColumn};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::engines::http::{
    busy_of_exchange, failed_answer_error, is_request_id, read_body_text, read_error_code,
    retry_after_ms, unreached_error, DataSourceBusy, DataSourceHttpRetry, EngineError,
    FailedAnswer, HttpRetryVerdict,
};
use crate::data_observability::engines::{
    json_map_to_row, read_count_json, read_lineage_row, read_lookback, stringify_json, CatalogRead,
    CatalogSession, LineageRead, RawColumn, RawTable, MAX_COLUMN_NAME_LENGTH,
    MAX_COLUMN_TYPE_LENGTH, MAX_IDENTIFIER_LENGTH,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FIRST_WAIT_IN_SECONDS: u64 = 30;
/// Maximum time a SQL statement is followed while a stopped warehouse starts.
pub const DATABRICKS_STATEMENT_DEADLINE: Duration = Duration::from_secs(4 * 60);
const POLL_WAIT_IN_MS: u64 = 2_000;
const MAX_CHUNKS: usize = 50;
const MAX_PAGES: usize = 200;
const MAX_ROWS: usize = 50_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

const FINISHED_STATES: &[&str] = &["SUCCEEDED", "FAILED", "CANCELED", "CLOSED"];

/// Transient statement failure codes Databricks says to retry.
pub const DATABRICKS_BUSY_STATEMENT_CODES: &[&str] = &[
    "TEMPORARILY_UNAVAILABLE",
    "WORKSPACE_TEMPORARILY_UNAVAILABLE",
    "SERVICE_UNDER_MAINTENANCE",
    "ABORTED",
];

/// Parsed Databricks connection (`DatabricksConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct DatabricksConnection {
    pub host: String,
    pub token: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub catalog: String,
    pub warehouse_id: Option<String>,
}

impl std::fmt::Debug for DatabricksConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabricksConnection")
            .field("host", &self.host)
            .field("client_id", &self.client_id)
            .field("catalog", &self.catalog)
            .field("warehouse_id", &self.warehouse_id)
            .finish_non_exhaustive()
    }
}

fn is_valid_host(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn is_valid_catalog(catalog: &str) -> bool {
    !catalog.is_empty()
        && catalog.len() <= 255
        && !catalog
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '.' | '`' | '"' | '/'))
}

fn is_valid_warehouse_id(id: &str) -> bool {
    (6..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Extracts a warehouse ID from either the bare ID or `/sql/1.0/warehouses/<id>` (`readWarehouseId`).
pub fn read_warehouse_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    let lower = text.to_ascii_lowercase();
    let id = if let Some(pos) = lower
        .find("/sql/1.0/warehouses/")
        .map(|p| p + "/sql/1.0/warehouses/".len())
        .or_else(|| {
            lower
                .find("/sql/1.0/endpoints/")
                .map(|p| p + "/sql/1.0/endpoints/".len())
        }) {
        text[pos..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
    } else {
        text.to_string()
    };
    is_valid_warehouse_id(&id).then_some(id)
}

fn percent_decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

fn from_url(value: &str) -> Option<Map<String, Value>> {
    let url = url::Url::parse(value).ok()?;
    let user = percent_decode(url.username());
    let password = percent_decode(url.password().unwrap_or_default());
    let path = percent_decode(url.path().trim_start_matches('/'));
    let q = |name: &str| {
        url.query_pairs()
            .find_map(|(k, v)| (k == name).then(|| v.into_owned()))
    };
    let catalog = q("catalog")
        .or_else(|| q("ConnCatalog"))
        .or_else(|| {
            path.split('/')
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let warehouse = q("warehouse_id")
        .or_else(|| q("http_path"))
        .or_else(|| q("httpPath"))
        .unwrap_or_default();
    let mut map = Map::new();
    map.insert(
        "host".to_string(),
        Value::String(url.host_str().unwrap_or_default().to_string()),
    );
    if user.is_empty() || user == "token" {
        map.insert("token".to_string(), Value::String(password));
    } else {
        map.insert("clientId".to_string(), Value::String(user));
        map.insert("clientSecret".to_string(), Value::String(password));
    }
    map.insert("catalog".to_string(), Value::String(catalog));
    map.insert("warehouseId".to_string(), Value::String(warehouse));
    Some(map)
}

/// Parses a Databricks connection string (JSON or `databricks://`) (`readDatabricksConnection`).
pub fn read_databricks_connection(value: &str) -> Result<DatabricksConnection, String> {
    let text = value.trim();
    let raw: Map<String, Value> = if text.starts_with('{') {
        serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else if text.to_ascii_lowercase().starts_with("databricks://") {
        from_url(text).unwrap_or_default()
    } else {
        Map::new()
    };
    let first_str = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| raw.get(*k).and_then(Value::as_str).map(str::trim))
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
            .to_string()
    };
    let mut host = first_str(&["host", "workspaceUrl"]);
    let lower = host.to_ascii_lowercase();
    if lower.starts_with("https://") {
        host = host[8..].to_string();
    } else if lower.starts_with("http://") {
        host = host[7..].to_string();
    }
    if let Some(slash) = host.find('/') {
        host.truncate(slash);
    }
    host = host.to_ascii_lowercase();
    let token = Some(first_str(&["token", "accessToken"])).filter(|s| !s.is_empty());
    let client_id = Some(first_str(&["clientId", "client_id"])).filter(|s| !s.is_empty());
    let client_secret =
        Some(first_str(&["clientSecret", "client_secret"])).filter(|s| !s.is_empty());
    let catalog = first_str(&["catalog"]);
    let warehouse_id = ["warehouseId", "warehouse_id", "httpPath", "http_path"]
        .iter()
        .find_map(|k| read_warehouse_id(raw.get(*k)));

    if !is_valid_host(&host) {
        return Err("The Databricks connection needs the workspace's host, such as adb-1234567890123456.7.azuredatabricks.net.".to_string());
    }
    if !is_valid_catalog(&catalog) {
        return Err(
            "The Databricks connection needs the Unity Catalog catalog to watch, such as main."
                .to_string(),
        );
    }
    if token.is_none() && (client_id.is_none() || client_secret.is_none()) {
        return Err("The Databricks connection needs a personal access token, or a service principal's client ID and secret.".to_string());
    }
    Ok(DatabricksConnection {
        host,
        token,
        client_id,
        client_secret,
        catalog,
        warehouse_id,
    })
}

/// Parses Databricks SQL Statement rows from `manifest` and `data_array` (`readDatabricksRows`).
pub fn read_databricks_rows(
    manifest: &Map<String, Value>,
    data_array: Option<&Value>,
) -> Vec<Map<String, Value>> {
    let names: Vec<String> = manifest
        .get("schema")
        .and_then(|s| s.get("columns"))
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .map(|c| {
                    c.get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.trim().to_ascii_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut rows = Vec::new();
    let Some(items) = data_array.and_then(Value::as_array) else {
        return rows;
    };
    for values in items {
        let Some(cells) = values.as_array() else {
            continue;
        };
        let mut row = Map::new();
        for (idx, name) in names.iter().enumerate() {
            row.insert(name.clone(), cells.get(idx).cloned().unwrap_or(Value::Null));
        }
        rows.push(row);
    }
    rows
}

fn read_duration_ms(value: Option<&Value>) -> Option<u64> {
    let text = value?.as_str()?.trim();
    let secs = text.strip_suffix('s')?.parse::<f64>().ok()?;
    (secs.is_finite() && secs > 0.0).then_some((secs * 1000.0).round() as u64)
}

fn error_detail<'a>(body: &'a Map<String, Value>, ty: &str) -> Option<&'a Map<String, Value>> {
    let suffix = format!(".{ty}");
    body.get("details")?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .find(|entry| {
            entry
                .get("@type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.trim().ends_with(&suffix))
        })
}

/// Classifies a Databricks HTTP answer for retry (`classifyDatabricksAnswer`).
pub fn classify_databricks_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    let body = serde_json::from_str::<Value>(&response.body_text)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let error_code = body
        .get("error_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let retry_delay_ms =
        error_detail(&body, "RetryInfo").and_then(|d| read_duration_ms(d.get("retry_delay")));

    if response.status == 503 {
        return Some(
            HttpRetryVerdict::unavailable()
                .with_undone(!error_code.is_empty())
                .with_wait_in_ms(retry_delay_ms),
        );
    }
    if response.status == 429 {
        let says_how_long = retry_delay_ms.is_some()
            || retry_after_ms(response, Utc::now().timestamp_millis()).is_some();
        if error_code.is_empty() || says_how_long {
            return Some(HttpRetryVerdict::throttled().with_wait_in_ms(retry_delay_ms));
        }
    }
    None
}

fn error_of(body: &Map<String, Value>, fallback: &str) -> String {
    let text = body
        .get("status")
        .and_then(|s| s.get("error"))
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| body.get("message").and_then(Value::as_str))
        .or_else(|| body.get("error_description").and_then(Value::as_str))
        .or_else(|| body.get("error").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    clamp_utf16(text, 300).into_owned()
}

/// Databricks Unity Catalog & SQL Statement client (`DatabricksApi`).
pub struct DatabricksApi {
    connection: DatabricksConnection,
    retry: DataSourceHttpRetry,
    access_token: Option<(String, i64)>,
    skip_poll_sleep: bool,
}

impl DatabricksApi {
    pub fn new(connection: DatabricksConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_databricks_answer, "Databricks"),
            access_token: None,
            skip_poll_sleep: false,
        }
    }

    pub fn catalog(&self) -> &str {
        &self.connection.catalog
    }

    pub fn warehouse_id(&self) -> Option<&str> {
        self.connection.warehouse_id.as_deref()
    }

    fn secrets(&self) -> Vec<String> {
        let mut secrets = Vec::new();
        if let Some(tok) = &self.connection.token {
            secrets.push(format!("token:{tok}"));
            secrets.push(tok.clone());
        }
        if let (Some(id), Some(sec)) = (&self.connection.client_id, &self.connection.client_secret)
        {
            secrets.push(format!("{id}:{sec}"));
            secrets.push(sec.clone());
        }
        if let Some((tok, _)) = &self.access_token {
            secrets.push(tok.clone());
        }
        secrets
    }

    fn refused_who(&self) -> &'static str {
        if self.connection.token.is_some() {
            "the access token"
        } else {
            "the service principal"
        }
    }

    fn failure(
        &self,
        exchange: &crate::data_observability::engines::http::HttpRetryExchange,
        operation: &str,
        fallback: &str,
    ) -> EngineError {
        let parsed = serde_json::from_str::<Value>(&exchange.response.body_text).ok();
        let body = parsed
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let request_id = error_detail(&body, "RequestInfo")
            .and_then(|d| d.get("request_id"))
            .and_then(Value::as_str)
            .filter(|id| is_request_id(id))
            .map(|id| id.trim().to_string());
        let error_code = read_error_code(body.get("error_code").or_else(|| body.get("error")));
        let raw_fallback = if parsed.is_none() {
            Some(read_body_text(&exchange.response.body_text))
        } else {
            None
        };
        let msg = error_of(&body, raw_fallback.as_deref().unwrap_or(fallback));
        let secrets = self.secrets();
        let busy = busy_of_exchange(exchange, error_code.clone(), Utc::now().timestamp_millis());
        failed_answer_error(&FailedAnswer {
            provider: "Databricks",
            status_code: exchange.response.status,
            error_code: error_code.as_deref(),
            operation,
            message: &msg,
            attempts: exchange.attempts,
            request_id: request_id.as_deref(),
            request_id_label: None,
            refused_who: Some(self.refused_who()),
            refused_advice: None,
            is_refusal: false,
            secrets: &secrets,
            busy,
        })
    }

    async fn bearer(&mut self) -> Result<String, EngineError> {
        if let Some(tok) = &self.connection.token {
            return Ok(tok.clone());
        }
        let now_ms = Utc::now().timestamp_millis();
        if let Some((tok, expires_at)) = &self.access_token {
            if *expires_at - 60_000 > now_ms {
                return Ok(tok.clone());
            }
        }
        let op = "signing in (oidc/v1/token)";
        let basic = STANDARD.encode(format!(
            "{}:{}",
            self.connection.client_id.as_deref().unwrap_or_default(),
            self.connection.client_secret.as_deref().unwrap_or_default()
        ));
        let url = format!("https://{}/oidc/v1/token", self.connection.host);
        let secrets = self.secrets();
        let exchange = self
            .retry
            .exchange(true, false, |_| {
                let req = HttpRequest::new(Method::POST, url.clone(), REQUEST_TIMEOUT)
                    .header("Authorization", format!("Basic {basic}"))
                    .form(&[("grant_type", "client_credentials"), ("scope", "all-apis")]);
                async move { Ok(req) }
            })
            .await
            .map_err(|err| unreached_error("Databricks", op, &err.message, &secrets))?;
        let body = serde_json::from_str::<Value>(&exchange.response.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if exchange.response.status >= 400 || token.is_empty() {
            return Err(self.failure(&exchange, op, "no token was given"));
        }
        let lifetime = body
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|s| *s > 0)
            .unwrap_or(3600);
        self.access_token = Some((token.clone(), now_ms + lifetime * 1000));
        Ok(token)
    }

    async fn send(
        &mut self,
        method: Method,
        path: &str,
        body: Option<Value>,
        operation: &str,
        is_safe_to_repeat: bool,
    ) -> Result<Map<String, Value>, EngineError> {
        let token = self.bearer().await?;
        let secrets = self.secrets();
        let url = format!("https://{}{path}", self.connection.host);
        let body_text = body.map(|b| b.to_string());
        let exchange = self
            .retry
            .exchange(is_safe_to_repeat, true, |_| {
                let mut req = HttpRequest::new(method.clone(), url.clone(), REQUEST_TIMEOUT)
                    .header("Authorization", format!("Bearer {token}"))
                    .header("Accept", "application/json");
                if let Some(json_str) = &body_text {
                    req = req.json(json_str.clone());
                } else {
                    req = req.header("Content-Type", "application/json");
                }
                async move { Ok(req) }
            })
            .await
            .map_err(|err| unreached_error("Databricks", operation, &err.message, &secrets))?;
        if exchange.response.status >= 400 {
            return Err(self.failure(&exchange, operation, ""));
        }
        Ok(serde_json::from_str::<Value>(&exchange.response.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default())
    }

    async fn list_pages(
        &mut self,
        path: &str,
        params: &[(&str, &str)],
        key: &str,
        max_items: usize,
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let mut items = Vec::new();
        let mut page_token = String::new();
        for _ in 0..MAX_PAGES {
            let qs = {
                let mut ser = url::form_urlencoded::Serializer::new(String::new());
                for (k, v) in params {
                    ser.append_pair(k, v);
                }
                if !page_token.is_empty() {
                    ser.append_pair("page_token", &page_token);
                }
                ser.finish()
            };
            let body = self
                .send(Method::GET, &format!("{path}?{qs}"), None, operation, true)
                .await?;
            if let Some(arr) = body.get(key).and_then(Value::as_array) {
                for item in arr {
                    if items.len() >= max_items {
                        return Ok(items);
                    }
                    if let Some(obj) = item.as_object() {
                        items.push(obj.clone());
                    }
                }
            }
            page_token = body
                .get("next_page_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            if page_token.is_empty() {
                break;
            }
        }
        Ok(items)
    }

    pub async fn get_catalog(&mut self) -> Result<Map<String, Value>, EngineError> {
        let encoded: String =
            url::form_urlencoded::byte_serialize(self.connection.catalog.as_bytes()).collect();
        let op = format!(
            "reading the catalog {}",
            clamp_utf16(&self.connection.catalog, 60)
        );
        self.send(
            Method::GET,
            &format!("/api/2.1/unity-catalog/catalogs/{encoded}"),
            None,
            &op,
            true,
        )
        .await
    }

    pub async fn list_schemas(&mut self) -> Result<Vec<String>, EngineError> {
        let catalog = self.connection.catalog.clone();
        let items = self
            .list_pages(
                "/api/2.1/unity-catalog/schemas",
                &[("catalog_name", &catalog), ("max_results", "0")],
                "schemas",
                10_000,
                "listing the schemas",
            )
            .await?;
        Ok(items
            .into_iter()
            .filter_map(|s| {
                s.get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
            })
            .collect())
    }

    pub async fn list_tables(
        &mut self,
        schema: &str,
        max_items: usize,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let catalog = self.connection.catalog.clone();
        let op = format!("listing the tables of {}", clamp_utf16(schema, 60));
        self.list_pages(
            "/api/2.1/unity-catalog/tables",
            &[
                ("catalog_name", &catalog),
                ("schema_name", schema),
                ("max_results", "0"),
                ("include_delta_metadata", "true"),
            ],
            "tables",
            max_items,
            &op,
        )
        .await
    }

    pub async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        named_params: &[(&str, &str)],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let Some(warehouse_id) = self.connection.warehouse_id.clone() else {
            return Err(EngineError::plain(
                "Name a SQL warehouse in the Databricks connection to run checks and read lineage: a query on a table's rows needs one.",
            ));
        };
        let mut parameters: Vec<Value> = params
            .iter()
            .enumerate()
            .map(
                |(i, val)| json!({ "name": format!("p{}", i + 1), "value": val, "type": "STRING" }),
            )
            .collect();
        for (name, val) in named_params {
            parameters.push(json!({ "name": name, "value": val, "type": "STRING" }));
        }
        let mut payload = Map::new();
        payload.insert("statement".to_string(), json!(statement));
        payload.insert("warehouse_id".to_string(), json!(warehouse_id));
        payload.insert("catalog".to_string(), json!(self.connection.catalog));
        if !parameters.is_empty() {
            payload.insert("parameters".to_string(), Value::Array(parameters));
        }
        payload.insert(
            "wait_timeout".to_string(),
            json!(format!("{FIRST_WAIT_IN_SECONDS}s")),
        );
        payload.insert("on_wait_timeout".to_string(), json!("CONTINUE"));
        payload.insert("disposition".to_string(), json!("INLINE"));
        payload.insert("format".to_string(), json!("JSON_ARRAY"));
        payload.insert("row_limit".to_string(), json!(MAX_ROWS));

        let started = Instant::now();
        let mut answer = self
            .send(
                Method::POST,
                "/api/2.0/sql/statements/",
                Some(Value::Object(payload)),
                operation,
                false,
            )
            .await?;
        let statement_id = answer
            .get("statement_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let encoded_id: String =
            url::form_urlencoded::byte_serialize(statement_id.as_bytes()).collect();

        loop {
            let state = answer
                .get("status")
                .and_then(|s| s.get("state"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase();
            if FINISHED_STATES.contains(&state.as_str()) {
                if state != "SUCCEEDED" {
                    let message = format!(
                        "The Databricks statement {}: {}",
                        state.to_ascii_lowercase(),
                        error_of(&answer, "no reason given")
                    );
                    let err_code = answer
                        .get("status")
                        .and_then(|s| s.get("error"))
                        .and_then(|e| e.get("error_code"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_uppercase();
                    if state == "FAILED"
                        && DATABRICKS_BUSY_STATEMENT_CODES.contains(&err_code.as_str())
                    {
                        return Err(EngineError::busy(
                            message,
                            DataSourceBusy {
                                code: Some(err_code),
                                wait_in_ms: None,
                            },
                        ));
                    }
                    return Err(EngineError::plain(message));
                }
                break;
            }
            if statement_id.is_empty() {
                return Err(EngineError::plain(
                    "Databricks did not say which statement it started.",
                ));
            }
            if started.elapsed() > DATABRICKS_STATEMENT_DEADLINE {
                let _ = self
                    .send(
                        Method::POST,
                        &format!("/api/2.0/sql/statements/{encoded_id}/cancel"),
                        None,
                        "cancelling a statement",
                        true,
                    )
                    .await;
                return Err(EngineError::plain(
                    "The Databricks statement did not finish in time: is the SQL warehouse running?",
                ));
            }
            if !self.skip_poll_sleep {
                tokio::time::sleep(Duration::from_millis(POLL_WAIT_IN_MS)).await;
            }
            answer = self
                .send(
                    Method::GET,
                    &format!("/api/2.0/sql/statements/{encoded_id}"),
                    None,
                    operation,
                    true,
                )
                .await?;
        }

        let manifest = answer
            .get("manifest")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut result = answer
            .get("result")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut rows = read_databricks_rows(&manifest, result.get("data_array"));
        for _ in 1..MAX_CHUNKS {
            let Some(next_chunk) = result.get("next_chunk_index").filter(|v| !v.is_null()) else {
                break;
            };
            let chunk_str = stringify_json(Some(next_chunk), 30);
            result = self
                .send(
                    Method::GET,
                    &format!("/api/2.0/sql/statements/{encoded_id}/result/chunks/{chunk_str}"),
                    None,
                    operation,
                    true,
                )
                .await?;
            rows.extend(read_databricks_rows(&manifest, result.get("data_array")));
        }
        Ok(rows)
    }
}

/// Maps Unity Catalog `table_type` to asset kind (`readDatabricksKind`).
pub fn read_databricks_kind(table_type: Option<&Value>) -> Option<&'static str> {
    match stringify_json(table_type, 40).to_ascii_uppercase().as_str() {
        "VIEW" | "METRIC_VIEW" => Some("View"),
        "MATERIALIZED_VIEW" => Some("Materialized View"),
        "FOREIGN" => Some("Foreign Table"),
        "" => None,
        _ => Some("Table"),
    }
}

/// Parsed Unity Catalog table, columns, and view dependencies (`(catalog, schema, table)`).
pub type ParsedDatabricksTable = (RawTable, Vec<RawColumn>, Vec<(String, String, String)>);

/// Parses one Unity Catalog `TableInfo` (`readDatabricksTable`).
pub fn read_databricks_table(
    info: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<ParsedDatabricksTable> {
    let schema = stringify_json(info.get("schema_name"), MAX_IDENTIFIER_LENGTH);
    let name = stringify_json(info.get("name"), MAX_IDENTIFIER_LENGTH);
    let kind = read_databricks_kind(info.get("table_type"))?;
    if schema.is_empty() || name.is_empty() {
        return None;
    }
    let properties = info.get("properties").and_then(Value::as_object);
    let last_commit_ms =
        properties.and_then(|p| read_count_json(p.get("delta.lastCommitTimestamp")));
    let holds_rows = kind != "View";
    let mut columns = Vec::new();
    if let Some(raw_cols) = info.get("columns").and_then(Value::as_array) {
        for (idx, col_val) in raw_cols.iter().enumerate() {
            let Some(col) = col_val.as_object() else {
                continue;
            };
            let col_name = stringify_json(col.get("name"), MAX_COLUMN_NAME_LENGTH);
            if col_name.is_empty() {
                continue;
            }
            let position = read_count_json(col.get("position"))
                .and_then(|p| usize::try_from(p).ok())
                .unwrap_or(idx)
                + 1;
            let data_type = stringify_json(
                col.get("type_text").or_else(|| col.get("type_name")),
                MAX_COLUMN_TYPE_LENGTH,
            )
            .trim()
            .to_ascii_lowercase();
            columns.push(RawColumn {
                schema: schema.clone(),
                table: name.clone(),
                column: DataAssetColumn {
                    name: col_name,
                    data_type,
                    is_nullable: col.get("nullable") != Some(&Value::Bool(false)),
                    position: position as u64,
                },
            });
        }
    }
    let mut view_sources = Vec::new();
    if let Some(deps) = info
        .get("view_dependencies")
        .and_then(|vd| vd.get("dependencies"))
        .and_then(Value::as_array)
    {
        for dep in deps {
            let full = dep
                .get("table")
                .and_then(|t| t.get("table_full_name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let parts: Vec<&str> = full.split('.').collect();
            if parts.len() == 3 && parts.iter().all(|p| !p.is_empty()) {
                view_sources.push((
                    parts[0].to_string(),
                    parts[1].to_string(),
                    parts[2].to_string(),
                ));
            }
        }
    }
    let seconds_since_change = if holds_rows {
        last_commit_ms.map(|ms| {
            let diff = now.timestamp_millis() - i64::try_from(ms).unwrap_or(0);
            if diff > 0 {
                (diff / 1000) as u64
            } else {
                0
            }
        })
    } else {
        None
    };
    let table = RawTable {
        schema,
        name,
        kind: kind.to_string(),
        estimated_rows: holds_rows
            .then(|| {
                properties.and_then(|p| read_count_json(p.get("spark.sql.statistics.numRows")))
            })
            .flatten(),
        size_in_bytes: holds_rows
            .then(|| {
                properties.and_then(|p| read_count_json(p.get("spark.sql.statistics.totalSize")))
            })
            .flatten(),
        write_count: holds_rows
            .then(|| properties.and_then(|p| read_count_json(p.get("delta.lastUpdateVersion"))))
            .flatten(),
        seconds_since_change,
        read_count: None,
        seconds_since_read: None,
        columns_are_inferred: false,
        is_change_time_from_data: false,
        columns_not_read: false,
        entity_set_name: None,
    };
    Some((table, columns, view_sources))
}

/// Parses `system.access.table_lineage` rows (`readDatabricksLineageRows`).
pub fn read_databricks_lineage_rows(
    rows: &[Map<String, Value>],
    catalog: &str,
) -> (
    Vec<CollectedLineageEdge>,
    HashMap<String, u64>,
    HashMap<String, u64>,
) {
    let mut edges = Vec::new();
    let mut written_ago: HashMap<String, u64> = HashMap::new();
    let mut read_ago: HashMap<String, u64> = HashMap::new();
    let keep = |map: &mut HashMap<String, u64>, key: String, secs: u64| {
        map.entry(key)
            .and_modify(|existing| {
                if secs < *existing {
                    *existing = secs;
                }
            })
            .or_insert(secs);
    };
    for row in rows {
        let Some(secs) = read_count_json(row.get("seconds_since_seen")) else {
            continue;
        };
        let src_cat = stringify_json(row.get("source_catalog"), MAX_IDENTIFIER_LENGTH);
        let src_schema = stringify_json(row.get("source_schema"), MAX_IDENTIFIER_LENGTH);
        let src_table = stringify_json(row.get("source_table"), MAX_IDENTIFIER_LENGTH);
        let dst_cat = stringify_json(row.get("target_catalog"), MAX_IDENTIFIER_LENGTH);
        let dst_schema = stringify_json(row.get("target_schema"), MAX_IDENTIFIER_LENGTH);
        let dst_table = stringify_json(row.get("target_table"), MAX_IDENTIFIER_LENGTH);
        if !src_table.is_empty() && src_cat.eq_ignore_ascii_case(catalog) {
            keep(&mut read_ago, data_table_key(&src_schema, &src_table), secs);
        }
        if dst_table.is_empty() || !dst_cat.eq_ignore_ascii_case(catalog) {
            continue;
        }
        keep(
            &mut written_ago,
            data_table_key(&dst_schema, &dst_table),
            secs,
        );
        if src_table.is_empty() {
            continue;
        }
        let mut m = Map::new();
        if !src_cat.eq_ignore_ascii_case(catalog) {
            m.insert("upstream_database".to_string(), Value::String(src_cat));
        }
        m.insert("upstream_schema".to_string(), Value::String(src_schema));
        m.insert("upstream_table".to_string(), Value::String(src_table));
        m.insert("downstream_schema".to_string(), Value::String(dst_schema));
        m.insert("downstream_table".to_string(), Value::String(dst_table));
        m.insert("seconds_since_seen".to_string(), json!(secs));
        if let Some(sb) = row.get("seen_by") {
            m.insert("seen_by".to_string(), sb.clone());
        }
        if let Some(edge) = read_lineage_row(&json_map_to_row(&m), "Query History") {
            if edges.len() < MAX_LINEAGE_EDGES_PER_COLLECTION {
                edges.push(edge);
            }
        }
    }
    (edges, written_ago, read_ago)
}

/// Builds `system.access.table_lineage` query (`buildDatabricksLineageQuery`).
pub fn build_databricks_lineage_query(lookback_in_seconds: u64) -> String {
    let days = lookback_in_seconds.div_ceil(86_400) + 1;
    format!(
        "SELECT source_table_catalog AS source_catalog, source_table_schema AS source_schema,
      source_table_name AS source_table, target_table_catalog AS target_catalog,
      target_table_schema AS target_schema, target_table_name AS target_table,
      CAST(unix_timestamp(current_timestamp()) - unix_timestamp(MAX(event_time)) AS BIGINT) AS seconds_since_seen,
      MAX_BY(created_by, event_time) AS seen_by
    FROM system.access.table_lineage
    WHERE event_date >= DATE_SUB(CURRENT_DATE(), {days})
      AND event_time > TIMESTAMPADD(SECOND, -{lookback_in_seconds}, CURRENT_TIMESTAMP())
      AND (source_table_catalog = :catalog OR target_table_catalog = :catalog)
      AND created_by <> current_user()
    GROUP BY 1, 2, 3, 4, 5, 6
    ORDER BY seconds_since_seen
    LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
    )
}

/// Databricks catalog session (`DatabricksCatalog`).
pub struct DatabricksCatalog {
    api: DatabricksApi,
    view_edges: Vec<CollectedLineageEdge>,
    history_edges: Vec<CollectedLineageEdge>,
    is_catalog_complete: bool,
    lineage_warnings: Vec<String>,
}

impl DatabricksCatalog {
    pub async fn open(
        connection_string: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection =
            read_databricks_connection(connection_string).map_err(EngineError::plain)?;
        let mut session = Self {
            api: DatabricksApi::new(connection, transport),
            view_edges: Vec::new(),
            history_edges: Vec::new(),
            is_catalog_complete: false,
            lineage_warnings: Vec::new(),
        };
        session.api.get_catalog().await?;
        Ok(session)
    }
}

#[async_trait]
impl CatalogSession for DatabricksCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let now = Utc::now();
        let mut tables = Vec::new();
        let mut columns = Vec::new();
        let mut schemas: Vec<String> = self
            .api
            .list_schemas()
            .await?
            .into_iter()
            .filter(|s| !s.eq_ignore_ascii_case("information_schema"))
            .collect();
        schemas.sort();
        let mut is_complete = true;
        self.view_edges.clear();
        let catalog = self.api.catalog().to_string();

        for schema in schemas {
            if tables.len() >= options.max_tables {
                is_complete = false;
                break;
            }
            let infos = match self
                .api
                .list_tables(&schema, options.max_tables - tables.len())
                .await
            {
                Ok(infos) => infos,
                Err(error) => {
                    is_complete = false;
                    warnings.push(format!(
                        "The tables of {schema} were left out: {}",
                        clamp_utf16(&error.message, 200)
                    ));
                    continue;
                }
            };
            for info in infos {
                let Some((table, table_cols, view_sources)) = read_databricks_table(&info, now)
                else {
                    continue;
                };
                for (src_db, src_schema, src_table) in view_sources {
                    let mut m = Map::new();
                    if !src_db.eq_ignore_ascii_case(&catalog) {
                        m.insert("upstream_database".to_string(), Value::String(src_db));
                    }
                    m.insert("upstream_schema".to_string(), Value::String(src_schema));
                    m.insert("upstream_table".to_string(), Value::String(src_table));
                    m.insert(
                        "downstream_schema".to_string(),
                        Value::String(table.schema.clone()),
                    );
                    m.insert(
                        "downstream_table".to_string(),
                        Value::String(table.name.clone()),
                    );
                    if let Some(edge) = read_lineage_row(&json_map_to_row(&m), "View Definition") {
                        self.view_edges.push(edge);
                    }
                }
                tables.push(table);
                for col in table_cols {
                    if columns.len() < options.max_columns {
                        columns.push(col);
                    }
                }
            }
        }

        self.is_catalog_complete = is_complete;
        self.history_edges.clear();
        self.lineage_warnings.clear();

        let lookback = read_lookback(options);
        if lookback > 0 && self.api.warehouse_id().is_none() {
            self.lineage_warnings.push(
                "Lineage from query history, and when each table was last read, need a SQL warehouse in the Databricks connection.".to_string(),
            );
        } else if lookback > 0 {
            match self
                .api
                .query(
                    &build_databricks_lineage_query(lookback),
                    &[],
                    &[("catalog", &catalog)],
                    "reading lineage (system.access.table_lineage)",
                )
                .await
            {
                Ok(rows) => {
                    let (edges, written_ago, read_ago) =
                        read_databricks_lineage_rows(&rows, &catalog);
                    self.history_edges = edges;
                    for table in &mut tables {
                        let key = data_table_key(&table.schema, &table.name);
                        if table.seconds_since_change.is_none() {
                            table.seconds_since_change = written_ago.get(&key).copied();
                        }
                        table.seconds_since_read = read_ago.get(&key).copied();
                    }
                }
                Err(error) => {
                    self.lineage_warnings.push(format!(
                        "Lineage from query history was left out (system.access.table_lineage needs SELECT on the system.access schema): {}",
                        clamp_utf16(&error.message, 200)
                    ));
                }
            }
        }

        tables.truncate(options.max_tables);
        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            is_table_list_partial: !is_complete,
            ..CatalogRead::default()
        })
    }

    async fn read_lineage(
        &mut self,
        _options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        let mut edges = self.view_edges.clone();
        edges.extend(self.history_edges.iter().cloned());
        edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
        Ok(LineageRead {
            edges,
            is_view_lineage_complete: self.is_catalog_complete,
            warnings: self.lineage_warnings.clone(),
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self.api.query(sql, params, &[], "running a check").await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }

    async fn close(self: Box<Self>) {}
}

impl std::fmt::Debug for DatabricksApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabricksApi")
            .field("host", &self.connection.host)
            .field("catalog", &self.connection.catalog)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DatabricksCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabricksCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, timed_out, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn parses_databricks_url_and_warehouse_http_path() {
        let conn = read_databricks_connection(
            "databricks://token:dapi123456@adb-123.7.azuredatabricks.net?http_path=/sql/1.0/warehouses/abc123def&catalog=main",
        );
        assert_eq!(
            conn,
            Ok(DatabricksConnection {
                host: "adb-123.7.azuredatabricks.net".to_string(),
                token: Some("dapi123456".to_string()),
                client_id: None,
                client_secret: None,
                catalog: "main".to_string(),
                warehouse_id: Some("abc123def".to_string()),
            })
        );
    }

    #[test]
    fn debug_redacts_token_and_client_secret() {
        let conn = DatabricksConnection {
            host: "adb-123.7.azuredatabricks.net".to_string(),
            token: Some("SUPER_SECRET_DATABRICKS_PAT".to_string()),
            client_id: Some("client-123".to_string()),
            client_secret: Some("SUPER_SECRET_OAUTH_CLIENT_SECRET".to_string()),
            catalog: "main".to_string(),
            warehouse_id: Some("abc123def".to_string()),
        };
        let rendered = format!("{conn:?}");
        assert!(rendered.contains("adb-123.7.azuredatabricks.net"));
        assert!(!rendered.contains("SUPER_SECRET_DATABRICKS_PAT"));
        assert!(!rendered.contains("SUPER_SECRET_OAUTH_CLIENT_SECRET"));
    }

    #[tokio::test]
    async fn covers_databricks_connection_oauth_polling_chunks_lineage_and_errors() {
        // Connection parsing: service principal URL, JSON with http:// strip, invalid inputs, endpoints path.
        let sp = read_databricks_connection(
            "databricks://client-id:client-sec@adb-1.azuredatabricks.net/analytics?http_path=/sql/1.0/endpoints/end123456",
        );
        assert!(sp.is_ok());
        if let Ok(c) = sp {
            assert_eq!(c.client_id.as_deref(), Some("client-id"));
            assert_eq!(c.client_secret.as_deref(), Some("client-sec"));
            assert_eq!(c.catalog, "analytics");
            assert_eq!(c.warehouse_id.as_deref(), Some("end123456"));
        }
        assert!(read_databricks_connection(r#"{"workspaceUrl":"https://adb-1.azuredatabricks.net/foo","accessToken":"tok","catalog":"main"}"#).is_ok());
        assert!(read_databricks_connection(
            r#"{"host":"http://bad","token":"t","catalog":"main"}"#
        )
        .is_err());
        assert!(read_databricks_connection(
            r#"{"host":"a.b.com","token":"t","catalog":"bad.cat"}"#
        )
        .is_err());
        assert!(read_databricks_connection(r#"{"host":"a.b.com","catalog":"main"}"#).is_err());
        assert!(read_databricks_connection("plain-text").is_err());

        // Retry classification with RetryInfo & 503/429.
        let retry_body = json!({
            "error_code": "TEMPORARILY_UNAVAILABLE",
            "details": [{"@type": "type.googleapis.com/google.rpc.RetryInfo", "retry_delay": "2.5s"}]
        });
        let v503 = classify_databricks_answer(&answer(503, &retry_body));
        assert_eq!(v503.and_then(|v| v.wait_in_ms), Some(2500));
        let v429 = classify_databricks_answer(&answer(429, &retry_body));
        assert_eq!(v429.and_then(|v| v.wait_in_ms), Some(2500));
        assert!(classify_databricks_answer(&answer(400, &json!({}))).is_none());

        // Kinds, table parsing, and lineage parsing edge cases.
        assert_eq!(
            read_databricks_kind(Some(&json!("MATERIALIZED_VIEW"))),
            Some("Materialized View")
        );
        assert_eq!(
            read_databricks_kind(Some(&json!("FOREIGN"))),
            Some("Foreign Table")
        );
        assert_eq!(read_databricks_kind(Some(&json!(""))), None);
        let now = Utc::now();
        let future_ts = (now.timestamp_millis() + 60_000).to_string();
        let mut tbl_info = Map::new();
        tbl_info.insert("schema_name".to_string(), json!("sales"));
        tbl_info.insert("name".to_string(), json!("orders"));
        tbl_info.insert("table_type".to_string(), json!("MANAGED"));
        tbl_info.insert(
            "properties".to_string(),
            json!({"delta.lastCommitTimestamp": future_ts}),
        );
        tbl_info.insert(
            "columns".to_string(),
            json!([
                "not-an-obj",
                {"name": ""},
                {"name": "id", "type_name": "INT", "nullable": false, "position": 0}
            ]),
        );
        let parsed = read_databricks_table(&tbl_info, now);
        assert!(parsed.is_some());
        if let Some((t, cols, _)) = parsed {
            assert_eq!(t.seconds_since_change, Some(0));
            assert_eq!(cols.len(), 1);
        }

        // read_databricks_lineage_rows: duplicate update picks min seconds, cross-catalog sets upstream_database.
        let mut lr1 = Map::new();
        lr1.insert("seconds_since_seen".to_string(), json!(100));
        lr1.insert("source_catalog".to_string(), json!("raw_cat"));
        lr1.insert("source_schema".to_string(), json!("s"));
        lr1.insert("source_table".to_string(), json!("src"));
        lr1.insert("target_catalog".to_string(), json!("main"));
        lr1.insert("target_schema".to_string(), json!("s"));
        lr1.insert("target_table".to_string(), json!("dst"));
        lr1.insert("seen_by".to_string(), json!("bot"));
        let mut lr2 = lr1.clone();
        lr2.insert("seconds_since_seen".to_string(), json!(50));
        let (edges, written, _) = read_databricks_lineage_rows(&[lr1, lr2], "main");
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].upstream_database.as_deref(), Some("raw_cat"));
        assert_eq!(written.get("s.dst"), Some(&50));

        // DatabricksApi: OAuth token exchange + cache + SQL polling (PENDING -> SUCCEEDED + chunk 1) +
        // busy FAILED + plain CANCELED + missing warehouse + OAuth error + transport error!
        let dbx_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, before| {
            if req.url.contains("/oidc/v1/token") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "oauth-tok", "expires_in": 3600}),
                ));
            }
            if req.url.contains("/result/chunks/1") {
                return Ok(answer(200, &json!({"data_array": [["2"]]})));
            }
            if req.url.contains("/api/2.0/sql/statements/stmt-poll") {
                return Ok(answer(
                    200,
                    &json!({
                        "statement_id": "stmt-poll",
                        "status": {"state": "SUCCEEDED"},
                        "manifest": {"schema": {"columns": [{"name": "c"}]}},
                        "result": {"data_array": [["1"]], "next_chunk_index": 1}
                    }),
                ));
            }
            if req.url.ends_with("/api/2.0/sql/statements/") {
                let body = match &req.body {
                    Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                    _ => "",
                };
                if body.contains("POLL_ME") {
                    return Ok(answer(
                        200,
                        &json!({"statement_id": "stmt-poll", "status": {"state": "PENDING"}}),
                    ));
                }
                if body.contains("BUSY_ME") {
                    return Ok(answer(
                        200,
                        &json!({"statement_id": "s2", "status": {"state": "FAILED", "error": {"error_code": "TEMPORARILY_UNAVAILABLE", "message": "busy"}}}),
                    ));
                }
                if body.contains("CANCEL_ME") {
                    return Ok(answer(
                        200,
                        &json!({"statement_id": "s3", "status": {"state": "CANCELED"}}),
                    ));
                }
                if body.contains("NO_ID") {
                    return Ok(answer(200, &json!({"status": {"state": "PENDING"}})));
                }
                if body.contains("ERR_403") {
                    return Ok(answer(
                        403,
                        &json!({
                            "error_code": "PERMISSION_DENIED",
                            "message": "denied",
                            "details": [{"@type": "type.googleapis.com/google.rpc.RequestInfo", "request_id": "req-123"}]
                        }),
                    ));
                }
                if body.contains("TIMEOUT") {
                    return Err(timed_out());
                }
            }
            if req.url.contains("/unity-catalog/schemas") {
                if before == 0 {
                    return Ok(answer(
                        200,
                        &json!({"schemas": [{"name": "s1"}], "next_page_token": "p2"}),
                    ));
                }
                return Ok(answer(200, &json!({"schemas": [{"name": "s2"}]})));
            }
            Ok(HttpResponse::new(500, "unexpected", BTreeMap::new()))
        });
        let conn_sp = DatabricksConnection {
            host: "adb-1.azuredatabricks.net".to_string(),
            token: None,
            client_id: Some("cid".to_string()),
            client_secret: Some("csec".to_string()),
            catalog: "main".to_string(),
            warehouse_id: Some("wh123456".to_string()),
        };
        let mut api = DatabricksApi::new(conn_sp, dbx_mock);
        api.skip_poll_sleep = true;
        api.retry = api.retry.without_sleep();
        assert!(format!("{api:?}").contains("adb-1.azuredatabricks.net"));
        assert_eq!(
            api.list_schemas().await.ok(),
            Some(vec!["s1".to_string(), "s2".to_string()])
        );
        assert_eq!(
            api.query("SELECT POLL_ME", &["a".into()], &[], "q")
                .await
                .ok()
                .map(|r| r.len()),
            Some(2)
        );
        assert!(api
            .query("SELECT BUSY_ME", &[], &[], "q")
            .await
            .is_err_and(|e| e.busy.is_some()));
        assert!(api.query("SELECT CANCEL_ME", &[], &[], "q").await.is_err());
        assert!(api.query("SELECT NO_ID", &[], &[], "q").await.is_err());
        assert!(api.query("SELECT ERR_403", &[], &[], "q").await.is_err());
        assert!(api.query("SELECT TIMEOUT", &[], &[], "q").await.is_err());

        // No warehouse_id returns clear error.
        let mut no_wh_api = DatabricksApi::new(
            DatabricksConnection {
                host: "adb-1.azuredatabricks.net".to_string(),
                token: Some("pat".to_string()),
                client_id: None,
                client_secret: None,
                catalog: "main".to_string(),
                warehouse_id: None,
            },
            FakeApi::new(|_, _| Ok(answer(401, &json!({"error": "invalid_client"})))),
        );
        assert!(no_wh_api.query("SELECT 1", &[], &[], "q").await.is_err());
        let _ = no_wh_api.get_catalog().await;
    }

    #[tokio::test]
    async fn databricks_catalog_open_read_lineage_aggregate_and_warnings_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Also cover `httpPath` query-string parsing.
        let parsed = read_databricks_connection(
            "databricks://token:pat@adb-1.azuredatabricks.net/main?httpPath=/sql/1.0/warehouses/a1b2c3d4e5f60708",
        )?;
        assert_eq!(parsed.warehouse_id.as_deref(), Some("a1b2c3d4e5f60708"));

        let conn_json = json!({
            "host": "adb-1.azuredatabricks.net",
            "token": "pat",
            "catalog": "main",
            "warehouseId": "a1b2c3d4e5f60708",
        })
        .to_string();

        let mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/unity-catalog/catalogs/main") {
                Ok(answer(200, &json!({"name": "main"})))
            } else if req.url.contains("/unity-catalog/schemas") {
                Ok(answer(
                    200,
                    &json!({"schemas": [{"name": "analytics"}, {"name": "broken"}, {"name": "information_schema"}]}),
                ))
            } else if req.url.contains("schema_name=broken") {
                Ok(HttpResponse::new(
                    403,
                    "plain forbidden text",
                    BTreeMap::new(),
                ))
            } else if req.url.contains("schema_name=analytics") {
                Ok(answer(
                    200,
                    &json!({
                        "tables": [
                            {
                                "schema_name": "analytics",
                                "name": "orders",
                                "table_type": "MANAGED",
                                "updated_at": 1700000000000i64,
                                "properties": {
                                    "spark.sql.statistics.numRows": "500",
                                    "spark.sql.statistics.totalSize": "2048",
                                    "delta.lastUpdateVersion": "4"
                                },
                                "columns": [
                                    {"name": "id", "type_text": "BIGINT", "nullable": false, "position": 0}
                                ]
                            },
                            {
                                "schema_name": "analytics",
                                "name": "orders_v",
                                "table_type": "VIEW",
                                "view_dependencies": {
                                    "dependencies": [
                                        {"table": {"table_full_name": "main.analytics.orders"}},
                                        {"table": {"table_full_name": "other_cat.raw.events"}}
                                    ]
                                },
                                "columns": []
                            }
                        ]
                    }),
                ))
            } else if req.url.contains("/api/2.0/sql/statements") {
                let body = match &req.body {
                    Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                    _ => "",
                };
                if body.contains("table_lineage") {
                    Ok(answer(
                        200,
                        &json!({
                            "statement_id": "st-lin",
                            "status": {"state": "SUCCEEDED"},
                            "manifest": {
                                "schema": {
                                    "columns": [
                                        {"name": "source_catalog"},
                                        {"name": "source_schema"},
                                        {"name": "source_table"},
                                        {"name": "target_catalog"},
                                        {"name": "target_schema"},
                                        {"name": "target_table"},
                                        {"name": "seconds_since_seen"},
                                        {"name": "seen_by"}
                                    ]
                                }
                            },
                            "result": {
                                "data_array": [
                                    ["main", "analytics", "orders", "main", "analytics", "orders_v", "30", "etl"]
                                ]
                            }
                        }),
                    ))
                } else {
                    Ok(answer(
                        200,
                        &json!({
                            "statement_id": "st-agg",
                            "status": {"state": "SUCCEEDED"},
                            "manifest": {"schema": {"columns": [{"name": "cnt"}]}},
                            "result": {"data_array": [["42"]]}
                        }),
                    ))
                }
            } else {
                Ok(HttpResponse::new(404, "missing", BTreeMap::new()))
            }
        });

        let mut cat = DatabricksCatalog::open(&conn_json, mock)
            .await
            .map_err(EngineError::into_message)?;
        assert!(format!("{cat:?}").contains("adb-1.azuredatabricks.net"));
        assert_eq!(cat.api.catalog(), "main");
        assert_eq!(cat.api.warehouse_id(), Some("a1b2c3d4e5f60708"));

        let opts = TableHealthCollectOptions {
            query_history_lookback_in_seconds: 3600,
            ..TableHealthCollectOptions::new()
        };
        let read = cat.read(&opts).await.map_err(EngineError::into_message)?;
        assert_eq!(read.tables.len(), 2);
        assert_eq!(read.columns.len(), 1);
        assert!(read.is_table_list_partial);
        assert!(!read.warnings.is_empty());

        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(lin.edges.len(), 3);

        let agg = cat
            .read_aggregate("SELECT COUNT(*) AS cnt FROM analytics.orders", &[], None)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(agg.len(), 1);
        Box::new(cat).close().await;

        // Without warehouseId -> lineage_warnings explains warehouse requirement.
        let no_wh_json = json!({
            "host": "adb-1.azuredatabricks.net",
            "token": "pat",
            "catalog": "main",
        })
        .to_string();
        let no_wh_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/unity-catalog/catalogs/main") {
                Ok(answer(200, &json!({"name": "main"})))
            } else if req.url.contains("/unity-catalog/schemas") {
                Ok(answer(200, &json!({"schemas": []})))
            } else {
                Ok(answer(200, &json!({})))
            }
        });
        let mut no_wh_cat = DatabricksCatalog::open(&no_wh_json, no_wh_mock)
            .await
            .map_err(EngineError::into_message)?;
        let _ = no_wh_cat
            .read(&opts)
            .await
            .map_err(EngineError::into_message)?;
        let lin_warn = no_wh_cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!lin_warn.warnings.is_empty());
        Ok(())
    }
}
