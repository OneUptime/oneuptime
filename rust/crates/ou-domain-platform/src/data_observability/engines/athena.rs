//! Amazon Athena and AWS Glue Data Catalog collector (Node's `AthenaApi.ts` and `AthenaCatalog`
//! in `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! A Glue database is a store: its tables (Iceberg, Hive-style, and views), columns, statistics,
//! and view lineage are read from the Glue Data Catalog API (`GetDatabase`, `GetTables`), which
//! scans no data and costs nothing. Data checks run as Athena queries (`StartQueryExecution` with
//! `ClientRequestToken`, `GetQueryExecution`, `StopQueryExecution`, `GetQueryResults`) signed with
//! AWS Signature Version 4.

use crate::data_observability::asset_facts::{asset_kind, DataAssetColumn};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::engines::http::{
    aws_error_code_of, busy_of_exchange, classify_aws_answer, failed_answer_error, read_body_text,
    read_error_code, read_request_id_header, sign_aws_json_request, unreached_error,
    AwsCredentials, DataSourceBusy, DataSourceHttpRetry, EngineError, FailedAnswer,
};
use crate::data_observability::engines::{
    extract_sql_tables, read_count_json, read_lineage_row, read_text_json, CatalogRead,
    CatalogSession, LineageRead, RawColumn, RawTable, MAX_COLUMN_NAME_LENGTH,
    MAX_COLUMN_TYPE_LENGTH, MAX_IDENTIFIER_LENGTH,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::lineage::VIEW_DEFINITION_SOURCE;
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use crate::data_security::cloud::is_aws_region;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_database_agent::rows::{Cell, Row};
use ou_security_connectors::transport::ConnectorTransport;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const PROVIDER_TITLE: &str = "Amazon Athena";
const GLUE_TITLE: &str = "AWS Glue";
/// Error types Athena's error catalog calls "Query timed out": one would time out again.
pub const ATHENA_TIMED_OUT_ERROR_TYPES: [i64; 2] = [206, 210];
const MAX_TABLE_PAGES: usize = 100;
/// How long an Athena check query is followed before being stopped (4 minutes).
pub const ATHENA_QUERY_DEADLINE_IN_MS: i64 = 4 * 60 * 1000;
const POLL_WAIT_IN_MS: u64 = 1_500;
const MAX_RESULT_PAGES: usize = 20;

/// Parsed Amazon Athena / AWS Glue connection (`AthenaConnection`).
#[derive(Clone)]
pub struct AthenaConnection {
    pub region: String,
    pub credentials: AwsCredentials,
    pub database: String,
    pub catalog: String,
    pub workgroup: String,
    pub output_location: Option<String>,
}

impl std::fmt::Debug for AthenaConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AthenaConnection")
            .field("region", &self.region)
            .field("database", &self.database)
            .field("catalog", &self.catalog)
            .field("workgroup", &self.workgroup)
            .finish_non_exhaustive()
    }
}

/// Validates a Glue/Athena database, catalog, or workgroup name (`/^[A-Za-z0-9_-]{1,255}$/`).
fn is_athena_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parses an Athena JSON connection string (`readAthenaConnection`).
pub fn read_athena_connection(value: &str) -> Result<AthenaConnection, EngineError> {
    let trimmed = value.trim();
    let raw: Map<String, Value> = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else {
        Map::new()
    };

    let text = |key: &str| -> String {
        raw.get(key)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let region = text("region").to_lowercase();
    let access_key_id = text("accessKeyId");
    let secret_access_key = text("secretAccessKey");
    let session_token = {
        let token = text("sessionToken");
        (!token.is_empty()).then_some(token)
    };
    let database = text("database");
    let catalog = {
        let c = text("catalog");
        if c.is_empty() {
            "AwsDataCatalog".to_string()
        } else {
            c
        }
    };
    let workgroup = {
        let w = text("workgroup");
        if w.is_empty() {
            "primary".to_string()
        } else {
            w
        }
    };
    let output_location = {
        let loc = text("outputLocation");
        (!loc.is_empty()).then_some(loc)
    };

    if !is_aws_region(&region) {
        return Err(EngineError::plain(
            "The Athena connection needs the AWS Region its Glue database is in, such as us-east-1.",
        ));
    }
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        return Err(EngineError::plain(
            "The Athena connection needs an access key ID and secret access key that may read the Glue database.",
        ));
    }
    for (name, part) in [
        ("database", database.as_str()),
        ("catalog", catalog.as_str()),
        ("workgroup", workgroup.as_str()),
    ] {
        if !is_athena_name(part) {
            return Err(EngineError::plain(format!(
                "The Athena connection needs its {name}."
            )));
        }
    }
    if let Some(loc) = &output_location {
        if !loc.starts_with("s3://") {
            return Err(EngineError::plain(
                "The Athena output location must be an s3:// address.",
            ));
        }
    }

    Ok(AthenaConnection {
        region,
        credentials: AwsCredentials {
            access_key_id,
            secret_access_key,
            session_token,
        },
        database,
        catalog,
        workgroup,
        output_location,
    })
}

