//! Databricks Unity Catalog + SQL Statement Execution API table-health collector
//! (`DatabricksApi.ts` and `DatabricksCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness_with_restarts, json_map_to_row, read_count_json, stringify_json,
    CheckQueryRunner, CollectCtx, GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use http::Method;
use ou_data_source_reader::http::{
    busy_of_exchange, classify_databricks_answer, read_error_code, DataCheckRestarts,
    DataSourceBusy, DataSourceHttpRetry, EngineError, DATABRICKS_BUSY_STATEMENT_CODES,
};
use ou_data_source_reader::warehouse::build_databricks_lineage_query;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use ou_security_connectors::transport::{HttpBody, HttpRequest};
use std::sync::Arc;
use std::time::Instant;

const FIRST_WAIT_SECS: u64 = 30;
const STATEMENT_DEADLINE: Duration = Duration::from_secs(4 * 60);
const POLL_WAIT: Duration = Duration::from_millis(1_500);
const MAX_CHUNKS: usize = 50;
const MAX_PAGES: usize = 200;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_COLUMN_NAME_LEN: usize = 240;
const MAX_COLUMN_TYPE_LEN: usize = 120;

/// Parsed Databricks Unity Catalog connection (`DatabricksConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct DatabricksConnection {
    /// Workspace host (e.g., `adb-123456.7.azuredatabricks.net`).
    pub host: String,
    /// Personal Access Token (mutually exclusive with OAuth2 M2M).
    pub token: Option<String>,
    /// OAuth2 service principal client ID.
    pub client_id: Option<String>,
    /// OAuth2 service principal client secret.
    pub client_secret: Option<String>,
    /// Unity Catalog name.
    pub catalog: String,
    /// Optional SQL warehouse ID for running aggregate checks & freshness reads.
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

