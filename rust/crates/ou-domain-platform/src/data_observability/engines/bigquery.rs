//! Google BigQuery collector over its REST API with service-account OAuth2 (Node's
//! `BigQueryApi.ts` and `BigQueryCatalog` in `TableHealthCollector.ts` at `9d77202ce4e`).

use crate::data_observability::bi::tables::SqlTableDialect;
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::engines::athena::describe_scan_limit;
pub use crate::data_observability::engines::http::classify_bigquery_answer;
use crate::data_observability::engines::http::{
    busy_of_exchange, failed_answer_error, read_body_text, read_error_code, read_google_error,
    unreached_error, DataSourceBusy, DataSourceHttpRetry, EngineError, FailedAnswer,
};
use crate::data_observability::engines::snowflake::read_spend_row;
use crate::data_observability::engines::{
    extract_sql_tables_for_dialect, json_map_to_row, read_column_row, read_count_cell,
    read_lineage_row, read_lineage_rows, read_lookback, read_text_cell, stringify_json,
    CatalogRead, CatalogSession, LineageRead, RawColumn, RawTable, SpendRead,
    MAX_IDENTIFIER_LENGTH,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::spend_ingest::{
    WrittenTableRef, MAX_SPEND_JOBS, SPEND_WINDOW_IN_HOURS,
};
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use crate::data_security::cloud::is_valid_gcp_project_id;
use async_trait::async_trait;
use chrono::Utc;
use http::Method;
use ou_database_agent::rows::Row;
use ou_security_connectors::google::{describe_sign_in_failure, ServiceAccount};
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const BIGQUERY_BASE_URL: &str = "https://bigquery.googleapis.com/bigquery/v2";
const BIGQUERY_READ_SCOPE: &str = "https://www.googleapis.com/auth/bigquery.readonly";
const PROVIDER_TITLE: &str = "Google BigQuery";
const QUERY_WAIT_MS: u64 = 30_000;
const QUERY_MAX_ROWS: usize = 10_000;
const MAX_CALLS: usize = 30;
const BIGQUERY_LONGEST_JOB_IN_SECONDS: u64 = 6 * 60 * 60;

pub use crate::data_observability::engines::http::BIGQUERY_BUSY_JOB_REASONS;

/// Parsed BigQuery connection (`BigQueryConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct BigQueryConnection {
    pub project_id: String,
    pub dataset: String,
    pub location: Option<String>,
    pub service_account_json: String,
}

impl std::fmt::Debug for BigQueryConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BigQueryConnection")
            .field("project_id", &self.project_id)
            .field("dataset", &self.dataset)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