/// Why a check was stopped when exceeding the bytes scanned limit (`describeScanLimit`).
pub fn describe_scan_limit(max_bytes_scanned: u64) -> String {
    let gigabytes = ((max_bytes_scanned as f64) / (1024.0 * 1024.0 * 1024.0)).round() as u64;
    format!(
        "This check would read more than the {gigabytes} GB a check may read, so it was stopped. Sample it, or raise the limit in Data Observability's Settings."
    )
}

/// Quotes a string literal for Athena SQL (`athenaStringLiteral`).
pub fn athena_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Parses Athena `ResultSet` rows, skipping the header row when requested (`readAthenaRows`).
pub fn read_athena_rows(result_set: &Value, skip_header: bool) -> Vec<Row> {
    let names: Vec<String> = result_set
        .get("ResultSetMetadata")
        .and_then(|m| m.get("ColumnInfo"))
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .map(|c| {
                    c.get("Name")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();

    let mut rows = Vec::new();
    let Some(raw_rows) = result_set.get("Rows").and_then(Value::as_array) else {
        return rows;
    };

    for (index, row_value) in raw_rows.iter().enumerate() {
        if skip_header && index == 0 {
            continue;
        }
        let data = row_value
            .get("Data")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut cells = Vec::with_capacity(names.len());
        for (col_idx, name) in names.iter().enumerate() {
            let cell_obj = data.get(col_idx).and_then(Value::as_object);
            let cell = match cell_obj.and_then(|o| o.get("VarCharValue")) {
                Some(Value::String(s)) => Cell::Text(s.clone()),
                Some(Value::Null) | None => Cell::Null,
                Some(other) => Cell::Text(other.to_string()),
            };
            cells.push((name.clone(), cell));
        }
        rows.push(Row { cells });
    }
    rows
}

/// HTTP client for AWS Glue Data Catalog and Amazon Athena (`AthenaApi`).
pub struct AthenaApi {
    connection: AthenaConnection,
    retry: DataSourceHttpRetry,
    no_sleep: bool,
}

impl AthenaApi {
    pub fn new(connection: AthenaConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_aws_answer, PROVIDER_TITLE),
            no_sleep: false,
        }
    }

    #[cfg(test)]
    pub fn without_sleep(mut self) -> Self {
        self.no_sleep = true;
        self.retry = self.retry.without_sleep();
        self
    }

    pub fn database(&self) -> &str {
        &self.connection.database
    }

    fn secrets(&self) -> Vec<String> {
        let mut s = vec![self.connection.credentials.secret_access_key.clone()];
        if let Some(token) = &self.connection.credentials.session_token {
            s.push(token.clone());
        }
        s
    }

    async fn call(
        &mut self,
        service: &str,
        target: &str,
        body: Value,
        operation: &str,
    ) -> Result<Value, EngineError> {
        let provider = if service == "glue" {
            GLUE_TITLE
        } else {
            PROVIDER_TITLE
        };
        let action = target.rsplit('.').next().unwrap_or(target);
        let said = format!("{operation} ({action})");
        let credentials = self.connection.credentials.clone();
        let region = self.connection.region.clone();
        let target_owned = target.to_string();
        let service_owned = service.to_string();
        let secrets = self.secrets();

        let exchange = self
            .retry
            .exchange(true, false, |_attempt| {
                let credentials = credentials.clone();
                let service = service_owned.clone();
                let region = region.clone();
                let target = target_owned.clone();
                let body = body.clone();
                async move {
                    Ok(sign_aws_json_request(
                        &credentials,
                        &service,
                        &region,
                        &target,
                        &body,
                        Duration::from_secs(60),
                        Utc::now(),
                    ))
                }
            })
            .await
            .map_err(|err| unreached_error(provider, &said, &err.message, &secrets))?;

        let response = &exchange.response;
        let parsed: Option<Value> = serde_json::from_str(&response.body_text).ok();
        let json_obj = parsed
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        if !(200..300).contains(&response.status) {
            let raw_code = aws_error_code_of(&response.body_text);
            let code_val = (!raw_code.is_empty()).then_some(Value::String(raw_code));
            let error_code = read_error_code(code_val.as_ref());
            let message = json_obj
                .get("message")
                .or_else(|| json_obj.get("Message"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if parsed.is_none() {
                        read_body_text(&response.body_text)
                    } else {
                        String::new()
                    }
                });
            let request_id =
                read_request_id_header(response, &["x-amzn-requestid", "x-amz-request-id"]);
            let busy =
                busy_of_exchange(&exchange, error_code.clone(), Utc::now().timestamp_millis());
            return Err(failed_answer_error(&FailedAnswer {
                provider,
                status_code: response.status,
                error_code: error_code.as_deref(),
                operation: &said,
                message: &message,
                attempts: exchange.attempts,
                request_id: request_id.as_deref(),
                request_id_label: None,
                refused_who: None,
                refused_advice: None,
                is_refusal: false,
                secrets: &secrets,
                busy,
            }));
        }

        Ok(Value::Object(json_obj))
    }

    /// Reads the Glue database metadata (`getDatabase`).
    pub async fn get_database(&mut self) -> Result<Value, EngineError> {
        let db = self.connection.database.clone();
        self.call(
            "glue",
            "AWSGlue.GetDatabase",
            json!({ "Name": db }),
            "reading the Glue database",
        )
        .await
    }

    /// Lists up to `max_tables` tables and views from the Glue database (`listTables`).
    pub async fn list_tables(&mut self, max_tables: usize) -> Result<Vec<Value>, EngineError> {
        let mut tables = Vec::new();
        let mut next_token = String::new();
        for _ in 0..MAX_TABLE_PAGES {
            let mut body = Map::new();
            body.insert(
                "DatabaseName".to_string(),
                Value::String(self.connection.database.clone()),
            );
            body.insert("MaxResults".to_string(), json!(100));
            if !next_token.is_empty() {
                body.insert("NextToken".to_string(), Value::String(next_token.clone()));
            }
            let page = self
                .call(
                    "glue",
                    "AWSGlue.GetTables",
                    Value::Object(body),
                    "listing the tables",
                )
                .await?;
            if let Some(items) = page.get("TableList").and_then(Value::as_array) {
                for item in items {
                    if tables.len() >= max_tables {
                        return Ok(tables);
                    }
                    if item.is_object() {
                        tables.push(item.clone());
                    }
                }
            }
            next_token = page
                .get("NextToken")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if next_token.is_empty() {
                break;
            }
        }
        Ok(tables)
    }

    /// Executes an Athena SQL query, polls until completion, enforces `max_bytes_scanned` and
    /// deadline, and reads up to `MAX_RESULT_PAGES` pages (`query`).
    pub async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
        operation: &str,
    ) -> Result<Vec<Row>, EngineError> {
        let mut param_idx = 0usize;
        let mut interpolated = String::with_capacity(statement.len());
        for ch in statement.chars() {
            if ch == '?' {
                if let Some(val) = params.get(param_idx) {
                    interpolated.push_str(&athena_string_literal(val));
                } else {
                    interpolated.push('?');
                }
                param_idx += 1;
            } else {
                interpolated.push(ch);
            }
        }

        let mut start_body = Map::new();
        start_body.insert(
            "ClientRequestToken".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        start_body.insert("QueryString".to_string(), Value::String(interpolated));
        start_body.insert(
            "QueryExecutionContext".to_string(),
            json!({
                "Database": self.connection.database,
                "Catalog": self.connection.catalog,
            }),
        );
        start_body.insert(
            "WorkGroup".to_string(),
            Value::String(self.connection.workgroup.clone()),
        );
        if let Some(output) = &self.connection.output_location {
            start_body.insert(
                "ResultConfiguration".to_string(),
                json!({ "OutputLocation": output }),
            );
        }

        let started = self
            .call(
                "athena",
                "AmazonAthena.StartQueryExecution",
                Value::Object(start_body),
                operation,
            )
            .await?;
        let execution_id = started
            .get("QueryExecutionId")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let started_at = Utc::now().timestamp_millis();

        loop {
            let status_resp = self
                .call(
                    "athena",
                    "AmazonAthena.GetQueryExecution",
                    json!({ "QueryExecutionId": execution_id }),
                    operation,
                )
                .await?;
            let execution = status_resp.get("QueryExecution");
            let status = execution.and_then(|e| e.get("Status"));
            let state = status
                .and_then(|s| s.get("State"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_uppercase())
                .unwrap_or_default();

            if state == "SUCCEEDED" {
                break;
            }
            if state == "FAILED" || state == "CANCELLED" {
                let reason = status
                    .and_then(|s| s.get("StateChangeReason"))
                    .and_then(Value::as_str)
                    .map(|s| clamp_utf16(s.trim(), 300).into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "no reason given".to_string());
                let message = format!("The Athena query {}: {reason}", state.to_lowercase());
                let athena_error = status.and_then(|s| s.get("AthenaError"));
                let retryable = athena_error
                    .and_then(|e| e.get("Retryable"))
                    .and_then(Value::as_bool)
                    == Some(true);
                let error_type = athena_error.and_then(|e| e.get("ErrorType")).and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                });

                if state == "FAILED"
                    && retryable
                    && error_type.is_none_or(|t| !ATHENA_TIMED_OUT_ERROR_TYPES.contains(&t))
                {
                    return Err(EngineError::busy(
                        message,
                        DataSourceBusy {
                            code: error_type.map(|t| format!("ErrorType {t}")),
                            wait_in_ms: None,
                        },
                    ));
                }
                return Err(EngineError::plain(message));
            }

            let scanned = execution
                .and_then(|e| e.get("Statistics"))
                .and_then(|s| s.get("DataScannedInBytes"))
                .and_then(|v| read_count_json(Some(v)));
            let is_over_limit = max_bytes_scanned
                .filter(|&limit| limit > 0)
                .is_some_and(|limit| scanned.is_some_and(|bytes| bytes > limit));
            let is_over_deadline =
                Utc::now().timestamp_millis() - started_at > ATHENA_QUERY_DEADLINE_IN_MS;

            if is_over_limit || is_over_deadline {
                let _ = self
                    .call(
                        "athena",
                        "AmazonAthena.StopQueryExecution",
                        json!({ "QueryExecutionId": execution_id }),
                        "stopping a query",
                    )
                    .await;
                return Err(EngineError::plain(if is_over_limit {
                    describe_scan_limit(max_bytes_scanned.unwrap_or(0))
                } else {
                    "The Athena query did not finish in time.".to_string()
                }));
            }

            if !self.no_sleep {
                tokio::time::sleep(Duration::from_millis(POLL_WAIT_IN_MS)).await;
            }
        }

        let mut rows = Vec::new();
        let mut next_token = String::new();
        for page in 0..MAX_RESULT_PAGES {
            let mut body = Map::new();
            body.insert(
                "QueryExecutionId".to_string(),
                Value::String(execution_id.clone()),
            );
            if !next_token.is_empty() {
                body.insert("NextToken".to_string(), Value::String(next_token.clone()));
            }
            let result = self
                .call(
                    "athena",
                    "AmazonAthena.GetQueryResults",
                    Value::Object(body),
                    operation,
                )
                .await?;
            if let Some(result_set) = result.get("ResultSet") {
                rows.extend(read_athena_rows(result_set, page == 0));
            }
            next_token = result
                .get("NextToken")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if next_token.is_empty() {
                break;
            }
        }
        Ok(rows)
    }
}

