//! Databricks Unity Catalog + SQL Statement Execution API table-health collector
//! (`DatabricksApi.ts` and `DatabricksCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness, json_map_to_row, read_count_json, stringify_json,
    CheckQueryRunner, CollectCtx, GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use http::Method;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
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
    http: GuardedHttpClient,
    oauth_token: Option<(String, i64)>,
    poll_wait: Duration,
}

impl DatabricksApiClient {
    fn new(
        connection: DatabricksConnection,
        base_url: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
        poll_wait: Duration,
    ) -> Self {
        Self {
            connection,
            base_url: base_url.trim_end_matches('/').to_string(),
            http: GuardedHttpClient::new(trusted_cas, policy, REQUEST_TIMEOUT),
            oauth_token: None,
            poll_wait,
        }
    }

    async fn bearer_token(&mut self) -> Result<String, String> {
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
        let headers = vec![
            ("Authorization".to_string(), format!("Basic {basic}")),
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("Accept".to_string(), "application/json".to_string()),
        ];
        let body = b"grant_type=client_credentials&scope=all-apis".to_vec();
        let resp = self
            .http
            .send(Method::POST, &url, &headers, Some(body), None)
            .await
            .map_err(|e| format!("Databricks OAuth2 sign-in failed: {e}"))?;
        if resp.status >= 400 {
            return Err(format!(
                "Databricks OAuth2 sign-in returned HTTP {}: {}",
                resp.status,
                utf16_prefix(&resp.body_text, 200)
            ));
        }
        let parsed: Value = serde_json::from_str(&resp.body_text)
            .map_err(|_| "Databricks OAuth2 did not return valid JSON.".to_string())?;
        let tok = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "Databricks OAuth2 response contained no access_token.".to_string())?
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
    ) -> Result<Map<String, Value>, String> {
        let token = self.bearer_token().await?;
        let url = format!("{}{path}", self.base_url);
        let headers = vec![("Authorization".to_string(), format!("Bearer {token}"))];
        let resp = self
            .http
            .send_json(method, &url, &headers, body, None)
            .await
            .map_err(|e| format!("Databricks could not be reached while {operation}: {e}"))?;
        if (300..400).contains(&resp.status) {
            return Err(format!(
                "Databricks returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            ));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let msg = parsed
                .as_ref()
                .and_then(|o| o.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            return Err(format!(
                "Databricks returned HTTP {} while {operation}: {msg}",
                resp.status
            ));
        }
        parsed.ok_or_else(|| {
            format!(
                "Databricks returned non-JSON body (HTTP {}) while {operation}.",
                resp.status
            )
        })
    }

    async fn list_paginated(
        &mut self,
        base_path: &str,
        array_key: &str,
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, String> {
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
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, String> {
        let warehouse_id = self
            .connection
            .warehouse_id
            .as_deref()
            .ok_or_else(|| {
                "Databricks SQL checks require a warehouseId on the connection.".to_string()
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
        if !params.is_empty() {
            payload.insert(
                "parameters".to_string(),
                Value::Array(
                    params
                        .iter()
                        .enumerate()
                        .map(|(idx, val)| json!({ "name": format!("p{}", idx + 1), "value": val, "type": "STRING" }))
                        .collect(),
                ),
            );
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
                    return Err(format!("Databricks statement {state}: {msg}"));
                }
                break;
            }
            if stmt_id.is_empty() {
                return Err("Databricks did not return a statement_id.".to_string());
            }
            if started.elapsed() > STATEMENT_DEADLINE {
                let _ = self
                    .send_api(
                        Method::POST,
                        &format!("/api/2.0/sql/statements/{encoded_id}/cancel"),
                        None,
                        "cancelling statement",
                    )
                    .await;
                return Err("Databricks statement did not finish in time.".to_string());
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
    ) -> Result<Vec<Row>, String> {
        let rows = self.query_sql(sql, params, "running a check").await?;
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
    let mut api = DatabricksApiClient::new(connection, base_url, trusted_cas, policy, poll_wait);
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let mut tables = Vec::new();
    let mut columns: Vec<ColumnRow> = Vec::new();
    let mut view_edges = Vec::new();

    let encoded_cat: String =
        url::form_urlencoded::byte_serialize(catalog_name.as_bytes()).collect();
    let schemas = api
        .list_paginated(
            &format!("/api/2.1/unity-catalog/schemas?catalog_name={encoded_cat}"),
            "schemas",
            "listing Unity Catalog schemas",
        )
        .await?;

    for schema_obj in schemas {
        let schema_name = stringify_json(schema_obj.get("name"), MAX_IDENTIFIER_LENGTH);
        if schema_name.is_empty() || schema_name.eq_ignore_ascii_case("information_schema") {
            continue;
        }
        if tables.len() >= work.max_tables {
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
                                });
                            }
                        }
                    }
                }
            }
            Err(err) => warnings.push(format!(
                "Tables of schema {schema_name} were left out: {}",
                utf16_prefix(&err, 200)
            )),
        }
    }

    let lineage = (work.query_history_lookback_in_seconds > 0).then_some(LineageRead {
        edges: view_edges,
        is_view_lineage_complete: true,
        warnings: Vec::new(),
    });

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut api).await;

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
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