fn is_valid_dataset(dataset: &str) -> bool {
    !dataset.is_empty()
        && dataset.len() <= 1024
        && dataset
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_valid_location(location: &str) -> bool {
    (2..=40).contains(&location.len())
        && location
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parses a BigQuery JSON connection (`readBigQueryConnection`).
pub fn read_bigquery_connection(value: &str) -> Result<BigQueryConnection, String> {
    let raw = serde_json::from_str::<Value>(value.trim())
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let read_str = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let service_account_json = match raw.get("serviceAccountJson") {
        Some(Value::String(s)) => s.clone(),
        Some(v @ Value::Object(_)) => v.to_string(),
        _ => String::new(),
    };
    let conn = BigQueryConnection {
        project_id: read_str("projectId"),
        dataset: read_str("dataset"),
        location: Some(read_str("location")).filter(|s| !s.is_empty()),
        service_account_json,
    };
    if !is_valid_gcp_project_id(&conn.project_id) {
        return Err("The BigQuery connection needs its projectId.".to_string());
    }
    if !is_valid_dataset(&conn.dataset) {
        return Err("The BigQuery connection needs its dataset.".to_string());
    }
    if !conn.service_account_json.contains("private_key") {
        return Err(
            "The BigQuery connection needs a service account key (serviceAccountJson).".to_string(),
        );
    }
    Ok(conn)
}

/// Serializes a BigQuery connection for one collection (`buildBigQueryConnectionString`).
pub fn build_bigquery_connection_string(connection: &BigQueryConnection) -> String {
    json!({
        "projectId": connection.project_id,
        "dataset": connection.dataset,
        "location": connection.location,
        "serviceAccountJson": connection.service_account_json,
    })
    .to_string()
}

/// Parses BigQuery REST API rows (`readBigQueryRows`).
pub fn read_bigquery_rows(
    body: &Map<String, Value>,
    schema: Option<&Map<String, Value>>,
) -> Vec<Map<String, Value>> {
    let schema_obj = schema.or_else(|| body.get("schema").and_then(Value::as_object));
    let names: Vec<String> = schema_obj
        .and_then(|s| s.get("fields"))
        .and_then(Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .map(|f| {
                    f.get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.trim().to_ascii_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut rows = Vec::new();
    let Some(raw_rows) = body.get("rows").and_then(Value::as_array) else {
        return rows;
    };
    for raw_row in raw_rows {
        let cells = raw_row
            .get("f")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut record = Map::new();
        for (idx, name) in names.iter().enumerate() {
            let val = cells
                .get(idx)
                .and_then(|c| c.get("v"))
                .cloned()
                .unwrap_or(Value::Null);
            record.insert(name.clone(), val);
        }
        rows.push(record);
    }
    rows
}

/// Google BigQuery REST API client (`BigQueryApi`).
pub struct BigQueryApi {
    connection: BigQueryConnection,
    account: ServiceAccount,
    retry: DataSourceHttpRetry,
    token: Option<(String, i64)>,
}

impl BigQueryApi {
    pub fn new(
        connection: BigQueryConnection,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let account = ServiceAccount::read(&connection.service_account_json)
            .map_err(|e| EngineError::plain(e.to_string()))?;
        Ok(Self {
            connection,
            account,
            retry: DataSourceHttpRetry::new(transport, classify_bigquery_answer, PROVIDER_TITLE),
            token: None,
        })
    }

    async fn access_token(&mut self) -> Result<String, EngineError> {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        if let Some((tok, expires_at)) = &self.token {
            if *expires_at - 60_000 > now_ms {
                return Ok(tok.clone());
            }
        }
        let (assertion, req) = self
            .account
            .exchange(
                BIGQUERY_READ_SCOPE,
                None,
                now,
                Duration::from_millis(QUERY_WAIT_MS + 15_000),
            )
            .map_err(|e| EngineError::plain(e.to_string()))?;
        let secrets = [self.account.private_key.as_str(), assertion.as_str()];
        let exchange = self
            .retry
            .exchange(true, false, |_| {
                let cloned = req.clone();
                async move { Ok(cloned) }
            })
            .await
            .map_err(|err| {
                unreached_error(
                    PROVIDER_TITLE,
                    "signing in",
                    &err.message,
                    &[self.account.private_key.clone(), assertion.clone()],
                )
            })?;
        let response = &exchange.response;
        if !(200..300).contains(&response.status) {
            return Err(EngineError::plain(describe_sign_in_failure(
                PROVIDER_TITLE,
                &self.account.email,
                response.status,
                &response.body_text,
                &secrets,
            )));
        }
        let body: Value = serde_json::from_str(&response.body_text)
            .map_err(|_| EngineError::plain("Google did not return a JSON OAuth2 token."))?;
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| EngineError::plain("Google OAuth2 response contained no access_token."))?
            .to_string();
        let lifetime = body
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|s| *s > 0)
            .unwrap_or(3600);
        self.token = Some((token.clone(), now_ms + lifetime * 1000));
        Ok(token)
    }

    async fn request(
        &mut self,
        method: Method,
        url: &str,
        body: Option<Value>,
        operation: &str,
    ) -> Result<Map<String, Value>, EngineError> {
        let access_token = self.access_token().await?;
        let secrets = vec![access_token.clone()];
        let body_text = body.map(|b| b.to_string());
        let url_owned = url.to_string();
        let timeout = Duration::from_millis(QUERY_WAIT_MS + 15_000);

        let exchange = self
            .retry
            .exchange(true, true, |_| {
                let mut req = HttpRequest::new(method.clone(), url_owned.clone(), timeout)
                    .header("Authorization", format!("Bearer {access_token}"))
                    .header("Accept", "application/json");
                if let Some(json_str) = &body_text {
                    req = req.json(json_str.clone());
                }
                async move { Ok(req) }
            })
            .await
            .map_err(|err| unreached_error(PROVIDER_TITLE, operation, &err.message, &secrets))?;

        let response = &exchange.response;
        let parsed = serde_json::from_str::<Value>(&response.body_text).ok();
        if !(200..300).contains(&response.status) {
            let (reason, status, message) = read_google_error(response);
            let raw_code = if !reason.is_empty() {
                reason.as_str()
            } else {
                status.as_str()
            };
            let error_code = read_error_code(Some(&Value::String(raw_code.to_string())));
            let msg = if !message.is_empty() {
                message
            } else if parsed.is_none() {
                read_body_text(&response.body_text)
            } else {
                String::new()
            };
            let busy =
                busy_of_exchange(&exchange, error_code.clone(), Utc::now().timestamp_millis())
                    .or_else(|| {
                        BIGQUERY_BUSY_JOB_REASONS
                            .contains(&reason.as_str())
                            .then(|| DataSourceBusy {
                                code: error_code.clone(),
                                wait_in_ms: None,
                            })
                    });
            return Err(failed_answer_error(&FailedAnswer {
                provider: PROVIDER_TITLE,
                status_code: response.status,
                error_code: error_code.as_deref(),
                operation,
                message: &msg,
                attempts: exchange.attempts,
                request_id: None,
                request_id_label: None,
                refused_who: Some("the service account"),
                refused_advice: None,
                is_refusal: false,
                secrets: &secrets,
                busy,
            }));
        }
        parsed.and_then(|v| v.as_object().cloned()).ok_or_else(|| {
            EngineError::plain(format!(
                "{PROVIDER_TITLE} answered {} while {operation}, but with no JSON object.",
                response.status
            ))
        })
    }

    pub async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        maximum_bytes_billed: Option<u64>,
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let encoded_project: String =
            url::form_urlencoded::byte_serialize(self.connection.project_id.as_bytes()).collect();
        let base = format!("{BIGQUERY_BASE_URL}/projects/{encoded_project}/queries");
        let mut payload = Map::new();
        payload.insert("requestId".to_string(), json!(Uuid::new_v4().to_string()));
        payload.insert("query".to_string(), json!(statement));
        payload.insert("useLegacySql".to_string(), json!(false));
        payload.insert("timeoutMs".to_string(), json!(QUERY_WAIT_MS));
        payload.insert("maxResults".to_string(), json!(QUERY_MAX_ROWS));
        if let Some(max_bytes) = maximum_bytes_billed.filter(|b| *b > 0) {
            payload.insert(
                "maximumBytesBilled".to_string(),
                json!(max_bytes.to_string()),
            );
        }
        if let Some(location) = &self.connection.location {
            payload.insert("location".to_string(), json!(location));
        }
        if !params.is_empty() {
            payload.insert("parameterMode".to_string(), json!("POSITIONAL"));
            payload.insert(
                "queryParameters".to_string(),
                Value::Array(
                    params
                        .iter()
                        .map(|val| {
                            json!({
                                "parameterType": { "type": "STRING" },
                                "parameterValue": { "value": val }
                            })
                        })
                        .collect(),
                ),
            );
        }
        let mut answer = self
            .request(Method::POST, &base, Some(Value::Object(payload)), operation)
            .await?;
        let job_ref = answer.get("jobReference").and_then(Value::as_object);
        let job_id = job_ref
            .and_then(|j| j.get("jobId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let encoded_job_id: String =
            url::form_urlencoded::byte_serialize(job_id.as_bytes()).collect();
        let location = job_ref
            .and_then(|j| j.get("location"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();

        let mut rows = Vec::new();
        let mut schema: Option<Map<String, Value>> = None;
        for _ in 0..MAX_CALLS {
            if let Some(s) = answer.get("schema").and_then(Value::as_object) {
                if s.get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|f| !f.is_empty())
                {
                    schema = Some(s.clone());
                }
            }
            if answer.get("jobComplete") != Some(&Value::Bool(false)) {
                rows.extend(read_bigquery_rows(&answer, schema.as_ref()));
                let page_token = answer
                    .get("pageToken")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                if page_token.is_empty() {
                    return Ok(rows);
                }
                let qs: String = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("location", &location)
                    .append_pair("pageToken", &page_token)
                    .append_pair("maxResults", &QUERY_MAX_ROWS.to_string())
                    .append_pair("timeoutMs", &QUERY_WAIT_MS.to_string())
                    .finish();
                answer = self
                    .request(
                        Method::GET,
                        &format!("{base}/{encoded_job_id}?{qs}"),
                        None,
                        operation,
                    )
                    .await?;
                continue;
            }
            let qs: String = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("location", &location)
                .append_pair("maxResults", &QUERY_MAX_ROWS.to_string())
                .append_pair("timeoutMs", &QUERY_WAIT_MS.to_string())
                .finish();
            answer = self
                .request(
                    Method::GET,
                    &format!("{base}/{encoded_job_id}?{qs}"),
                    None,
                    operation,
                )
                .await?;
        }
        Err(EngineError::plain(
            "The BigQuery query did not finish in time.",
        ))
    }
}

/// Maps BigQuery `__TABLES__` type to asset kind (`readBigQueryKind`).
pub fn read_bigquery_kind(ty: Option<&Value>) -> Option<&'static str> {
    match stringify_json(ty, 10).as_str() {
        "1" => Some("Table"),
        "2" => Some("View"),
        _ => None,
    }
}

/// Extracts BigQuery view lineage from `INFORMATION_SCHEMA.VIEWS` rows (`readBigQueryViewLineage`).
pub fn read_bigquery_view_lineage(
    rows: &[Map<String, Value>],
    connection: &BigQueryConnection,
) -> Vec<CollectedLineageEdge> {
    let mut edges = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows {
        let view_name = stringify_json(row.get("table_name"), MAX_IDENTIFIER_LENGTH)
            .trim()
            .to_string();
        let definition = stringify_json(row.get("view_definition"), 200_000);
        if view_name.is_empty() || definition.is_empty() {
            continue;
        }
        for table_ref in extract_sql_tables_for_dialect(&definition, SqlTableDialect::BigQuery) {
            let up_project = table_ref
                .database
                .unwrap_or_else(|| connection.project_id.clone());
            let up_dataset = table_ref
                .schema
                .unwrap_or_else(|| connection.dataset.clone());
            let up_table = table_ref.table;
            let is_same_dataset = up_project.eq_ignore_ascii_case(&connection.project_id)
                && up_dataset.eq_ignore_ascii_case(&connection.dataset);
            if is_same_dataset && up_table.eq_ignore_ascii_case(&view_name) {
                continue;
            }
            let dedup = format!(
                "{up_project}\0{up_dataset}\0{up_table}\0{}\0{view_name}",
                connection.dataset
            )
            .to_lowercase();
            if !seen.insert(dedup) {
                continue;
            }
            let mut m = Map::new();
            if !is_same_dataset {
                m.insert("upstream_database".to_string(), Value::String(up_project));
            }
            m.insert("upstream_schema".to_string(), Value::String(up_dataset));
            m.insert("upstream_table".to_string(), Value::String(up_table));
            m.insert(
                "downstream_schema".to_string(),
                Value::String(connection.dataset.clone()),
            );
            m.insert(
                "downstream_table".to_string(),
                Value::String(view_name.clone()),
            );
            if let Some(edge) = read_lineage_row(&json_map_to_row(&m), "View Definition") {
                edges.push(edge);
            }
        }
    }
    edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
    edges
}

/// Builds BigQuery `INFORMATION_SCHEMA.JOBS` spend query (`buildBigQuerySpendQuery`).
pub fn build_bigquery_spend_query(
    connection: &BigQueryConnection,
) -> Option<(String, Vec<String>)> {
    let location = connection
        .location
        .as_deref()
        .unwrap_or("US")
        .to_ascii_lowercase();
    if !is_valid_location(&location) {
        return None;
    }
    let statement = format!(
        "SELECT COALESCE(j.query_info.query_hashes.normalized_literals, j.job_id) AS job_key,
        ANY_VALUE((SELECT l.value FROM UNNEST(j.labels) AS l WHERE l.key = 'team' LIMIT 1)) AS team,
        ANY_VALUE((SELECT l.value FROM UNNEST(j.labels) AS l WHERE l.key = 'job' LIMIT 1)) AS tag,
        ANY_VALUE(j.statement_type) AS query_type,
        ANY_VALUE(j.user_email) AS user_name,
        ANY_VALUE(j.reservation_id) AS warehouse_name,
        COUNT(*) AS runs,
        COUNTIF(j.error_result IS NOT NULL) AS failed_runs,
        SUM(j.total_bytes_billed) AS bytes_billed,
        ANY_VALUE(IF(j.destination_table.dataset_id = ?, j.destination_table.table_id, NULL)) AS written_table,
        TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), MAX(j.end_time), SECOND) AS seconds_since_last_run
      FROM `{}`.`region-{location}`.INFORMATION_SCHEMA.JOBS AS j
      WHERE j.creation_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {} HOUR)
        AND j.end_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {SPEND_WINDOW_IN_HOURS} HOUR)
        AND j.job_type = 'QUERY'
        AND j.statement_type != 'SCRIPT'
        AND (j.destination_table.dataset_id = ?
          OR EXISTS(SELECT 1 FROM UNNEST(j.referenced_tables) AS r WHERE r.project_id = ? AND r.dataset_id = ?))
      GROUP BY 1
      ORDER BY bytes_billed DESC
      LIMIT {MAX_SPEND_JOBS}",
        connection.project_id,
        SPEND_WINDOW_IN_HOURS + 6
    );
    Some((
        statement,
        vec![
            connection.dataset.clone(),
            connection.dataset.clone(),
            connection.project_id.clone(),
            connection.dataset.clone(),
        ],
    ))
}