/// Maps a Glue `TableType` to a Data Asset kind (`readGlueKind`).
pub fn read_glue_kind(table_type: Option<&Value>) -> &'static str {
    let text = table_type
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_uppercase();
    if text == "VIRTUAL_VIEW" {
        asset_kind::VIEW
    } else {
        asset_kind::TABLE
    }
}

/// Extracts the `/* Presto View: <base64> */` payload when present.
fn extract_presto_view_base64(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let start_idx = lower.find("/*")?;
    let after_open = &text[start_idx + 2..];
    let close_rel = after_open.find("*/")?;
    let inside = after_open[..close_rel].trim();
    let inside_lower = inside.to_ascii_lowercase();
    let after_presto = inside_lower.strip_prefix("presto")?;
    let ws_len = after_presto.len() - after_presto.trim_start().len();
    if ws_len == 0 {
        return None;
    }
    let after_view = after_presto[ws_len..].strip_prefix("view:")?;
    let offset = inside.len() - after_view.len();
    let payload = inside[offset..].trim();
    (!payload.is_empty()).then_some(payload)
}

/// Extracts upstream tables referenced by a Glue `VIRTUAL_VIEW` (`readGlueViewSources`).
pub fn read_glue_view_sources(info: &Value, default_database: &str) -> Vec<(String, String)> {
    if read_glue_kind(info.get("TableType")) != asset_kind::VIEW {
        return Vec::new();
    }
    let view_name = read_text_json(info.get("Name"), MAX_IDENTIFIER_LENGTH);
    let view_database = {
        let db = read_text_json(info.get("DatabaseName"), MAX_IDENTIFIER_LENGTH);
        if db.is_empty() {
            default_database.to_string()
        } else {
            db
        }
    };
    let original_text = info
        .get("ViewOriginalText")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let expanded_text = info
        .get("ViewExpandedText")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let mut sql = String::new();
    let mut default_schema = view_database.clone();

    let presto_b64 = extract_presto_view_base64(original_text);
    if let Some(b64) = presto_b64 {
        let compact: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(bytes) = BASE64_STANDARD.decode(compact.as_bytes()) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                if let Ok(Value::Object(record)) = serde_json::from_str::<Value>(&decoded) {
                    if let Some(orig_sql) = record.get("originalSql").and_then(Value::as_str) {
                        sql = orig_sql.to_string();
                    }
                    if let Some(schema) = record
                        .get("schema")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        default_schema = schema.to_string();
                    }
                }
            }
        }
    }

    if sql.is_empty() {
        sql = if presto_b64.is_some() {
            expanded_text.to_string()
        } else if !original_text.is_empty() {
            original_text.to_string()
        } else {
            expanded_text.to_string()
        };
    }

    if sql.is_empty() {
        return Vec::new();
    }

    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for table_ref in extract_sql_tables(&sql) {
        let schema_raw = table_ref
            .schema
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_schema);
        let schema = clamp_utf16(schema_raw, MAX_IDENTIFIER_LENGTH).into_owned();
        let table = clamp_utf16(&table_ref.table, MAX_IDENTIFIER_LENGTH).into_owned();
        if schema.is_empty()
            || table.is_empty()
            || (schema.eq_ignore_ascii_case(&view_database)
                && table.eq_ignore_ascii_case(&view_name))
        {
            continue;
        }
        let key = format!("{schema}\0{table}").to_lowercase();
        if seen.insert(key) {
            sources.push((schema, table));
        }
    }
    sources
}