fn read_warehouse_id(value: Option<&Value>) -> Option<String> {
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
    ((6..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

fn from_url(value: &str) -> Option<Map<String, Value>> {
    let url = Url::parse(value).ok()?;
    let user = percent_decode(url.username()).unwrap_or_default();
    let password = percent_decode(url.password().unwrap_or_default()).unwrap_or_default();
    let path = percent_decode(url.path().trim_start_matches('/')).unwrap_or_default();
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

/// Parses a Databricks connection string (JSON or `databricks://` URL).
pub fn read_databricks_connection(value: &str) -> Result<DatabricksConnection, String> {
    let trimmed = value.trim();
    let raw = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else if trimmed
        .get(..13)
        .is_some_and(|p| p.eq_ignore_ascii_case("databricks://"))
    {
        from_url(trimmed).unwrap_or_default()
    } else {
        Map::new()
    };

    let read_str = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let raw_host = read_str("host");
    let host = if raw_host.contains("://") {
        Url::parse(&raw_host)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default()
    } else {
        raw_host.trim_end_matches('/').to_string()
    }
    .to_ascii_lowercase();

    let token = Some(read_str("token")).filter(|s| !s.is_empty());
    let client_id = Some(read_str("clientId")).filter(|s| !s.is_empty());
    let client_secret = Some(read_str("clientSecret")).filter(|s| !s.is_empty());
    let catalog = read_str("catalog");
    let warehouse_id = read_warehouse_id(raw.get("warehouseId").or_else(|| raw.get("httpPath")));

    if !is_valid_host(&host) {
        return Err("The Databricks connection needs a valid workspace host.".to_string());
    }
    if token.is_none() && (client_id.is_none() || client_secret.is_none()) {
        return Err(
            "The Databricks connection needs a personal access token or OAuth2 clientId and clientSecret."
                .to_string(),
        );
    }
    if !is_valid_catalog(&catalog) {
        return Err("The Databricks connection needs a Unity Catalog name.".to_string());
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

fn read_databricks_kind(table_type: Option<&Value>) -> Option<&'static str> {
    match stringify_json(table_type, 40).to_ascii_uppercase().as_str() {
        "VIEW" | "METRIC_VIEW" => Some(asset_kind::VIEW),
        "MATERIALIZED_VIEW" => Some(asset_kind::MATERIALIZED_VIEW),
        "FOREIGN" => Some(asset_kind::FOREIGN_TABLE),
        "" => None,
        _ => Some(asset_kind::TABLE),
    }
}

fn read_databricks_rows(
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
    let Some(rows_arr) = data_array.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows_arr.len());
    for row_val in rows_arr {
        let Some(cells) = row_val.as_array() else {
            continue;
        };
        let mut map = Map::new();
        for (idx, name) in names.iter().enumerate() {
            map.insert(name.clone(), cells.get(idx).cloned().unwrap_or(Value::Null));
        }
        out.push(map);
    }
    out
}

struct DatabricksApiClient {
    connection: DatabricksConnection,
    base_url: String,
    retry: DataSourceHttpRetry,
    oauth_token: Option<(String, i64)>,
    poll_wait: Duration,
    statement_deadline: Duration,
}

impl DatabricksApiClient {
    fn new(
        connection: DatabricksConnection,
        base_url: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
        poll_wait: Duration,
    ) -> Self {
        let transport = Arc::new(GuardedHttpClient::new(trusted_cas, policy, REQUEST_TIMEOUT));
        Self {
            connection,
            base_url: base_url.trim_end_matches('/').to_string(),
            retry: DataSourceHttpRetry::new(transport, classify_databricks_answer, "Databricks"),
            oauth_token: None,
            poll_wait,
            statement_deadline: STATEMENT_DEADLINE,
        }
    }

    #[cfg(test)]
    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    async fn bearer_token(&mut self) -> Result<String, EngineError> {
        if let Some(pat) = &self.connection.token {
            return Ok(pat.clone());
        }
        let now_ms = Utc::now().timestamp_millis();
        if let Some((tok, exp_ms)) = &self.oauth_token {
            if *exp_ms - 60_000 > now_ms {
                return Ok(tok.clone());
            }
        }
        let cid = self.connection.client_id.as_deref().unwrap_or_default();
        let csec = self.connection.client_secret.as_deref().unwrap_or_default();
        let basic = STANDARD.encode(format!("{cid}:{csec}"));
        let url = format!("{}/oidc/v1/token", self.base_url);
        let exchange = self
            .retry
            .exchange(true, true, move |_attempt| {
                let url = url.clone();
                let basic = basic.clone();
                async move {
                    let mut req = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT)
                        .header("Authorization", format!("Basic {basic}"))
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .header("Accept", "application/json");
                    req.body = Some(HttpBody::Text(
                        "grant_type=client_credentials&scope=all-apis".to_string(),
                    ));
                    Ok(req)
                }
            })
            .await
            .map_err(|e| {
                EngineError::network(format!("Databricks OAuth2 sign-in failed: {}", e.message))
            })?;
        let resp = &exchange.response;
        if resp.status >= 400 {
            let message = format!(
                "Databricks OAuth2 sign-in returned HTTP {}: {}",
                resp.status,
                utf16_prefix(&resp.body_text, 200)
            );
            let busy = busy_of_exchange(&exchange, None, Utc::now().timestamp_millis());
            return Err(match busy {
                Some(busy) => EngineError::busy(message, busy),
                None => EngineError::plain(message),
            });
        }
        let parsed: Value = serde_json::from_str(&resp.body_text)
            .map_err(|_| EngineError::plain("Databricks OAuth2 did not return valid JSON."))?;
        let tok = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                EngineError::plain("Databricks OAuth2 response contained no access_token.")
            })?
            .to_string();
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|s| *s > 0)
            .unwrap_or(3600);
        self.oauth_token = Some((tok.clone(), now_ms + expires_in * 1000));
        Ok(tok)
    }

    async fn send_api(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        operation: &str,
    ) -> Result<Map<String, Value>, EngineError> {
        let token = self.bearer_token().await?;
        let url = format!("{}{path}", self.base_url);
        let payload = body.map(Value::to_string);
        let is_safe_to_repeat = method == Method::GET;
        let exchange = self
            .retry
            .exchange(is_safe_to_repeat, true, move |_attempt| {
                let method = method.clone();
                let url = url.clone();
                let token = token.clone();
                let payload = payload.clone();
                async move {
                    let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
                        .header("Accept", "application/json")
                        .header("Authorization", format!("Bearer {token}"));
                    if let Some(json_text) = payload {
                        req = req.header("Content-Type", "application/json");
                        req.body = Some(HttpBody::Text(json_text));
                    }
                    Ok(req)
                }
            })
            .await
            .map_err(|e| {
                EngineError::network(format!(
                    "Databricks could not be reached while {operation}: {}",
                    e.message
                ))
            })?;
        let resp = &exchange.response;
        if (300..400).contains(&resp.status) {
            return Err(EngineError::plain(format!(
                "Databricks returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            )));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let error_code = read_error_code(parsed.as_ref().and_then(|o| o.get("error_code")));
            let msg = parsed
                .as_ref()
                .and_then(|o| o.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            let message = format!(
                "Databricks returned HTTP {} while {operation}: {msg}",
                resp.status
            );
            let busy = busy_of_exchange(&exchange, error_code, Utc::now().timestamp_millis());
            return Err(match busy {
                Some(busy) => EngineError::busy(message, busy),
                None => EngineError::plain(message),
            });
        }
        let status = resp.status;
        parsed.ok_or_else(|| {
            EngineError::plain(format!(
                "Databricks returned non-JSON body (HTTP {status}) while {operation}."
            ))
        })
    }

    async fn list_paginated(
        &mut self,
        base_path: &str,
        array_key: &str,
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let mut items = Vec::new();
        let mut next_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        for _ in 0..MAX_PAGES {
            let path = match &next_token {
                Some(tok) => {
                    let sep = if base_path.contains('?') { '&' } else { '?' };
                    let enc: String =
                        url::form_urlencoded::byte_serialize(tok.as_bytes()).collect();
                    format!("{base_path}{sep}page_token={enc}")
                }
                None => base_path.to_string(),
            };
            let body = self.send_api(Method::GET, &path, None, operation).await?;
            if let Some(arr) = body.get(array_key).and_then(Value::as_array) {
                for val in arr {
                    if let Some(obj) = val.as_object() {
                        items.push(obj.clone());
                    }
                }
            }
            let tok = body
                .get("next_page_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            match tok {
                Some(t) if seen_tokens.insert(t.clone()) => next_token = Some(t),
                _ => break,
            }
        }
        Ok(items)
    }

    async fn query_sql(
        &mut self,
        statement: &str,
        params: &[String],
        named_params: &[(&str, &str)],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let warehouse_id = self
            .connection
            .warehouse_id
            .as_deref()
            .ok_or_else(|| {
                EngineError::plain("Databricks SQL checks require a warehouseId on the connection.")
            })?
            .to_string();
        let mut payload = Map::new();
        payload.insert("warehouse_id".to_string(), json!(warehouse_id));
        payload.insert("catalog".to_string(), json!(self.connection.catalog));
        payload.insert("statement".to_string(), json!(statement));
        payload.insert(
            "wait_timeout".to_string(),
            json!(format!("{FIRST_WAIT_SECS}s")),
        );
        payload.insert("on_wait_timeout".to_string(), json!("CONTINUE"));
        payload.insert("disposition".to_string(), json!("INLINE"));
        payload.insert("format".to_string(), json!("JSON_ARRAY"));
        let mut parameters: Vec<Value> = params
            .iter()
            .enumerate()
            .map(|(idx, val)| {
                json!({ "name": format!("p{}", idx + 1), "value": val, "type": "STRING" })
            })
            .collect();
        for (name, val) in named_params {
            parameters.push(json!({ "name": name, "value": val, "type": "STRING" }));
        }
        if !parameters.is_empty() {
            payload.insert("parameters".to_string(), Value::Array(parameters));
        }

        let started = Instant::now();
        let mut answer = self
            .send_api(
                Method::POST,
                "/api/2.0/sql/statements",
                Some(&Value::Object(payload)),
                operation,
            )
            .await?;
        let stmt_id = answer
            .get("statement_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let encoded_id: String = url::form_urlencoded::byte_serialize(stmt_id.as_bytes()).collect();

        loop {
            let state = answer
                .get("status")
                .and_then(|s| s.get("state"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(state, "SUCCEEDED" | "FAILED" | "CANCELED" | "CLOSED") {
                if state != "SUCCEEDED" {
                    let msg = answer
                        .get("status")
                        .and_then(|s| s.get("error"))
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    let message = format!("Databricks statement {state}: {msg}");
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
            if stmt_id.is_empty() {
                return Err(EngineError::plain(
                    "Databricks did not return a statement_id.",
                ));
            }
            if started.elapsed() > self.statement_deadline {
                let _ = self
                    .send_api(
                        Method::POST,
                        &format!("/api/2.0/sql/statements/{encoded_id}/cancel"),
                        None,
                        "cancelling statement",
                    )
                    .await;
                return Err(EngineError::plain(
                    "Databricks statement did not finish in time.",
                ));
            }
            if !self.poll_wait.is_zero() {
                tokio::time::sleep(self.poll_wait).await;
            }
            answer = self
                .send_api(
                    Method::GET,
                    &format!("/api/2.0/sql/statements/{encoded_id}"),
                    None,
                    operation,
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
                .send_api(
                    Method::GET,
                    &format!("/api/2.0/sql/statements/{encoded_id}/result/chunks/{chunk_str}"),
                    None,
                    operation,
                )
                .await?;
            rows.extend(read_databricks_rows(&manifest, result.get("data_array")));
        }
        Ok(rows)
    }
}

#[async_trait]
impl CheckQueryRunner for DatabricksApiClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self.query_sql(sql, params, &[], "running a check").await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }
}

pub(super) async fn collect_databricks(
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let connection = read_databricks_connection(ctx.connection_string)?;
    let base_url = format!("https://{}", connection.host);
    collect_databricks_at(connection, base_url, ctx, POLL_WAIT).await
}

#[cfg(test)]
pub(super) async fn collect_databricks_with_base_url(
    connection_string: &str,
    base_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let connection = read_databricks_connection(connection_string)?;
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    collect_databricks_at(connection, base_url.to_string(), &ctx, Duration::ZERO).await
}

async fn collect_databricks_at(
    connection: DatabricksConnection,
    base_url: String,
    ctx: &CollectCtx<'_>,
    poll_wait: Duration,
) -> Result<TableHealthSnapshot, String> {
    let CollectCtx {
        connection_string,
        work,
        secrets,
        trusted_cas,
        policy,
    } = *ctx;
    let catalog_name = connection.catalog.clone();
    let has_warehouse = connection.warehouse_id.is_some();
    let mut api = DatabricksApiClient::new(connection, base_url, trusted_cas, policy, poll_wait);
    #[cfg(test)]
    if poll_wait.is_zero() {
        api = api.without_sleep();
    }
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let mut tables = Vec::new();
    let mut columns: Vec<ColumnRow> = Vec::new();
    let mut view_edges = Vec::new();
    let mut is_catalog_complete = true;

    let encoded_cat: String =
        url::form_urlencoded::byte_serialize(catalog_name.as_bytes()).collect();
    let schemas = api
        .list_paginated(
            &format!("/api/2.1/unity-catalog/schemas?catalog_name={encoded_cat}"),
            "schemas",
            "listing Unity Catalog schemas",
        )
        .await
        .map_err(EngineError::into_message)?;

    for schema_obj in schemas {
        let schema_name = stringify_json(schema_obj.get("name"), MAX_IDENTIFIER_LENGTH);
        if schema_name.is_empty() || schema_name.eq_ignore_ascii_case("information_schema") {
            continue;
        }
        if tables.len() >= work.max_tables {
            is_catalog_complete = false;
            break;
        }
        let encoded_schema: String =
            url::form_urlencoded::byte_serialize(schema_name.as_bytes()).collect();
        match api
            .list_paginated(
                &format!(
                    "/api/2.1/unity-catalog/tables?catalog_name={encoded_cat}&schema_name={encoded_schema}"
                ),
                "tables",
                "listing Unity Catalog tables",
            )
            .await
        {
            Ok(table_infos) => {
                for info in table_infos {
                    if tables.len() >= work.max_tables {
                        break;
                    }
                    let name = stringify_json(info.get("name"), MAX_IDENTIFIER_LENGTH);
                    let Some(kind) = read_databricks_kind(info.get("table_type")) else {
                        continue;
                    };
                    if name.is_empty() {
                        continue;
                    }
                    let holds_rows = kind != asset_kind::VIEW;
                    let props = info.get("properties").and_then(Value::as_object);
                    let seconds_since_change = if holds_rows {
                        props
                            .and_then(|p| read_count_json(p.get("delta.lastCommitTimestamp")))
                            .map(|ms| {
                                let diff = collected_at.timestamp_millis()
                                    - i64::try_from(ms).unwrap_or(0);
                                if diff > 0 { (diff / 1000) as u64 } else { 0 }
                            })
                    } else {
                        None
                    };
                    tables.push(RawTable {
                        schema: schema_name.clone(),
                        name: name.clone(),
                        kind: kind.to_string(),
                        estimated_rows: holds_rows
                            .then(|| props.and_then(|p| read_count_json(p.get("spark.sql.statistics.numRows"))))
                            .flatten(),
                        size_in_bytes: holds_rows
                            .then(|| props.and_then(|p| read_count_json(p.get("spark.sql.statistics.totalSize"))))
                            .flatten(),
                        write_count: holds_rows
                            .then(|| props.and_then(|p| read_count_json(p.get("delta.lastUpdateVersion"))))
                            .flatten(),
                        seconds_since_change,
                        read_count: None,
                        seconds_since_read: None,
                        columns: None,
                        columns_are_inferred: None,
                        is_change_time_from_data: None,
                        columns_not_read: None,
                        entity_set_name: None,
                    });
                    if let Some(raw_cols) = info.get("columns").and_then(Value::as_array) {
                        for (idx, col_val) in raw_cols.iter().enumerate() {
                            if columns.len() >= work.max_columns {
                                break;
                            }
                            let Some(col) = col_val.as_object() else { continue };
                            let col_name = stringify_json(col.get("name"), MAX_COLUMN_NAME_LEN);
                            if col_name.is_empty() {
                                continue;
                            }
                            let pos = read_count_json(col.get("position"))
                                .map(|p| p + 1)
                                .unwrap_or((idx + 1) as u64);
                            let data_type = stringify_json(
                                col.get("type_text").or_else(|| col.get("type_name")),
                                MAX_COLUMN_TYPE_LEN,
                            )
                            .to_ascii_lowercase();
                            columns.push(ColumnRow {
                                schema: schema_name.clone(),
                                table: name.clone(),
                                column: DatabaseAgentColumn {
                                    name: col_name,
                                    data_type,
                                    is_nullable: col.get("nullable") != Some(&Value::Bool(false)),
                                    position: pos,
                                },
                            });
                        }
                    }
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
                                view_edges.push(CollectedLineageEdge {
                                    source: VIEW_DEFINITION_SOURCE.to_string(),
                                    upstream_database: (!parts[0].eq_ignore_ascii_case(&catalog_name))
                                        .then(|| parts[0].to_string()),
                                    upstream_schema: parts[1].to_string(),
                                    upstream_table: parts[2].to_string(),
                                    downstream_schema: schema_name.clone(),
                                    downstream_table: name.clone(),
                                    seconds_since_seen: None,
                                    seen_by: None,
                                    column_mappings: Vec::new(),
                                });
                            }
                        }
                    }
                }
            }
            Err(err) => {
                is_catalog_complete = false;
                warnings.push(format!(
                    "Tables of schema {schema_name} were left out: {}",
                    utf16_prefix(&err.message, 200)
                ));
            }
        }
    }

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let mut edges = view_edges;
        let mut lineage_warnings = Vec::new();
        if !has_warehouse {
            lineage_warnings.push(
                "Lineage from query history, and when each table was last read, need a SQL warehouse in the Databricks connection."
                    .to_string(),
            );
        } else {
            let sql = build_databricks_lineage_query(
                work.query_history_lookback_in_seconds,
                MAX_LINEAGE_EDGES_PER_COLLECTION,
            );
            match api
                .query_sql(
                    &sql,
                    &[],
                    &[("catalog", catalog_name.as_str())],
                    "reading lineage (system.access.table_lineage)",
                )
                .await
            {
                Ok(rows) => {
                    let parsed = read_databricks_lineage_rows(&rows, &catalog_name);
                    edges.extend(parsed.edges);
                    for table in &mut tables {
                        let key = data_table_key(&table.schema, &table.name);
                        if table.seconds_since_change.is_none() {
                            table.seconds_since_change = parsed.written_ago.get(&key).copied();
                        }
                        table.seconds_since_read = parsed.read_ago.get(&key).copied();
                    }
                }
                Err(error) => {
                    lineage_warnings.push(format!(
                        "Lineage from query history was left out (system.access.table_lineage needs SELECT on the system.access schema): {}",
                        utf16_prefix(&error.message, 200)
                    ));
                }
            }
        }
        edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
        Some(LineageRead {
            edges,
            is_view_lineage_complete: is_catalog_complete,
            warnings: lineage_warnings,
        })
    } else {
        None
    };

    let restarts = if poll_wait.is_zero() {
        DataCheckRestarts::new().without_sleep()
    } else {
        DataCheckRestarts::new()
    };
    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness_with_restarts(work, secrets, collected_at, &mut api, restarts)
            .await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "databricks",
        connection_string,
        collected_at,
        catalog,
        lineage,
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: !is_catalog_complete,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

struct DatabricksLineageRows {
    edges: Vec<CollectedLineageEdge>,
    written_ago: HashMap<String, u64>,
    read_ago: HashMap<String, u64>,
}

fn read_databricks_lineage_rows(
    rows: &[Map<String, Value>],
    catalog: &str,
) -> DatabricksLineageRows {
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
        if let Some(edge) = read_lineage_rows(&[json_map_to_row(&m)], QUERY_HISTORY_SOURCE)
            .into_iter()
            .next()
        {
            if edges.len() < MAX_LINEAGE_EDGES_PER_COLLECTION {
                edges.push(edge);
            }
        }
    }
    DatabricksLineageRows {
        edges,
        written_ago,
        read_ago,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::{
        extract::Path,
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn test_connection() -> DatabricksConnection {
        DatabricksConnection {
            host: "adb-123456.7.azuredatabricks.net".to_string(),
            token: Some("dapi-test-token".to_string()),
            client_id: None,
            client_secret: None,
            catalog: "prod_cat".to_string(),
            warehouse_id: Some("abc123456789".to_string()),
        }
    }

    #[test]
    fn from_url_parses_pat_and_oauth_urls() -> Result<(), String> {
        let pat = read_databricks_connection(
            "databricks://token:dapi12345@adb-123456.7.azuredatabricks.net/prod_cat?http_path=/sql/1.0/warehouses/abc123456789",
        )?;
        assert_eq!(pat.host, "adb-123456.7.azuredatabricks.net");
        assert_eq!(pat.token.as_deref(), Some("dapi12345"));
        assert!(pat.client_id.is_none());
        assert_eq!(pat.catalog, "prod_cat");
        assert_eq!(pat.warehouse_id.as_deref(), Some("abc123456789"));

        let oauth = read_databricks_connection(
            "databricks://sp-client:sp-secret@adb-123456.7.azuredatabricks.net?ConnCatalog=analytics&httpPath=/sql/1.0/warehouses/xyz987654321",
        )?;
        assert!(oauth.token.is_none());
        assert_eq!(oauth.client_id.as_deref(), Some("sp-client"));
        assert_eq!(oauth.client_secret.as_deref(), Some("sp-secret"));
        assert_eq!(oauth.catalog, "analytics");
        assert_eq!(oauth.warehouse_id.as_deref(), Some("xyz987654321"));
        Ok(())
    }

    #[tokio::test]
    async fn send_api_reports_http_errors_redirects_and_non_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/json-err",
                get(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "message": "Permission denied" })),
                    )
                }),
            )
            .route(
                "/plain-err",
                get(|| async { (StatusCode::BAD_GATEWAY, "gateway down") }),
            )
            .route(
                "/redirect",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(axum::http::header::LOCATION, "https://example.com")],
                    )
                        .into_response()
                }),
            )
            .route("/not-json", get(|| async { (StatusCode::OK, "plain") }));

        let addr = serve(app).await?;
        let mut client = DatabricksApiClient::new(
            test_connection(),
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let err_json = client
            .send_api(Method::GET, "/json-err", None, "listing schemas")
            .await
            .err()
            .ok_or("expected 403")?;
        assert!(err_json.message.contains("HTTP 403"));
        assert!(err_json.message.contains("Permission denied"));
        assert!(err_json.busy.is_none());

        let err_plain = client
            .send_api(Method::GET, "/plain-err", None, "listing schemas")
            .await
            .err()
            .ok_or("expected 502")?;
        assert!(err_plain.message.contains("HTTP 502"));
        assert!(err_plain.message.contains("gateway down"));

        let err_redir = client
            .send_api(Method::GET, "/redirect", None, "listing schemas")
            .await
            .err()
            .ok_or("expected 302")?;
        assert!(err_redir.message.contains("redirect"));

        let err_non_json = client
            .send_api(Method::GET, "/not-json", None, "listing schemas")
            .await
            .err()
            .ok_or("expected non-json")?;
        assert!(err_non_json.message.contains("non-JSON"));
        Ok(())
    }

    #[tokio::test]
    async fn query_sql_fetches_chunks_reports_failures_and_cancels_on_deadline(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cancels = Arc::new(AtomicUsize::new(0));
        let cancels_bg = Arc::clone(&cancels);
        let chunks = Arc::new(AtomicUsize::new(0));
        let chunks_bg = Arc::clone(&chunks);

        let app = Router::new()
            .route(
                "/api/2.0/sql/statements",
                post(|Json(body): Json<Value>| async move {
                    let sql = body
                        .get("statement")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if sql.contains("CHUNKED") {
                        assert_eq!(
                            body.get("parameters")
                                .and_then(Value::as_array)
                                .map(Vec::len),
                            Some(1)
                        );
                        Json(json!({
                            "statement_id": "stmt-chunks",
                            "status": { "state": "SUCCEEDED" },
                            "manifest": { "schema": { "columns": [{ "name": "id" }] } },
                            "result": { "data_array": [["1"]], "next_chunk_index": 1 }
                        }))
                    } else if sql.contains("TIMEOUT") {
                        Json(json!({
                            "statement_id": "stmt-slow",
                            "status": { "state": "RUNNING" }
                        }))
                    } else {
                        Json(json!({
                            "statement_id": "stmt-fail",
                            "status": {
                                "state": "FAILED",
                                "error": { "message": "Syntax error" }
                            }
                        }))
                    }
                }),
            )
            .route(
                "/api/2.0/sql/statements/{id}/result/chunks/{chunk}",
                get(move |Path((id, chunk)): Path<(String, String)>| {
                    let hits = Arc::clone(&chunks_bg);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(id, "stmt-chunks");
                        assert_eq!(chunk, "1");
                        Json(json!({ "data_array": [["2"], ["3"]] }))
                    }
                }),
            )
            .route(
                "/api/2.0/sql/statements/{id}/cancel",
                post(move |Path(id): Path<String>| {
                    let hits = Arc::clone(&cancels_bg);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(id, "stmt-slow");
                        Json(json!({}))
                    }
                }),
            );

        let addr = serve(app).await?;
        let mut client = DatabricksApiClient::new(
            test_connection(),
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let rows = client
            .query_sql("SELECT CHUNKED", &["p1".to_string()], &[], "chunked query")
            .await
            .map_err(|e| format!("chunked query failed: {e}"))?;
        assert_eq!(chunks.load(Ordering::SeqCst), 1);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].get("id"), Some(&json!("3")));

        let fail_err = client
            .query_sql("SELECT BAD", &[], &[], "failed query")
            .await
            .err()
            .ok_or("expected FAILED error")?;
        assert!(fail_err.message.contains("FAILED"));
        assert!(fail_err.message.contains("Syntax error"));
        assert!(fail_err.busy.is_none());

        client.statement_deadline = Duration::ZERO;
        let timeout_err = client
            .query_sql("SELECT TIMEOUT", &[], &[], "slow query")
            .await
            .err()
            .ok_or("expected timeout error")?;
        assert!(timeout_err.message.contains("did not finish in time"));
        assert!(timeout_err.busy.is_none());
        assert_eq!(cancels.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn retries_transient_oauth_get_and_undone_statement_only(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let token_hits = Arc::new(AtomicUsize::new(0));
        let token_hits_bg = Arc::clone(&token_hits);
        let stmt_undone_hits = Arc::new(AtomicUsize::new(0));
        let stmt_undone_bg = Arc::clone(&stmt_undone_hits);
        let stmt_bare_503_hits = Arc::new(AtomicUsize::new(0));
        let stmt_bare_503_bg = Arc::clone(&stmt_bare_503_hits);
        let stmt_quota_429_hits = Arc::new(AtomicUsize::new(0));
        let stmt_quota_429_bg = Arc::clone(&stmt_quota_429_hits);

        let app = Router::new()
            .route(
                "/oidc/v1/token",
                post(move || {
                    let hits = Arc::clone(&token_hits_bg);
                    async move {
                        if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "error_code": "TEMPORARILY_UNAVAILABLE" })),
                            )
                                .into_response()
                        } else {
                            Json(json!({ "access_token": "m2m-tok", "expires_in": 3600 }))
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/api/2.0/sql/statements",
                post(move |Json(body): Json<Value>| {
                    let undone = Arc::clone(&stmt_undone_bg);
                    let bare = Arc::clone(&stmt_bare_503_bg);
                    let quota = Arc::clone(&stmt_quota_429_bg);
                    async move {
                        let sql = body
                            .get("statement")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if sql.contains("UNDONE") {
                            match undone.fetch_add(1, Ordering::SeqCst) {
                                0 => (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({
                                        "error_code": "TEMPORARILY_UNAVAILABLE",
                                        "message": "starting warehouse",
                                        "details": [{
                                            "@type": "type.googleapis.com/google.rpc.RetryInfo",
                                            "retry_delay": "2s"
                                        }]
                                    })),
                                )
                                    .into_response(),
                                1 => (
                                    StatusCode::TOO_MANY_REQUESTS,
                                    Json(json!({
                                        "error_code": "RESOURCE_EXHAUSTED",
                                        "message": "rate limit",
                                        "details": [{
                                            "@type": "type.googleapis.com/google.rpc.RetryInfo",
                                            "retry_delay": "1s"
                                        }]
                                    })),
                                )
                                    .into_response(),
                                _ => Json(json!({
                                    "statement_id": "stmt-ok",
                                    "status": { "state": "SUCCEEDED" },
                                    "manifest": { "schema": { "columns": [{ "name": "v" }] } },
                                    "result": { "data_array": [["42"]] }
                                }))
                                .into_response(),
                            }
                        } else if sql.contains("BARE_503") {
                            bare.fetch_add(1, Ordering::SeqCst);
                            (StatusCode::SERVICE_UNAVAILABLE, "gateway 503").into_response()
                        } else {
                            quota.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                Json(json!({
                                    "error_code": "RESOURCE_EXHAUSTED",
                                    "message": "hard quota exceeded"
                                })),
                            )
                                .into_response()
                        }
                    }
                }),
            );

        let addr = serve(app).await?;
        let conn = DatabricksConnection {
            host: "adb-123.azuredatabricks.net".to_string(),
            token: None,
            client_id: Some("cid".to_string()),
            client_secret: Some("csec".to_string()),
            catalog: "main".to_string(),
            warehouse_id: Some("wh1".to_string()),
        };
        let mut client = DatabricksApiClient::new(
            conn,
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        // OAuth2 retries 503 once; POST /statements retries TEMPORARILY_UNAVAILABLE + 429 w/ RetryInfo.
        let rows = client
            .query_sql("SELECT UNDONE", &[], &[], "running retry test")
            .await
            .map_err(|e| format!("expected retries to succeed: {e}"))?;
        assert_eq!(token_hits.load(Ordering::SeqCst), 2);
        assert_eq!(stmt_undone_hits.load(Ordering::SeqCst), 3);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("v"), Some(&json!("42")));

        // Bare 503 without error_code may have accepted the statement -> NOT retried for POST,
        // but still marked busy so DataCheckRestarts can restart the check once.
        let bare_err = client
            .query_sql("SELECT BARE_503", &[], &[], "testing bare 503")
            .await
            .err()
            .ok_or("expected bare 503 error")?;
        assert!(bare_err.message.contains("HTTP 503"));
        assert!(bare_err.busy.is_some());
        assert_eq!(stmt_bare_503_hits.load(Ordering::SeqCst), 1);

        // 429 RESOURCE_EXHAUSTED with no RetryInfo/Retry-After -> NOT retried and NOT busy.
        let quota_err = client
            .query_sql("SELECT QUOTA_429", &[], &[], "testing hard 429")
            .await
            .err()
            .ok_or("expected 429 error")?;
        assert!(quota_err.message.contains("HTTP 429"));
        assert!(quota_err.busy.is_none());
        assert_eq!(stmt_quota_429_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn databricks_check_restarts_once_on_transient_statement_failure_and_reports_restarted_after(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new().route(
            "/api/2.0/sql/statements",
            post(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        Json(json!({
                            "statement_id": "stmt-busy-1",
                            "status": {
                                "state": "FAILED",
                                "error": {
                                    "error_code": "TEMPORARILY_UNAVAILABLE",
                                    "message": "SQL warehouse restarting"
                                }
                            }
                        }))
                    } else {
                        Json(json!({
                            "statement_id": "stmt-ok-2",
                            "status": { "state": "SUCCEEDED" },
                            "manifest": { "schema": { "columns": [{ "name": "value" }] } },
                            "result": { "data_array": [["3"]] }
                        }))
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let mut client = DatabricksApiClient::new(
            test_connection(),
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-dbx".to_string(),
            engine: Some("databricks".to_string()),
            probe_connection_variable: "DBX_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![PlannedDataCheck {
                check_id: "chk-dbx-1".to_string(),
                check_type: "null_rate".to_string(),
                is_segmented: false,
                sql: "SELECT 3 AS value".to_string(),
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
            &[],
            Utc::now(),
            &mut client,
            DataCheckRestarts::new().without_sleep(),
        )
        .await;
        let checks = results.ok_or("expected check results")?;
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].error, None);
        assert_eq!(checks[0].values[0].value, 3.0);
        assert!(
            checks[0]
                .restarted_after
                .as_deref()
                .is_some_and(|note| note.contains("SQL warehouse restarting")),
            "expected restarted_after note, got {:?}",
            checks[0].restarted_after
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        Ok(())
    }
}