/// Builds BigQuery `INFORMATION_SCHEMA.JOBS` lineage query (`buildBigQueryLineageQuery`).
pub fn build_bigquery_lineage_query(
    connection: &BigQueryConnection,
    lookback_in_seconds: u64,
) -> Option<(String, Vec<String>)> {
    let location = connection
        .location
        .as_deref()
        .unwrap_or("US")
        .to_ascii_lowercase();
    if lookback_in_seconds == 0 || !is_valid_location(&location) {
        return None;
    }
    let statement = format!(
        "SELECT ref.project_id AS upstream_database, ref.dataset_id AS upstream_schema,
            ref.table_id AS upstream_table,
            j.destination_table.dataset_id AS downstream_schema,
            j.destination_table.table_id AS downstream_table,
            TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), MAX(j.end_time), SECOND) AS seconds_since_seen,
            ARRAY_AGG(j.user_email IGNORE NULLS ORDER BY j.end_time DESC LIMIT 1)[SAFE_OFFSET(0)] AS seen_by
          FROM `{}`.`region-{location}`.INFORMATION_SCHEMA.JOBS AS j,
            UNNEST(j.referenced_tables) AS ref
          WHERE j.creation_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {} SECOND)
            AND j.end_time > TIMESTAMP_SUB(CURRENT_TIMESTAMP(), INTERVAL {lookback_in_seconds} SECOND)
            AND j.job_type = 'QUERY'
            AND j.state = 'DONE'
            AND j.error_result IS NULL
            AND j.destination_table.project_id = ?
            AND j.destination_table.dataset_id = ?
            AND NOT STARTS_WITH(ref.dataset_id, '_')
            AND NOT (ref.project_id = j.destination_table.project_id
              AND ref.dataset_id = j.destination_table.dataset_id
              AND ref.table_id = j.destination_table.table_id)
          GROUP BY 1, 2, 3, 4, 5
          ORDER BY seconds_since_seen
          LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}",
        connection.project_id,
        lookback_in_seconds + BIGQUERY_LONGEST_JOB_IN_SECONDS
    );
    Some((
        statement,
        vec![connection.project_id.clone(), connection.dataset.clone()],
    ))
}