/// Converts a Glue table object into a [`RawTable`] and its [`RawColumn`]s (`readGlueTable`).
pub fn read_glue_table(info: &Value, now: DateTime<Utc>) -> Option<(RawTable, Vec<RawColumn>)> {
    let name = read_text_json(info.get("Name"), MAX_IDENTIFIER_LENGTH);
    let schema = read_text_json(info.get("DatabaseName"), MAX_IDENTIFIER_LENGTH);
    if name.is_empty() || schema.is_empty() {
        return None;
    }

    let kind = read_glue_kind(info.get("TableType"));
    let parameters = info.get("Parameters").and_then(Value::as_object);
    let is_iceberg = parameters
        .and_then(|p| p.get("table_type"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("ICEBERG"))
        || parameters
            .and_then(|p| p.get("metadata_location"))
            .is_some_and(|v| match v {
                Value::String(s) => !s.is_empty(),
                Value::Bool(b) => *b,
                Value::Null => false,
                _ => true,
            });
    let updated_at = info
        .get("UpdateTime")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|v| v.is_finite() && *v > 0.0);

    let storage_cols = info
        .get("StorageDescriptor")
        .and_then(|s| s.get("Columns"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let partition_cols = info
        .get("PartitionKeys")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut columns = Vec::new();
    for (index, col_val) in storage_cols.iter().chain(partition_cols.iter()).enumerate() {
        let col_name = read_text_json(col_val.get("Name"), MAX_COLUMN_NAME_LENGTH);
        if col_name.is_empty() {
            continue;
        }
        let data_type = read_text_json(col_val.get("Type"), MAX_COLUMN_TYPE_LENGTH).to_lowercase();
        columns.push(RawColumn {
            schema: schema.clone(),
            table: name.clone(),
            column: DataAssetColumn {
                name: col_name,
                data_type,
                is_nullable: true,
                position: (index + 1) as u64,
            },
        });
    }

    let holds_rows = kind == asset_kind::TABLE;
    let estimated_rows = if holds_rows {
        let param = parameters.and_then(|p| p.get("numRows").or_else(|| p.get("recordCount")));
        read_count_json(param)
    } else {
        None
    };
    let size_in_bytes = if holds_rows {
        read_count_json(parameters.and_then(|p| p.get("totalSize")))
    } else {
        None
    };
    let seconds_since_change = if holds_rows && is_iceberg {
        updated_at.map(|ts| {
            let now_secs = (now.timestamp_millis() as f64) / 1000.0;
            let diff = (now_secs - ts).floor();
            if diff > 0.0 {
                diff as u64
            } else {
                0
            }
        })
    } else {
        None
    };

    Some((
        RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows,
            size_in_bytes,
            write_count: None,
            seconds_since_change,
            read_count: None,
            seconds_since_read: None,
            columns_are_inferred: false,
            is_change_time_from_data: false,
            columns_not_read: false,
            entity_set_name: None,
        },
        columns,
    ))
}

/// Amazon Athena / AWS Glue catalog session (`AthenaCatalog`).
pub struct AthenaCatalog {
    api: AthenaApi,
    view_edges: Vec<CollectedLineageEdge>,
    is_catalog_complete: bool,
}

impl AthenaCatalog {
    pub async fn open(
        connection_string: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection = read_athena_connection(connection_string)?;
        let mut session = Self {
            api: AthenaApi::new(connection, transport),
            view_edges: Vec::new(),
            is_catalog_complete: false,
        };
        session.api.get_database().await?;
        Ok(session)
    }

    #[cfg(test)]
    pub fn from_api(api: AthenaApi) -> Self {
        Self {
            api,
            view_edges: Vec::new(),
            is_catalog_complete: false,
        }
    }
}

#[async_trait]
impl CatalogSession for AthenaCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let now = Utc::now();
        let mut tables = Vec::new();
        let mut columns = Vec::new();
        let mut view_edges = Vec::new();
        let infos = self.api.list_tables(options.max_tables).await?;
        let default_db = self.api.database().to_string();

        for info in &infos {
            let Some((table, table_columns)) = read_glue_table(info, now) else {
                continue;
            };
            let table_schema = table.schema.clone();
            let table_name = table.name.clone();
            tables.push(table);

            for col in table_columns {
                if columns.len() < options.max_columns {
                    columns.push(col);
                }
            }

            for (src_schema, src_table) in read_glue_view_sources(info, &default_db) {
                let is_cross_database = !src_schema.eq_ignore_ascii_case(&table_schema);
                let row = Row {
                    cells: vec![
                        (
                            "upstream_database".to_string(),
                            if is_cross_database {
                                Cell::Text(src_schema.clone())
                            } else {
                                Cell::Null
                            },
                        ),
                        ("upstream_schema".to_string(), Cell::Text(src_schema)),
                        ("upstream_table".to_string(), Cell::Text(src_table)),
                        (
                            "downstream_schema".to_string(),
                            Cell::Text(table_schema.clone()),
                        ),
                        (
                            "downstream_table".to_string(),
                            Cell::Text(table_name.clone()),
                        ),
                    ],
                };
                if let Some(edge) = read_lineage_row(&row, VIEW_DEFINITION_SOURCE) {
                    view_edges.push(edge);
                }
            }
        }

        self.view_edges = view_edges;
        self.is_catalog_complete = infos.len() < options.max_tables;

        Ok(CatalogRead {
            tables,
            columns,
            ..CatalogRead::default()
        })
    }

    async fn read_lineage(
        &mut self,
        _options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        Ok(LineageRead {
            edges: self
                .view_edges
                .iter()
                .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
                .cloned()
                .collect(),
            is_view_lineage_complete: self.is_catalog_complete,
            warnings: Vec::new(),
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let max_bytes = limits.and_then(|l| l.max_bytes_scanned);
        self.api
            .query(sql, params, max_bytes, "running a check")
            .await
    }

    async fn close(self: Box<Self>) {}
}

impl std::fmt::Debug for AthenaApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AthenaApi")
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AthenaCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AthenaCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, FakeApi};

    #[test]
    fn parses_athena_connection_and_rejects_bad_inputs() {
        let conn = read_athena_connection(
            r#"{"region":"US-EAST-1","accessKeyId":"AKIA1","secretAccessKey":"SEC1","database":"analytics"}"#,
        )
        .ok();
        assert!(conn.is_some());
        if let Some(conn) = conn {
            assert_eq!(conn.region, "us-east-1");
            assert_eq!(conn.catalog, "AwsDataCatalog");
            assert_eq!(conn.workgroup, "primary");
        }
        assert!(read_athena_connection(
            r#"{"region":"bad","accessKeyId":"AKIA1","secretAccessKey":"SEC1","database":"analytics"}"#
        )
        .is_err());
        assert!(read_athena_connection(
            r#"{"region":"us-east-1","accessKeyId":"AKIA1","secretAccessKey":"SEC1","database":"analytics","outputLocation":"http://bad"}"#
        )
        .is_err());
    }

    #[test]
    fn reads_glue_iceberg_table_and_presto_view_lineage() {
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let iceberg = json!({
            "Name": "orders",
            "DatabaseName": "analytics",
            "TableType": "EXTERNAL_TABLE",
            "UpdateTime": (now.timestamp() - 120) as f64,
            "Parameters": {
                "table_type": "ICEBERG",
                "numRows": "5000",
                "totalSize": "1048576"
            },
            "StorageDescriptor": {
                "Columns": [{ "Name": "id", "Type": "bigint" }]
            },
            "PartitionKeys": [{ "Name": "dt", "Type": "string" }]
        });
        let parsed = read_glue_table(&iceberg, now);
        assert!(parsed.is_some());
        if let Some((table, cols)) = parsed {
            assert_eq!(table.estimated_rows, Some(5000));
            assert_eq!(table.size_in_bytes, Some(1_048_576));
            assert_eq!(table.seconds_since_change, Some(120));
            assert_eq!(cols.len(), 2);
            assert_eq!(cols[1].column.name, "dt");
            assert_eq!(cols[1].column.position, 2);
        }

        let payload = BASE64_STANDARD.encode(
            r#"{"originalSql":"SELECT * FROM raw.events JOIN orders ON events.id = orders.id","schema":"analytics"}"#,
        );
        let view = json!({
            "Name": "daily_orders",
            "DatabaseName": "analytics",
            "TableType": "VIRTUAL_VIEW",
            "ViewOriginalText": format!("/* Presto View: {payload} */")
        });
        let sources = read_glue_view_sources(&view, "analytics");
        assert_eq!(
            sources,
            vec![
                ("raw".to_string(), "events".to_string()),
                ("analytics".to_string(), "orders".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn athena_query_stops_when_bytes_scanned_exceeds_limit() {
        let api_mock = FakeApi::new(|req, _before| {
            let target = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-amz-target"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            match target {
                "AmazonAthena.StartQueryExecution" => {
                    Ok(answer(200, &json!({ "QueryExecutionId": "q-1" })))
                }
                "AmazonAthena.GetQueryExecution" => Ok(answer(
                    200,
                    &json!({
                        "QueryExecution": {
                            "Status": { "State": "RUNNING" },
                            "Statistics": { "DataScannedInBytes": 6_000_000_000u64 }
                        }
                    }),
                )),
                "AmazonAthena.StopQueryExecution" => Ok(answer(200, &json!({}))),
                other => Ok(answer(
                    500,
                    &json!({ "message": format!("unexpected target {other}") }),
                )),
            }
        });

        let conn = read_athena_connection(
            r#"{"region":"us-east-1","accessKeyId":"AKIA1","secretAccessKey":"SEC1","database":"analytics"}"#,
        );
        assert!(conn.is_ok());
        if let Ok(conn) = conn {
            let mut client = AthenaApi::new(conn, api_mock.clone()).without_sleep();
            let err = client
                .query(
                    "SELECT count(*) FROM orders",
                    &[],
                    Some(5 * 1024 * 1024 * 1024),
                    "running a check",
                )
                .await;
            assert!(err.is_err());
            if let Err(e) = err {
                assert!(e.message.contains("5 GB"));
            }
            assert_eq!(api_mock.requests().len(), 3);
        }
    }

    #[tokio::test]
    async fn covers_athena_connection_pagination_failures_retryable_errors_and_views() {
        // Connection validation & Debug redaction.
        assert!(read_athena_connection("not-json").is_err());
        assert!(read_athena_connection(r#"{"region":"us-east-1","database":"db"}"#).is_err());
        assert!(read_athena_connection(
            r#"{"region":"us-east-1","accessKeyId":"a","secretAccessKey":"s","database":"bad db!"}"#
        )
        .is_err());
        assert!(read_athena_connection(r#"{"region":"us-east-1","accessKeyId":"a","secretAccessKey":"s","database":"db","outputLocation":"http://not-s3"}"#).is_err());
        let conn = read_athena_connection(
            r#"{"region":"us-east-1","accessKeyId":"AKIA","secretAccessKey":"SUPER_SECRET","sessionToken":"SESS_TOK","database":"db","catalog":"MyCat","workgroup":"wg1","outputLocation":"s3://out/prefix"}"#,
        );
        assert!(conn.is_ok());
        let Ok(conn) = conn else { return };
        let dbg = format!("{conn:?}");
        assert!(dbg.contains("us-east-1"));
        assert!(!dbg.contains("SUPER_SECRET"));
        assert!(!dbg.contains("SESS_TOK"));

        // read_athena_rows edge cases & Glue view fallbacks.
        assert!(read_athena_rows(&json!({}), true).is_empty());
        let parsed_rows = read_athena_rows(
            &json!({
                "ResultSetMetadata": {"ColumnInfo": [{"Name": "A"}, {"Name": "B"}]},
                "Rows": [
                    {"Data": [{"VarCharValue": "A"}, {"VarCharValue": "B"}]},
                    {"Data": [{"VarCharValue": null}, {"VarCharValue": 42}]}
                ]
            }),
            true,
        );
        assert_eq!(parsed_rows.len(), 1);
        assert!(matches!(parsed_rows[0].get("a"), Cell::Null));
        assert_eq!(parsed_rows[0].get("b").as_text().as_deref(), Some("42"));

        // Non-Presto Glue view (expanded text fallback, empty sql, self-reference skipped).
        assert!(
            read_glue_view_sources(&json!({"Name": "v", "TableType": "VIRTUAL_VIEW"}), "db")
                .is_empty()
        );
        let plain_view = read_glue_view_sources(
            &json!({
                "Name": "v",
                "TableType": "VIRTUAL_VIEW",
                "ViewExpandedText": "SELECT * FROM raw.src JOIN db.v ON 1=1"
            }),
            "db",
        );
        assert_eq!(plain_view, vec![("raw".to_string(), "src".to_string())]);
        assert!(read_glue_table(&json!({"Name": ""}), Utc::now()).is_none());

        // AthenaApi: multi-page list_tables (with max_tables cap), query with `?` interpolation +
        // multi-page results, retryable FAILED (ErrorType 100 -> busy), timed-out FAILED (ErrorType 206 -> plain),
        // CANCELLED, HTTP 400 with x-amzn-requestid, and transport timeout!
        let mock = FakeApi::new(|req, before| {
            let target = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-amz-target"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            match target {
                "AWSGlue.GetTables" => {
                    if !body.contains("NextToken") {
                        Ok(answer(
                            200,
                            &json!({"TableList": [{"Name": "t1"}, "ignored"], "NextToken": "p2"}),
                        ))
                    } else {
                        Ok(answer(
                            200,
                            &json!({"TableList": [{"Name": "t2"}, {"Name": "t3"}]}),
                        ))
                    }
                }
                "AWSGlue.GetDatabase" => Ok(ou_security_connectors::testing::with_header(
                    answer(
                        400,
                        &json!({"__type": "EntityNotFoundException", "Message": "missing db"}),
                    ),
                    "x-amzn-requestid",
                    "req-athena-1",
                )),
                "AmazonAthena.StartQueryExecution" => {
                    if body.contains("TIMEOUT") {
                        return Err(ou_security_connectors::testing::timed_out());
                    }
                    let id = if body.contains("BUSY") {
                        "q-busy"
                    } else if body.contains("TIMEDOUT") {
                        "q-206"
                    } else if body.contains("CANCEL") {
                        "q-cancel"
                    } else {
                        "q-ok"
                    };
                    Ok(answer(200, &json!({"QueryExecutionId": id})))
                }
                "AmazonAthena.GetQueryExecution" => {
                    if body.contains("q-busy") {
                        Ok(answer(
                            200,
                            &json!({"QueryExecution": {"Status": {
                                "State": "FAILED",
                                "StateChangeReason": "internal glitch",
                                "AthenaError": {"Retryable": true, "ErrorType": 100}
                            }}}),
                        ))
                    } else if body.contains("q-206") {
                        Ok(answer(
                            200,
                            &json!({"QueryExecution": {"Status": {
                                "State": "FAILED",
                                "StateChangeReason": "query timeout",
                                "AthenaError": {"Retryable": true, "ErrorType": "206"}
                            }}}),
                        ))
                    } else if body.contains("q-cancel") {
                        Ok(answer(
                            200,
                            &json!({"QueryExecution": {"Status": {"State": "CANCELLED"}}}),
                        ))
                    } else if before == 0 {
                        Ok(answer(
                            200,
                            &json!({"QueryExecution": {"Status": {"State": "QUEUED"}}}),
                        ))
                    } else {
                        Ok(answer(
                            200,
                            &json!({"QueryExecution": {"Status": {"State": "SUCCEEDED"}}}),
                        ))
                    }
                }
                "AmazonAthena.GetQueryResults" => {
                    if !body.contains("NextToken") {
                        Ok(answer(
                            200,
                            &json!({
                                "ResultSet": {
                                    "ResultSetMetadata": {"ColumnInfo": [{"Name": "c"}]},
                                    "Rows": [{"Data": [{"VarCharValue": "c"}]}, {"Data": [{"VarCharValue": "1"}]}]
                                },
                                "NextToken": "r2"
                            }),
                        ))
                    } else {
                        Ok(answer(
                            200,
                            &json!({
                                "ResultSet": {
                                    "ResultSetMetadata": {"ColumnInfo": [{"Name": "c"}]},
                                    "Rows": [{"Data": [{"VarCharValue": "2"}]}]
                                }
                            }),
                        ))
                    }
                }
                _ => Ok(answer(500, &json!({}))),
            }
        });

        let mut api = AthenaApi::new(conn, mock).without_sleep();
        assert!(api.get_database().await.is_err());
        assert_eq!(api.list_tables(2).await.ok().map(|t| t.len()), Some(2));
        let ok_rows = api
            .query("SELECT ? AS a, ? AS b", &["o'ne".into()], None, "check")
            .await;
        assert_eq!(ok_rows.ok().map(|r| r.len()), Some(2));
        assert!(api
            .query("SELECT BUSY", &[], None, "check")
            .await
            .is_err_and(|e| e.busy.is_some()));
        assert!(api
            .query("SELECT TIMEDOUT", &[], None, "check")
            .await
            .is_err_and(|e| e.busy.is_none()));
        assert!(api
            .query("SELECT CANCEL", &[], None, "check")
            .await
            .is_err());
        assert!(api
            .query("SELECT TIMEOUT", &[], None, "check")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn athena_catalog_open_read_lineage_aggregate_and_iceberg_params_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let conn_json = json!({
            "region": "us-east-1",
            "database": "analytics",
            "outputLocation": "s3://bucket/results/",
            "accessKeyId": "AKIAEXAMPLE",
            "secretAccessKey": "secret-example",
        })
        .to_string();

        // Cover Iceberg metadata_location parameter shapes (string/bool/null/number).
        for param in [
            json!({"metadata_location": "s3://b/m.json"}),
            json!({"metadata_location": true}),
            json!({"metadata_location": null}),
            json!({"metadata_location": 1}),
        ] {
            let _ = read_glue_table(
                &json!({
                    "Name": "iceberg_tbl",
                    "DatabaseName": "analytics",
                    "TableType": "EXTERNAL_TABLE",
                    "Parameters": param,
                    "StorageDescriptor": {"Columns": [{"Name": "id", "Type": "bigint"}]}
                }),
                Utc::now(),
            );
        }

        let mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let target = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-amz-target"))
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            match target {
                "AWSGlue.GetDatabase" => {
                    Ok(answer(200, &json!({"Database": {"Name": "analytics"}})))
                }
                "AWSGlue.GetTables" => Ok(answer(
                    200,
                    &json!({
                        "TableList": [
                            {
                                "Name": "orders",
                                "DatabaseName": "analytics",
                                "TableType": "EXTERNAL_TABLE",
                                "StorageDescriptor": {
                                    "Columns": [{"Name": "id", "Type": "bigint"}]
                                }
                            },
                            {
                                "Name": "orders_view",
                                "DatabaseName": "analytics",
                                "TableType": "VIRTUAL_VIEW",
                                "ViewExpandedText": "SELECT * FROM analytics.orders JOIN other_db.raw_tbl ON 1=1"
                            },
                            {"Name": ""}
                        ]
                    }),
                )),
                "AmazonAthena.StartQueryExecution" => {
                    Ok(answer(200, &json!({"QueryExecutionId": "q-agg"})))
                }
                "AmazonAthena.GetQueryExecution" => Ok(answer(
                    200,
                    &json!({"QueryExecution": {"Status": {"State": "SUCCEEDED"}}}),
                )),
                "AmazonAthena.GetQueryResults" => Ok(answer(
                    200,
                    &json!({
                        "ResultSet": {
                            "ResultSetMetadata": {"ColumnInfo": [{"Name": "cnt", "Type": "bigint"}]},
                            "Rows": [
                                {"Data": [{"VarCharValue": "cnt"}]},
                                {"Data": [{"VarCharValue": "9"}]}
                            ]
                        }
                    }),
                )),
                _ => Ok(ou_security_connectors::transport::HttpResponse::new(
                    500,
                    "plain error text",
                    std::collections::BTreeMap::new(),
                )),
            }
        });

        let mut cat = AthenaCatalog::open(&conn_json, mock)
            .await
            .map_err(EngineError::into_message)?;
        assert!(format!("{cat:?}").contains("analytics"));
        assert_eq!(cat.api.database(), "analytics");

        let opts = TableHealthCollectOptions::new();
        let read = cat.read(&opts).await.map_err(EngineError::into_message)?;
        assert_eq!(read.tables.len(), 2);
        assert_eq!(read.columns.len(), 1);
        let lin = cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(lin.edges.len(), 2);
        assert!(lin.is_view_lineage_complete);
        let agg = cat
            .read_aggregate(
                "SELECT COUNT(*) AS cnt FROM orders",
                &[],
                Some(&CheckLimits {
                    max_bytes_scanned: Some(10_000),
                }),
            )
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(agg.len(), 1);
        Box::new(cat).close().await;
        Ok(())
    }
}