/// BigQuery catalog session (`BigQueryCatalog`).
pub struct BigQueryCatalog {
    api: BigQueryApi,
    connection: BigQueryConnection,
    has_views: Option<bool>,
}

impl BigQueryCatalog {
    pub async fn open(
        connection_string: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection = read_bigquery_connection(connection_string).map_err(EngineError::plain)?;
        let api = BigQueryApi::new(connection.clone(), transport)?;
        Ok(Self {
            api,
            connection,
            has_views: None,
        })
    }

    fn dataset_reference(&self) -> String {
        format!(
            "`{}`.`{}`",
            self.connection.project_id, self.connection.dataset
        )
    }
}

fn mentions_bytes_billed(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("bytes billed") || lower.contains("bytesbilled")
}

#[async_trait]
impl CatalogSession for BigQueryCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let dataset = self.connection.dataset.clone();
        let ds_ref = self.dataset_reference();
        let mut tables = Vec::new();

        for row_map in self
            .api
            .query(
                &format!(
                    "SELECT table_id, type, row_count, size_bytes,
                      TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), TIMESTAMP_MILLIS(last_modified_time), SECOND) AS seconds_since_change
                     FROM {ds_ref}.__TABLES__
                     ORDER BY table_id
                     LIMIT {}",
                    options.max_tables
                ),
                &[],
                None,
                "listing the tables (__TABLES__)",
            )
            .await?
        {
            let Some(kind) = read_bigquery_kind(row_map.get("type")) else {
                continue;
            };
            let row = json_map_to_row(&row_map);
            let name = read_text_cell(row.get("table_id"), MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                continue;
            }
            let is_table = kind == "Table";
            tables.push(RawTable {
                schema: dataset.clone(),
                name,
                kind: kind.to_string(),
                estimated_rows: is_table.then(|| read_count_cell(row.get("row_count"))).flatten(),
                size_in_bytes: is_table.then(|| read_count_cell(row.get("size_bytes"))).flatten(),
                write_count: None,
                seconds_since_change: is_table
                    .then(|| read_count_cell(row.get("seconds_since_change")))
                    .flatten(),
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        self.has_views = Some(tables.iter().any(|t| t.kind == "View"));

        let mut columns: Vec<RawColumn> = Vec::new();
        match self
            .api
            .query(
                &format!(
                    "SELECT table_name, column_name, data_type, is_nullable, ordinal_position
                     FROM {ds_ref}.INFORMATION_SCHEMA.COLUMNS
                     ORDER BY table_name, ordinal_position
                     LIMIT {}",
                    options.max_columns
                ),
                &[],
                None,
                "reading the columns (INFORMATION_SCHEMA.COLUMNS)",
            )
            .await
        {
            Ok(col_rows) => {
                for mut row_map in col_rows {
                    row_map.insert("table_schema".to_string(), Value::String(dataset.clone()));
                    if let Some(col) = read_column_row(&json_map_to_row(&row_map)) {
                        columns.push(col);
                    }
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "Columns were left out (INFORMATION_SCHEMA.COLUMNS could not be read): {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }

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
        let lookback = read_lookback(options);
        let mut edges = Vec::new();
        let mut warnings = Vec::new();
        let mut is_view_lineage_complete = false;

        if self.has_views == Some(false) {
            is_view_lineage_complete = true;
        } else {
            let ds_ref = self.dataset_reference();
            match self
                .api
                .query(
                    &format!(
                        "SELECT table_name, view_definition
                         FROM {ds_ref}.INFORMATION_SCHEMA.VIEWS
                         ORDER BY table_name
                         LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
                    ),
                    &[],
                    None,
                    "reading view lineage (INFORMATION_SCHEMA.VIEWS)",
                )
                .await
            {
                Ok(view_rows) => {
                    let count = view_rows.len();
                    edges.extend(read_bigquery_view_lineage(&view_rows, &self.connection));
                    is_view_lineage_complete = count < MAX_LINEAGE_EDGES_PER_COLLECTION;
                }
                Err(error) => {
                    warnings.push(format!(
                        "The lineage of views was left out (INFORMATION_SCHEMA.VIEWS could not be read): {}",
                        clamp_utf16(&error.message, 200)
                    ));
                }
            }
        }

        if let Some((stmt, params)) = build_bigquery_lineage_query(&self.connection, lookback) {
            match self
                .api
                .query(
                    &stmt,
                    &params,
                    None,
                    "reading lineage (INFORMATION_SCHEMA.JOBS)",
                )
                .await
            {
                Ok(rows) => {
                    let agent_rows: Vec<Row> = rows.iter().map(json_map_to_row).collect();
                    edges.extend(read_lineage_rows(&agent_rows, "Query History"));
                }
                Err(error) => {
                    warnings.push(format!(
                        "Lineage from query history was left out (INFORMATION_SCHEMA.JOBS needs the BigQuery Resource Viewer role): {}",
                        clamp_utf16(&error.message, 200)
                    ));
                }
            }
        }

        edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
        Ok(LineageRead {
            edges,
            is_view_lineage_complete,
            warnings,
        })
    }

    async fn read_spend(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<SpendRead, EngineError> {
        if read_lookback(options) == 0 {
            return Ok(SpendRead::default());
        }
        let Some((stmt, params)) = build_bigquery_spend_query(&self.connection) else {
            return Ok(SpendRead::default());
        };
        match self
            .api
            .query(
                &stmt,
                &params,
                None,
                "reading warehouse spend (INFORMATION_SCHEMA.JOBS)",
            )
            .await
        {
            Ok(rows) => {
                let jobs = rows
                    .iter()
                    .filter_map(|row_map| {
                        let table = stringify_json(row_map.get("written_table"), MAX_IDENTIFIER_LENGTH);
                        let written = if table.is_empty() {
                            Vec::new()
                        } else {
                            vec![WrittenTableRef {
                                schema: self.connection.dataset.clone(),
                                table,
                            }]
                        };
                        read_spend_row(row_map, written)
                    })
                    .collect();
                Ok(SpendRead {
                    jobs,
                    warnings: Vec::new(),
                    is_read: true,
                })
            }
            Err(error) => Ok(SpendRead {
                jobs: Vec::new(),
                warnings: vec![format!(
                    "Warehouse spend was left out (INFORMATION_SCHEMA.JOBS needs the BigQuery Resource Viewer role): {}",
                    clamp_utf16(&error.message, 200)
                )],
                is_read: false,
            }),
        }
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let max_bytes = limits.and_then(|l| l.max_bytes_scanned);
        match self
            .api
            .query(sql, params, max_bytes, "running a check")
            .await
        {
            Ok(rows) => Ok(rows.iter().map(json_map_to_row).collect()),
            Err(err) => {
                if let Some(limit) = max_bytes {
                    if mentions_bytes_billed(&err.message) {
                        return Err(EngineError::plain(describe_scan_limit(limit)));
                    }
                }
                Err(err)
            }
        }
    }

    async fn close(self: Box<Self>) {}
}

impl std::fmt::Debug for BigQueryApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BigQueryApi")
            .field("project_id", &self.connection.project_id)
            .field("dataset", &self.connection.dataset)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for BigQueryCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BigQueryCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer as _;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::RsaKeyPair;
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine as _;
    use ou_security_connectors::testing::{answer, timed_out, FakeApi};
    use ou_security_connectors::transport::HttpResponse;
    use std::collections::BTreeMap;

    #[test]
    fn extracts_bigquery_view_lineage_preserving_cross_project_refs() {
        let conn = BigQueryConnection {
            project_id: "acme-prod".to_string(),
            dataset: "analytics".to_string(),
            location: Some("US".to_string()),
            service_account_json: "{}".to_string(),
        };
        let mut row = Map::new();
        row.insert("table_name".to_string(), json!("orders_summary"));
        row.insert(
            "view_definition".to_string(),
            json!("SELECT * FROM `other-proj.raw.events` JOIN `acme-prod.analytics.orders` ON 1=1"),
        );
        let edges = read_bigquery_view_lineage(&[row], &conn);
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].upstream_database.as_deref(), Some("other-proj"));
        assert_eq!(edges[0].upstream_schema, "raw");
        assert_eq!(edges[0].upstream_table, "events");
        assert_eq!(edges[1].upstream_database, None);
        assert_eq!(edges[1].upstream_schema, "analytics");
        assert_eq!(edges[1].upstream_table, "orders");
    }

    #[test]
    fn bigquery_view_lineage_handles_unbackticked_dashed_projects_and_ignores_comments_and_strings()
    {
        let conn = BigQueryConnection {
            project_id: "lab-main-1".to_string(),
            dataset: "shop".to_string(),
            location: Some("US".to_string()),
            service_account_json: "{}".to_string(),
        };
        let row = |name: &str, def: &str| {
            let mut m = Map::new();
            m.insert("table_name".to_string(), json!(name));
            m.insert("view_definition".to_string(), json!(def));
            m
        };
        let edges = read_bigquery_view_lineage(
            &[
                row("v_bare_project", "SELECT * FROM lab-main-1.shop.orders"),
                row(
                    "v_other_bare_project",
                    "SELECT * FROM other-proj-2.raw.events JOIN third-proj.dw.users ON 1=1",
                ),
                row(
                    "v_comments_and_strings",
                    concat!(
                        "# FROM ghost_hash.t1\n",
                        "SELECT \"FROM ghost_dq.t2\" AS a, ",
                        "'''FROM ghost_tq1.t3''' AS b, ",
                        "\"\"\"FROM ghost_tq2.t4\"\"\" AS c, ",
                        "r'''FROM ghost_raw.t5''' AS d, ",
                        "b\"FROM ghost_bytes.t6\" AS e, ",
                        "'it\\'s FROM ghost_esc.t7' AS f, ",
                        "'--' AS dash, ",
                        "id FROM lab-main-1.shop.orders\n",
                        "-- FROM ghost_line.t8\n"
                    ),
                ),
            ],
            &conn,
        );
        let summary: Vec<(&str, Option<&str>, &str, &str)> = edges
            .iter()
            .map(|e| {
                (
                    e.downstream_table.as_str(),
                    e.upstream_database.as_deref(),
                    e.upstream_schema.as_str(),
                    e.upstream_table.as_str(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("v_bare_project", None, "shop", "orders"),
                (
                    "v_other_bare_project",
                    Some("other-proj-2"),
                    "raw",
                    "events"
                ),
                ("v_other_bare_project", Some("third-proj"), "dw", "users"),
                ("v_comments_and_strings", None, "shop", "orders"),
            ]
        );
    }

    #[test]
    fn debug_redacts_service_account_json() {
        let conn = BigQueryConnection {
            project_id: "acme-prod".to_string(),
            dataset: "analytics".to_string(),
            location: Some("US".to_string()),
            service_account_json: "SUPER_SECRET_SA_PRIVATE_KEY_SENTINEL".to_string(),
        };
        let rendered = format!("{conn:?}");
        assert!(rendered.contains("acme-prod"));
        assert!(!rendered.contains("SUPER_SECRET_SA_PRIVATE_KEY_SENTINEL"));
    }

    #[tokio::test]
    async fn covers_bigquery_connection_auth_polling_pagination_errors_and_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
        let der = pair.as_der().map_err(|_| "der")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            B64.encode(der.as_ref())
        );
        let sa_obj = json!({
            "client_email": "bq@acme-prod.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        });

        // Object serviceAccountJson + error branches.
        let conn = read_bigquery_connection(
            &json!({
                "projectId": "acme-prod",
                "dataset": "analytics",
                "location": "US",
                "serviceAccountJson": sa_obj
            })
            .to_string(),
        )?;
        assert_eq!(conn.project_id, "acme-prod");
        assert!(read_bigquery_connection(
            r#"{"projectId":"BAD!","dataset":"a","serviceAccountJson":"private_key"}"#
        )
        .is_err());
        assert!(read_bigquery_connection(
            r#"{"projectId":"acme-prod","dataset":"bad-ds!","serviceAccountJson":"private_key"}"#
        )
        .is_err());
        assert!(read_bigquery_connection(
            r#"{"projectId":"acme-prod","dataset":"analytics","serviceAccountJson":"{}"}"#
        )
        .is_err());

        // Error classification & helper edge cases.
        let rl_403 = answer(
            403,
            &json!({"error":{"errors":[{"reason":"rateLimitExceeded","message":"slow down"}]}}),
        );
        assert!(classify_bigquery_answer(&rl_403).is_some());
        assert!(classify_bigquery_answer(&answer(429, &json!({}))).is_some());
        assert!(classify_bigquery_answer(&answer(503, &json!({}))).is_some());
        assert!(classify_bigquery_answer(&answer(400, &json!({}))).is_none());
        assert_eq!(read_bigquery_kind(Some(&json!("99"))), None);
        assert!(read_bigquery_rows(&Map::new(), None).is_empty());
        let bad_loc = BigQueryConnection {
            location: Some("BAD LOC!".to_string()),
            ..conn.clone()
        };
        assert!(build_bigquery_spend_query(&bad_loc).is_none());
        assert!(build_bigquery_lineage_query(&bad_loc, 3600).is_none());
        assert!(build_bigquery_lineage_query(&conn, 0).is_none());

        // BigQueryApi: OAuth caching, jobComplete=false -> GET poll -> pageToken -> page 2,
        // maximumBytesBilled error rewrite, non-JSON error, OAuth failure, transport failure!
        let bq_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _before| {
            if req.url.contains("oauth2.googleapis.com") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "bq-tok", "expires_in": 3600}),
                ));
            }
            if req.url.contains("pageToken=p2") {
                return Ok(answer(
                    200,
                    &json!({
                        "jobComplete": true,
                        "rows": [{"f": [{"v": "2"}]}]
                    }),
                ));
            }
            if req.url.contains("/queries/job-1?") {
                return Ok(answer(
                    200,
                    &json!({
                        "jobComplete": true,
                        "schema": {"fields": [{"name": "val"}]},
                        "rows": [{"f": [{"v": "1"}]}],
                        "pageToken": "p2"
                    }),
                ));
            }
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("POLL_AND_PAGE") {
                Ok(answer(
                    200,
                    &json!({
                        "jobComplete": false,
                        "jobReference": {"jobId": "job-1", "location": "US"}
                    }),
                ))
            } else if body.contains("BYTES_LIMIT") {
                Ok(answer(
                    400,
                    &json!({"error": {"status": "INVALID_ARGUMENT", "message": "Query exceeded limit for bytes billed: 1000"}}),
                ))
            } else if body.contains("BUSY_JOB") {
                Ok(answer(
                    500,
                    &json!({"error": {"errors": [{"reason": "backendError", "message": "try again"}]}}),
                ))
            } else if body.contains("BAD_JSON") {
                Ok(HttpResponse::new(200, "not-json", BTreeMap::new()))
            } else if body.contains("TIMEOUT") {
                Err(timed_out())
            } else {
                Ok(HttpResponse::new(500, "plain-error", BTreeMap::new()))
            }
        });
        let mut api = BigQueryApi::new(conn.clone(), Arc::clone(&bq_mock))
            .map_err(EngineError::into_message)?;
        api.retry = api.retry.without_sleep();
        assert!(format!("{api:?}").contains("acme-prod"));
        let rows = api
            .query("SELECT POLL_AND_PAGE", &["p1".into()], Some(1024), "q")
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(rows.len(), 2);
        assert!(api
            .query("SELECT BUSY_JOB", &[], None, "q")
            .await
            .is_err_and(|e| e.busy.is_some()));
        assert!(api.query("SELECT BAD_JSON", &[], None, "q").await.is_err());
        assert!(api.query("SELECT TIMEOUT", &[], None, "q").await.is_err());
        assert!(api.query("SELECT PLAIN_500", &[], None, "q").await.is_err());

        // BigQueryCatalog::read_aggregate rewrites bytes-billed error using describe_scan_limit.
        let mut cat = BigQueryCatalog::open(&build_bigquery_connection_string(&conn), bq_mock)
            .await
            .map_err(EngineError::into_message)?;
        cat.api.retry = cat.api.retry.without_sleep();
        assert!(format!("{cat:?}").contains("BigQueryCatalog"));
        let limit_err = cat
            .read_aggregate(
                "SELECT BYTES_LIMIT",
                &[],
                Some(&CheckLimits {
                    max_bytes_scanned: Some(2 * 1024 * 1024 * 1024),
                }),
            )
            .await;
        assert!(limit_err.is_err_and(|e| e.message.contains("2 GB")));
        Box::new(cat).close().await;

        // OAuth sign-in error paths (HTTP 401, non-JSON, missing access_token, transport timeout).
        for resp in [
            Ok(answer(401, &json!({"error": "invalid_grant"}))),
            Ok(HttpResponse::new(200, "not-json", BTreeMap::new())),
            Ok(answer(200, &json!({}))),
            Err(timed_out()),
        ] {
            let mock = FakeApi::new(move |_, _| resp.clone());
            let mut a = BigQueryApi::new(conn.clone(), mock).map_err(EngineError::into_message)?;
            a.retry = a.retry.without_sleep();
            assert!(a.query("SELECT 1", &[], None, "q").await.is_err());
        }
        Ok(())
    }

    fn bq_query_resp(fields: &[&str], rows: Vec<Vec<&str>>) -> HttpResponse {
        answer(
            200,
            &json!({
                "jobComplete": true,
                "schema": {
                    "fields": fields.iter().map(|f| json!({"name": f})).collect::<Vec<_>>()
                },
                "rows": rows.into_iter().map(|r| {
                    json!({"f": r.into_iter().map(|v| json!({"v": v})).collect::<Vec<_>>()})
                }).collect::<Vec<_>>()
            }),
        )
    }

    #[tokio::test]
    async fn bigquery_catalog_read_lineage_and_spend_cover_happy_and_warning_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
        let der = pair.as_der().map_err(|_| "der")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            B64.encode(der.as_ref())
        );
        let conn = read_bigquery_connection(
            &json!({
                "projectId": "acme-prod",
                "dataset": "analytics",
                "location": "US",
                "serviceAccountJson": {
                    "client_email": "bq@acme-prod.iam.gserviceaccount.com",
                    "private_key": pem,
                    "token_uri": "https://oauth2.googleapis.com/token"
                }
            })
            .to_string(),
        )?;
        let conn_str = build_bigquery_connection_string(&conn);

        assert_eq!(read_bigquery_kind(Some(&json!("1"))), Some("Table"));
        assert_eq!(read_bigquery_kind(Some(&json!("2"))), Some("View"));
        assert!(build_bigquery_spend_query(&conn).is_some());

        let happy_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("oauth2.googleapis.com") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ));
            }
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("__TABLES__") {
                Ok(bq_query_resp(
                    &[
                        "table_id",
                        "type",
                        "row_count",
                        "size_bytes",
                        "seconds_since_change",
                    ],
                    vec![
                        vec!["orders", "1", "100", "2048", "60"],
                        vec!["orders_v", "2", "0", "0", "0"],
                    ],
                ))
            } else if body.contains("INFORMATION_SCHEMA.COLUMNS") {
                Ok(bq_query_resp(
                    &[
                        "table_name",
                        "column_name",
                        "data_type",
                        "is_nullable",
                        "ordinal_position",
                    ],
                    vec![vec!["orders", "id", "INT64", "NO", "1"]],
                ))
            } else if body.contains("INFORMATION_SCHEMA.VIEWS") {
                Ok(bq_query_resp(
                    &["table_name", "view_definition"],
                    vec![vec![
                        "orders_v",
                        "SELECT * FROM `acme-prod.analytics.orders`",
                    ]],
                ))
            } else if body.contains("total_bytes_billed") {
                Ok(bq_query_resp(
                    &[
                        "job_key",
                        "user_name",
                        "runs",
                        "failed_runs",
                        "bytes_billed",
                        "written_table",
                        "seconds_since_last_run",
                    ],
                    vec![vec![
                        "jk-bq",
                        "etl@acme.test",
                        "3",
                        "0",
                        "4096",
                        "summary",
                        "90",
                    ]],
                ))
            } else if body.contains("referenced_tables") {
                Ok(bq_query_resp(
                    &[
                        "upstream_database",
                        "upstream_schema",
                        "upstream_table",
                        "downstream_schema",
                        "downstream_table",
                        "seconds_since_seen",
                        "seen_by",
                    ],
                    vec![vec![
                        "acme-prod",
                        "analytics",
                        "orders",
                        "analytics",
                        "summary",
                        "120",
                        "etl@acme.test",
                    ]],
                ))
            } else {
                Ok(bq_query_resp(&["ok"], vec![vec!["1"]]))
            }
        });

        let mut cat = BigQueryCatalog::open(&conn_str, happy_mock)
            .await
            .map_err(EngineError::into_message)?;
        let opts = TableHealthCollectOptions {
            query_history_lookback_in_seconds: 3600,
            ..TableHealthCollectOptions::new()
        };
        let read = cat.read(&opts).await.map_err(EngineError::into_message)?;
        assert_eq!(read.tables.len(), 2);
        assert_eq!(read.columns.len(), 1);
        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(lin.edges.len(), 2);
        let spend = cat
            .read_spend(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(spend.is_read);
        assert_eq!(spend.jobs.len(), 1);
        assert!(cat
            .read_spend(&TableHealthCollectOptions {
                query_history_lookback_in_seconds: 0,
                ..TableHealthCollectOptions::new()
            })
            .await
            .map_err(EngineError::into_message)?
            .jobs
            .is_empty());

        // Error warning paths on COLUMNS, VIEWS, JOBS lineage, and JOBS spend.
        let warn_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("oauth2.googleapis.com") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ));
            }
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("__TABLES__") {
                Ok(bq_query_resp(
                    &[
                        "table_id",
                        "type",
                        "row_count",
                        "size_bytes",
                        "seconds_since_change",
                    ],
                    vec![vec!["orders_v", "2", "0", "0", "0"]],
                ))
            } else {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "permission denied"}}),
                ))
            }
        });
        let mut warn_cat = BigQueryCatalog::open(&conn_str, warn_mock)
            .await
            .map_err(EngineError::into_message)?;
        warn_cat.api.retry = warn_cat.api.retry.without_sleep();
        let w_read = warn_cat
            .read(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!w_read.warnings.is_empty());
        let w_lin = warn_cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(w_lin.warnings.len(), 2);
        let w_spend = warn_cat
            .read_spend(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!w_spend.is_read);
        assert!(!w_spend.warnings.is_empty());
        Ok(())
    }
}
