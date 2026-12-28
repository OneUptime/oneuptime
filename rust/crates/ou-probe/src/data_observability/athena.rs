//! Amazon Athena & AWS Glue Data Catalog table-health collector signed with AWS SigV4
//! (`AthenaApi.ts` and `AthenaCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness_with_restarts, read_count_json, stringify_json, CheckQueryRunner,
    CollectCtx, GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use http::Method;
use ou_data_source_reader::http::{
    aws_error_code_of, busy_of_exchange, classify_aws_answer, read_error_code, DataCheckRestarts,
    DataSourceBusy, DataSourceHttpRetry, EngineError, ATHENA_TIMED_OUT_ERROR_TYPES,
};
use ou_data_source_reader::warehouse::{read_glue_kind, read_glue_view_sources};
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::{sign_aws_request, AwsSignInput, SsrfPolicy};
use ou_security_connectors::transport::{HttpBody, HttpRequest};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

const MAX_TABLE_PAGES: usize = 100;
const MAX_RESULT_PAGES: usize = 20;
const ATHENA_QUERY_DEADLINE: Duration = Duration::from_secs(4 * 60);
const POLL_WAIT: Duration = Duration::from_millis(1_500);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_COLUMN_NAME_LEN: usize = 240;
const MAX_COLUMN_TYPE_LEN: usize = 120;

/// Parsed Amazon Athena / AWS Glue JSON connection (`AthenaConnection`).
#[derive(Clone)]
pub struct AthenaConnection {
    /// AWS region (e.g., `us-east-1`).
    pub region: String,
    /// AWS IAM access key ID.
    pub access_key_id: String,
    /// AWS IAM secret access key.
    pub secret_access_key: String,
    /// Optional AWS STS session token.
    pub session_token: Option<String>,
    /// Glue Data Catalog database name.
    pub database: String,
    /// Athena catalog name (default `"AwsDataCatalog"`).
    pub catalog: String,
    /// Athena workgroup (default `"primary"`).
    pub workgroup: String,
    /// Optional S3 output location (`s3://...`).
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

fn is_aws_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    parts.len() >= 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn is_athena_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parses an Amazon Athena JSON connection string (`readAthenaConnection`).
pub fn read_athena_connection(value: &str) -> Result<AthenaConnection, String> {
    let raw = serde_json::from_str::<Value>(value.trim())
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let text = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let region = text("region").to_ascii_lowercase();
    let access_key_id = text("accessKeyId");
    let secret_access_key = text("secretAccessKey");
    let session_token = Some(text("sessionToken")).filter(|s| !s.is_empty());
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
    let output_location = Some(text("outputLocation")).filter(|s| !s.is_empty());

    if !is_aws_region(&region) {
        return Err("The Athena connection needs a valid AWS region (e.g. us-east-1).".to_string());
    }
    if access_key_id.is_empty() || secret_access_key.is_empty() {
        return Err("The Athena connection needs accessKeyId and secretAccessKey.".to_string());
    }
    for (label, part) in [
        ("database", database.as_str()),
        ("catalog", catalog.as_str()),
        ("workgroup", workgroup.as_str()),
    ] {
        if !is_athena_name(part) {
            return Err(format!("The Athena connection needs a valid {label}."));
        }
    }
    if let Some(loc) = &output_location {
        if !loc.starts_with("s3://") {
            return Err("The Athena outputLocation must be an s3:// address.".to_string());
        }
    }
    Ok(AthenaConnection {
        region,
        access_key_id,
        secret_access_key,
        session_token,
        database,
        catalog,
        workgroup,
        output_location,
    })
}

fn describe_scan_limit(max_bytes_scanned: u64) -> String {
    let gigabytes = ((max_bytes_scanned as f64) / (1024.0 * 1024.0 * 1024.0)).round() as u64;
    format!(
        "This check would read more than the {gigabytes} GB a check may read, so it was stopped. Sample it, or raise the limit in Data Observability's Settings."
    )
}

fn athena_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn interpolate_athena_params(sql: &str, params: &[String]) -> String {
    if params.is_empty() {
        return sql.to_string();
    }
    let mut param_idx = 0usize;
    let mut out = String::with_capacity(sql.len());
    for ch in sql.chars() {
        if ch == '?' {
            if let Some(val) = params.get(param_idx) {
                out.push_str(&athena_string_literal(val));
            } else {
                out.push('?');
            }
            param_idx += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

fn read_athena_rows(result_set: &Value, skip_header: bool) -> Vec<Row> {
    let col_names: Vec<String> = result_set
        .get("ResultSetMetadata")
        .and_then(|m| m.get("ColumnInfo"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    c.get("Name")
                        .or_else(|| c.get("Label"))
                        .and_then(Value::as_str)
                        .map(|n| n.trim().to_ascii_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let Some(raw_rows) = result_set.get("Rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let start = usize::from(skip_header && !raw_rows.is_empty());
    let mut out = Vec::new();
    for row_val in raw_rows.iter().skip(start) {
        let Some(data) = row_val.get("Data").and_then(Value::as_array) else {
            continue;
        };
        let mut cells = Vec::with_capacity(col_names.len());
        for (idx, name) in col_names.iter().enumerate() {
            let cell = match data
                .get(idx)
                .and_then(|d| d.get("VarCharValue"))
                .and_then(Value::as_str)
            {
                Some(s) => Cell::Text(s.to_string()),
                None => Cell::Null,
            };
            cells.push((name.clone(), cell));
        }
        out.push(Row { cells });
    }
    out
}

struct AthenaApiClient {
    connection: AthenaConnection,
    glue_endpoint: String,
    athena_endpoint: String,
    retry: DataSourceHttpRetry,
    poll_wait: Duration,
    query_deadline: Duration,
}

impl AthenaApiClient {
    fn new(
        connection: AthenaConnection,
        glue_endpoint: String,
        athena_endpoint: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
        poll_wait: Duration,
    ) -> Self {
        let transport = Arc::new(GuardedHttpClient::new(trusted_cas, policy, REQUEST_TIMEOUT));
        Self {
            connection,
            glue_endpoint,
            athena_endpoint,
            retry: DataSourceHttpRetry::new(transport, classify_aws_answer, "Amazon Athena"),
            poll_wait,
            query_deadline: ATHENA_QUERY_DEADLINE,
        }
    }

    #[cfg(test)]
    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    async fn aws_rpc(
        &mut self,
        service: &str,
        endpoint: &str,
        target: &str,
        body: &Value,
        operation: &str,
    ) -> Result<Map<String, Value>, EngineError> {
        let parsed = Url::parse(endpoint).map_err(|e| format!("Invalid AWS endpoint: {e}"))?;
        let host = match parsed.port() {
            Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };
        let path = parsed.path().to_string();
        let payload_text = body.to_string();
        let endpoint_owned = endpoint.to_string();
        let service_owned = service.to_string();
        let target_owned = target.to_string();
        let region = self.connection.region.clone();
        let access_key_id = self.connection.access_key_id.clone();
        let secret_access_key = self.connection.secret_access_key.clone();
        let session_token = self.connection.session_token.clone();

        let exchange = self
            .retry
            .exchange(true, true, move |_attempt| {
                let host = host.clone();
                let path = path.clone();
                let payload_text = payload_text.clone();
                let endpoint = endpoint_owned.clone();
                let service = service_owned.clone();
                let target = target_owned.clone();
                let region = region.clone();
                let access_key_id = access_key_id.clone();
                let secret_access_key = secret_access_key.clone();
                let session_token = session_token.clone();
                async move {
                    let extra = [
                        ("Content-Type", "application/x-amz-json-1.1"),
                        ("X-Amz-Target", target.as_str()),
                    ];
                    let signed = sign_aws_request(&AwsSignInput {
                        method: "POST",
                        host: &host,
                        path: &path,
                        query: &[],
                        region: &region,
                        service: &service,
                        access_key_id: &access_key_id,
                        secret_access_key: &secret_access_key,
                        session_token: session_token.as_deref(),
                        headers: &extra,
                        body: payload_text.as_bytes(),
                        now: Utc::now(),
                    });
                    let mut req = HttpRequest::new(Method::POST, endpoint, REQUEST_TIMEOUT);
                    for (k, v) in signed {
                        if !k.eq_ignore_ascii_case("host") {
                            req = req.header(&k, v);
                        }
                    }
                    req = req.header("Accept", "application/json");
                    req.body = Some(HttpBody::Text(payload_text));
                    Ok(req)
                }
            })
            .await
            .map_err(|e| {
                EngineError::network(format!(
                    "AWS {service} could not be reached while {operation}: {}",
                    e.message
                ))
            })?;
        let resp = &exchange.response;
        if (300..400).contains(&resp.status) {
            return Err(EngineError::plain(format!(
                "AWS {service} returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            )));
        }
        let parsed_body = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let raw_code = aws_error_code_of(&resp.body_text);
            let error_code =
                read_error_code((!raw_code.is_empty()).then_some(&Value::String(raw_code)));
            let msg = parsed_body
                .as_ref()
                .and_then(|o| o.get("Message").or_else(|| o.get("message")))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            let message = format!(
                "AWS {service} returned HTTP {} while {operation}: {msg}",
                resp.status
            );
            let busy = busy_of_exchange(&exchange, error_code, Utc::now().timestamp_millis());
            return Err(match busy {
                Some(busy) => EngineError::busy(message, busy),
                None => EngineError::plain(message),
            });
        }
        let status = resp.status;
        parsed_body.ok_or_else(|| {
            EngineError::plain(format!(
                "AWS {service} returned non-JSON body (HTTP {status}) while {operation}."
            ))
        })
    }

    async fn get_database(&mut self) -> Result<(), String> {
        let endpoint = self.glue_endpoint.clone();
        let req = json!({ "Name": self.connection.database });
        self.aws_rpc(
            "glue",
            &endpoint,
            "AWSGlue.GetDatabase",
            &req,
            "checking Glue database",
        )
        .await
        .map(|_| ())
        .map_err(EngineError::into_message)
    }

    async fn get_tables(&mut self, max_tables: usize) -> Result<Vec<Value>, String> {
        let endpoint = self.glue_endpoint.clone();
        let database = self.connection.database.clone();
        let mut out = Vec::new();
        let mut next_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        for _ in 0..MAX_TABLE_PAGES {
            let mut req = json!({
                "DatabaseName": database,
                "MaxResults": 100
            });
            if let Some(tok) = &next_token {
                req["NextToken"] = json!(tok);
            }
            let body = self
                .aws_rpc(
                    "glue",
                    &endpoint,
                    "AWSGlue.GetTables",
                    &req,
                    "listing Glue tables",
                )
                .await
                .map_err(EngineError::into_message)?;
            if let Some(list) = body.get("TableList").and_then(Value::as_array) {
                for item in list {
                    out.push(item.clone());
                    if out.len() >= max_tables {
                        return Ok(out);
                    }
                }
            }
            let tok = body
                .get("NextToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            match tok {
                Some(t) if seen_tokens.insert(t.clone()) => next_token = Some(t),
                _ => break,
            }
        }
        Ok(out)
    }

    async fn query_athena(
        &mut self,
        sql: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
        operation: &str,
    ) -> Result<Vec<Row>, EngineError> {
        let endpoint = self.athena_endpoint.clone();
        let statement = interpolate_athena_params(sql, params);
        let mut start_req = json!({
            "QueryString": statement,
            "ClientRequestToken": Uuid::new_v4().to_string(),
            "QueryExecutionContext": {
                "Database": self.connection.database,
                "Catalog": self.connection.catalog,
            },
            "WorkGroup": self.connection.workgroup,
        });
        if let Some(loc) = &self.connection.output_location {
            start_req["ResultConfiguration"] = json!({ "OutputLocation": loc });
        }
        let started_body = self
            .aws_rpc(
                "athena",
                &endpoint,
                "AmazonAthena.StartQueryExecution",
                &start_req,
                operation,
            )
            .await?;
        let exec_id = started_body
            .get("QueryExecutionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                EngineError::plain("Athena StartQueryExecution returned no QueryExecutionId.")
            })?
            .to_string();

        let started_at = Instant::now();
        loop {
            let status_body = self
                .aws_rpc(
                    "athena",
                    &endpoint,
                    "AmazonAthena.GetQueryExecution",
                    &json!({ "QueryExecutionId": exec_id }),
                    operation,
                )
                .await?;
            let status = status_body
                .get("QueryExecution")
                .and_then(|q| q.get("Status"));
            let state = status
                .and_then(|s| s.get("State"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_uppercase();
            match state.as_str() {
                "SUCCEEDED" => break,
                "FAILED" | "CANCELLED" => {
                    let reason = status
                        .and_then(|s| s.get("StateChangeReason"))
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    let message = format!("Athena query {state}: {reason}");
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
                _ => {
                    let scanned = status_body
                        .get("QueryExecution")
                        .and_then(|q| q.get("Statistics"))
                        .and_then(|s| s.get("DataScannedInBytes"))
                        .and_then(|v| read_count_json(Some(v)));
                    let is_over_limit = max_bytes_scanned
                        .filter(|&limit| limit > 0)
                        .is_some_and(|limit| scanned.is_some_and(|bytes| bytes > limit));
                    let is_over_deadline = started_at.elapsed() > self.query_deadline;
                    if is_over_limit || is_over_deadline {
                        let _ = self
                            .aws_rpc(
                                "athena",
                                &endpoint,
                                "AmazonAthena.StopQueryExecution",
                                &json!({ "QueryExecutionId": exec_id }),
                                "stopping query",
                            )
                            .await;
                        return Err(EngineError::plain(if is_over_limit {
                            describe_scan_limit(max_bytes_scanned.unwrap_or(0))
                        } else {
                            "Athena query did not finish in time.".to_string()
                        }));
                    }
                    if !self.poll_wait.is_zero() {
                        tokio::time::sleep(self.poll_wait).await;
                    }
                }
            }
        }

        let mut rows = Vec::new();
        let mut next_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        for page in 0..MAX_RESULT_PAGES {
            let mut req = json!({ "QueryExecutionId": exec_id, "MaxResults": 1000 });
            if let Some(tok) = &next_token {
                req["NextToken"] = json!(tok);
            }
            let res = self
                .aws_rpc(
                    "athena",
                    &endpoint,
                    "AmazonAthena.GetQueryResults",
                    &req,
                    operation,
                )
                .await?;
            if let Some(rs) = res.get("ResultSet") {
                rows.extend(read_athena_rows(rs, page == 0));
            }
            let tok = res
                .get("NextToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            match tok {
                Some(t) if seen_tokens.insert(t.clone()) => next_token = Some(t),
                _ => break,
            }
        }
        Ok(rows)
    }
}

#[async_trait]
impl CheckQueryRunner for AthenaApiClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        self.query_athena(sql, params, max_bytes_scanned, "running an Athena check")
            .await
    }
}

pub(super) async fn collect_athena(ctx: &CollectCtx<'_>) -> Result<TableHealthSnapshot, String> {
    let connection = read_athena_connection(ctx.connection_string)?;
    let glue_endpoint = format!("https://glue.{}.amazonaws.com/", connection.region);
    let athena_endpoint = format!("https://athena.{}.amazonaws.com/", connection.region);
    collect_athena_at(connection, glue_endpoint, athena_endpoint, ctx, POLL_WAIT).await
}

#[cfg(test)]
pub(super) async fn collect_athena_with_endpoints(
    connection_string: &str,
    glue_endpoint: &str,
    athena_endpoint: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let connection = read_athena_connection(connection_string)?;
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    collect_athena_at(
        connection,
        glue_endpoint.to_string(),
        athena_endpoint.to_string(),
        &ctx,
        Duration::ZERO,
    )
    .await
}

async fn collect_athena_at(
    connection: AthenaConnection,
    glue_endpoint: String,
    athena_endpoint: String,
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
    let default_db = connection.database.clone();
    let mut api = AthenaApiClient::new(
        connection,
        glue_endpoint,
        athena_endpoint,
        trusted_cas,
        policy,
        poll_wait,
    );
    #[cfg(test)]
    if poll_wait.is_zero() {
        api = api.without_sleep();
    }
    api.get_database().await?;
    let collected_at = Utc::now();
    let glue_tables = api.get_tables(work.max_tables).await?;
    let is_catalog_complete = glue_tables.len() < work.max_tables;
    let mut tables = Vec::new();
    let mut columns: Vec<ColumnRow> = Vec::new();
    let mut view_edges: Vec<CollectedLineageEdge> = Vec::new();

    for info in &glue_tables {
        let name = stringify_json(info.get("Name"), MAX_IDENTIFIER_LENGTH);
        let schema = stringify_json(info.get("DatabaseName"), MAX_IDENTIFIER_LENGTH);
        if name.is_empty() || schema.is_empty() {
            continue;
        }
        let kind = read_glue_kind(info.get("TableType"));
        let params = info.get("Parameters").and_then(Value::as_object);
        let is_iceberg = params
            .and_then(|p| p.get("table_type"))
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("ICEBERG"))
            || params
                .and_then(|p| p.get("metadata_location"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        let updated_at = info
            .get("UpdateTime")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            })
            .filter(|v| v.is_finite() && *v > 0.0);
        let holds_rows = kind == asset_kind::TABLE;
        tables.push(RawTable {
            schema: schema.clone(),
            name: name.clone(),
            kind: kind.to_string(),
            estimated_rows: holds_rows
                .then(|| {
                    params.and_then(|p| {
                        read_count_json(p.get("numRows").or_else(|| p.get("recordCount")))
                    })
                })
                .flatten(),
            size_in_bytes: holds_rows
                .then(|| params.and_then(|p| read_count_json(p.get("totalSize"))))
                .flatten(),
            write_count: None,
            seconds_since_change: if holds_rows && is_iceberg {
                updated_at.map(|ts| {
                    let diff = ((collected_at.timestamp_millis() as f64) / 1000.0 - ts).floor();
                    if diff > 0.0 {
                        diff as u64
                    } else {
                        0
                    }
                })
            } else {
                None
            },
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });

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
        for (idx, col_val) in storage_cols.iter().chain(partition_cols.iter()).enumerate() {
            if columns.len() >= work.max_columns {
                break;
            }
            let col_name = stringify_json(col_val.get("Name"), MAX_COLUMN_NAME_LEN);
            if col_name.is_empty() {
                continue;
            }
            let data_type =
                stringify_json(col_val.get("Type"), MAX_COLUMN_TYPE_LEN).to_ascii_lowercase();
            columns.push(ColumnRow {
                schema: schema.clone(),
                table: name.clone(),
                column: DatabaseAgentColumn {
                    name: col_name,
                    data_type,
                    is_nullable: true,
                    position: (idx + 1) as u64,
                },
            });
        }

        for (src_schema, src_table) in read_glue_view_sources(info, &default_db) {
            let is_cross_database = !src_schema.eq_ignore_ascii_case(&schema);
            if src_schema.eq_ignore_ascii_case(&schema) && src_table.eq_ignore_ascii_case(&name) {
                continue;
            }
            view_edges.push(CollectedLineageEdge {
                source: VIEW_DEFINITION_SOURCE.to_string(),
                upstream_database: is_cross_database.then(|| src_schema.clone()),
                upstream_schema: src_schema,
                upstream_table: src_table,
                downstream_schema: schema.clone(),
                downstream_table: name.clone(),
                seconds_since_seen: None,
                seen_by: None,
                column_mappings: Vec::new(),
            });
        }
    }

    let lineage = (work.query_history_lookback_in_seconds > 0).then(|| {
        view_edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
        LineageRead {
            edges: view_edges,
            is_view_lineage_complete: is_catalog_complete,
            warnings: Vec::new(),
        }
    });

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
        warnings: Vec::new(),
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "athena",
        connection_string,
        collected_at,
        catalog,
        lineage,
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::{
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    fn test_connection() -> AthenaConnection {
        AthenaConnection {
            region: "us-east-1".to_string(),
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: None,
            database: "lakehouse".to_string(),
            catalog: "AwsDataCatalog".to_string(),
            workgroup: "primary".to_string(),
            output_location: Some("s3://results-bucket/athena/".to_string()),
        }
    }

    #[tokio::test]
    async fn query_athena_quotes_parameters_and_reads_multiple_result_pages(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_sql: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let seen_sql_bg = Arc::clone(&seen_sql);
        let polls = Arc::new(AtomicUsize::new(0));
        let polls_bg = Arc::clone(&polls);

        let app = Router::new().route(
            "/",
            post(move |headers: HeaderMap, body_text: String| {
                let seen_sql = Arc::clone(&seen_sql_bg);
                let polls = Arc::clone(&polls_bg);
                async move {
                    let body: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    match target {
                        "AmazonAthena.StartQueryExecution" => {
                            assert!(body.get("ExecutionParameters").is_none());
                            if let Ok(mut guard) = seen_sql.lock() {
                                *guard = body
                                    .get("QueryString")
                                    .and_then(Value::as_str)
                                    .map(str::to_string);
                            }
                            Json(json!({ "QueryExecutionId": "qe-pages" }))
                        }
                        "AmazonAthena.GetQueryExecution" => {
                            let n = polls.fetch_add(1, Ordering::SeqCst);
                            let state = if n == 0 { "RUNNING" } else { "SUCCEEDED" };
                            Json(json!({ "QueryExecution": { "Status": { "State": state } } }))
                        }
                        "AmazonAthena.GetQueryResults" => {
                            if body.get("NextToken").is_none() {
                                Json(json!({
                                    "ResultSet": {
                                        "ResultSetMetadata": { "ColumnInfo": [{ "Name": "value" }] },
                                        "Rows": [
                                            { "Data": [{ "VarCharValue": "value" }] },
                                            { "Data": [{ "VarCharValue": "10" }] }
                                        ]
                                    },
                                    "NextToken": "tok-page-2"
                                }))
                            } else {
                                Json(json!({
                                    "ResultSet": {
                                        "ResultSetMetadata": { "ColumnInfo": [{ "Name": "value" }] },
                                        "Rows": [
                                            { "Data": [{ "VarCharValue": "20" }] }
                                        ]
                                    }
                                }))
                            }
                        }
                        other => Json(json!({ "unexpected": other })),
                    }
                }
            }),
        );

        let addr = serve(app).await?;
        let endpoint = format!("http://{addr}/");
        let mut client = AthenaApiClient::new(
            test_connection(),
            endpoint.clone(),
            endpoint,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();
        let rows = client
            .query_athena(
                "SELECT value FROM clicks WHERE author = ? AND extra = ?",
                &["O'Reilly".to_string()],
                None,
                "running test query",
            )
            .await
            .map_err(|e| format!("athena query failed: {e}"))?;

        assert_eq!(polls.load(Ordering::SeqCst), 2);
        let captured = seen_sql
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or("QueryString not captured")?;
        assert_eq!(
            captured,
            "SELECT value FROM clicks WHERE author = 'O''Reilly' AND extra = ?"
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("value").as_text().as_deref(), Some("10"));
        assert_eq!(rows[1].get("value").as_text().as_deref(), Some("20"));
        Ok(())
    }

    #[tokio::test]
    async fn query_athena_stops_on_scan_limit_deadline_and_reports_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let stops = Arc::new(AtomicUsize::new(0));
        let stops_bg = Arc::clone(&stops);
        let app = Router::new().route(
            "/",
            post(move |headers: HeaderMap, body_text: String| {
                let stops = Arc::clone(&stops_bg);
                async move {
                    let body: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    match target {
                        "AmazonAthena.StartQueryExecution" => {
                            let sql = body
                                .get("QueryString")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let id = if sql.contains("OVER_LIMIT") {
                                "qe-limit"
                            } else if sql.contains("TIMEOUT") {
                                "qe-timeout"
                            } else {
                                "qe-failed"
                            };
                            Json(json!({ "QueryExecutionId": id }))
                        }
                        "AmazonAthena.GetQueryExecution" => {
                            let id = body
                                .get("QueryExecutionId")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            match id {
                                "qe-limit" => Json(json!({
                                    "QueryExecution": {
                                        "Status": { "State": "RUNNING" },
                                        "Statistics": { "DataScannedInBytes": 6_000_000_000u64 }
                                    }
                                })),
                                "qe-timeout" => Json(json!({
                                    "QueryExecution": { "Status": { "State": "RUNNING" } }
                                })),
                                _ => Json(json!({
                                    "QueryExecution": {
                                        "Status": {
                                            "State": "FAILED",
                                            "StateChangeReason": "Table not found"
                                        }
                                    }
                                })),
                            }
                        }
                        "AmazonAthena.StopQueryExecution" => {
                            stops.fetch_add(1, Ordering::SeqCst);
                            Json(json!({}))
                        }
                        other => Json(json!({ "unexpected": other })),
                    }
                }
            }),
        );

        let addr = serve(app).await?;
        let endpoint = format!("http://{addr}/");
        let mut client = AthenaApiClient::new(
            test_connection(),
            endpoint.clone(),
            endpoint,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        );

        let limit_err = client
            .run_check_query("SELECT OVER_LIMIT", &[], Some(2 * 1024 * 1024 * 1024))
            .await
            .err()
            .ok_or("expected scan limit error")?;
        assert!(limit_err.message.contains("2 GB"));
        assert!(limit_err.busy.is_none());
        assert_eq!(stops.load(Ordering::SeqCst), 1);

        let failed_err = client
            .run_check_query("SELECT FAILED", &[], None)
            .await
            .err()
            .ok_or("expected failed query error")?;
        assert!(failed_err.message.contains("FAILED"));
        assert!(failed_err.message.contains("Table not found"));
        assert!(failed_err.busy.is_none());

        client.query_deadline = Duration::ZERO;
        let timeout_err = client
            .run_check_query("SELECT TIMEOUT", &[], None)
            .await
            .err()
            .ok_or("expected timeout error")?;
        assert!(timeout_err.message.contains("did not finish in time"));
        assert!(timeout_err.busy.is_none());
        assert_eq!(stops.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn aws_rpc_reports_http_errors_redirects_and_non_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/json-err",
                post(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "Message": "AccessDeniedException" })),
                    )
                }),
            )
            .route(
                "/plain-err",
                post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "throttled") }),
            )
            .route(
                "/redirect",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, "https://example.com")],
                    )
                        .into_response()
                }),
            )
            .route("/not-json", post(|| async { (StatusCode::OK, "plain") }));

        let addr = serve(app).await?;
        let base = format!("http://{addr}");
        let mut client = AthenaApiClient::new(
            test_connection(),
            base.clone(),
            base.clone(),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let err_json = client
            .aws_rpc("athena", &format!("{base}/json-err"), "T", &json!({}), "op")
            .await
            .err()
            .ok_or("expected 403")?;
        assert!(err_json.message.contains("HTTP 403"));
        assert!(err_json.message.contains("AccessDeniedException"));
        assert!(err_json.busy.is_none());

        let err_plain = client
            .aws_rpc("glue", &format!("{base}/plain-err"), "T", &json!({}), "op")
            .await
            .err()
            .ok_or("expected 503")?;
        assert!(err_plain.message.contains("HTTP 503"));
        assert!(err_plain.message.contains("throttled"));
        assert!(err_plain.busy.is_some());

        let err_redir = client
            .aws_rpc("athena", &format!("{base}/redirect"), "T", &json!({}), "op")
            .await
            .err()
            .ok_or("expected 307")?;
        assert!(err_redir.message.contains("redirect"));

        let err_non_json = client
            .aws_rpc("athena", &format!("{base}/not-json"), "T", &json!({}), "op")
            .await
            .err()
            .ok_or("expected non-json")?;
        assert!(err_non_json.message.contains("non-JSON"));
        Ok(())
    }

    #[tokio::test]
    async fn retries_aws_throttling_and_503_preserving_client_request_token_and_resigning(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let glue_hits = Arc::new(AtomicUsize::new(0));
        let glue_hits_bg = Arc::clone(&glue_hits);
        let seen_tokens: Arc<std::sync::Mutex<Vec<(String, String)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_tokens_bg = Arc::clone(&seen_tokens);
        let denied_hits = Arc::new(AtomicUsize::new(0));
        let denied_hits_bg = Arc::clone(&denied_hits);

        let app = Router::new().route(
            "/",
            post(move |headers: HeaderMap, body_text: String| {
                let glue_hits = Arc::clone(&glue_hits_bg);
                let seen_tokens = Arc::clone(&seen_tokens_bg);
                let denied_hits = Arc::clone(&denied_hits_bg);
                async move {
                    let body: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    match target {
                        "AWSGlue.GetDatabase" => {
                            if glue_hits.fetch_add(1, Ordering::SeqCst) == 0 {
                                (
                                    StatusCode::BAD_REQUEST,
                                    [("x-amz-retry-after", "100")],
                                    Json(json!({
                                        "__type": "ThrottlingException",
                                        "Message": "Rate exceeded"
                                    })),
                                )
                                    .into_response()
                            } else {
                                Json(json!({ "Database": { "Name": "analytics" } })).into_response()
                            }
                        }
                        "AmazonAthena.StartQueryExecution" => {
                            let sql = body
                                .get("QueryString")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if sql.contains("DENIED") {
                                denied_hits.fetch_add(1, Ordering::SeqCst);
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({
                                        "__type": "AccessDeniedException",
                                        "Message": "Access denied"
                                    })),
                                )
                                    .into_response();
                            }
                            let tok = body
                                .get("ClientRequestToken")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let attempt = {
                                let mut guard = seen_tokens.lock().ok();
                                if let Some(ref mut list) = guard {
                                    list.push((tok, auth));
                                    list.len()
                                } else {
                                    1
                                }
                            };
                            match attempt {
                                1 => (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({
                                        "__type": "ServiceUnavailableException",
                                        "Message": "temporarily unavailable"
                                    })),
                                )
                                    .into_response(),
                                2 => (
                                    StatusCode::TOO_MANY_REQUESTS,
                                    Json(json!({
                                        "__type": "TooManyRequestsException",
                                        "Message": "too many requests"
                                    })),
                                )
                                    .into_response(),
                                _ => {
                                    Json(json!({ "QueryExecutionId": "qe-retry" })).into_response()
                                }
                            }
                        }
                        "AmazonAthena.GetQueryExecution" => Json(json!({
                            "QueryExecution": { "Status": { "State": "SUCCEEDED" } }
                        }))
                        .into_response(),
                        "AmazonAthena.GetQueryResults" => Json(json!({
                            "ResultSet": {
                                "ResultSetMetadata": {
                                    "ColumnInfo": [{ "Name": "v", "Type": "bigint" }]
                                },
                                "Rows": [
                                    { "Data": [{ "VarCharValue": "v" }] },
                                    { "Data": [{ "VarCharValue": "7" }] }
                                ]
                            }
                        }))
                        .into_response(),
                        other => Json(json!({ "unexpected": other })).into_response(),
                    }
                }
            }),
        );

        let addr = serve(app).await?;
        let endpoint = format!("http://{addr}/");
        let mut client = AthenaApiClient::new(
            test_connection(),
            endpoint.clone(),
            endpoint,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        client
            .get_database()
            .await
            .map_err(|e| format!("expected Glue throttle retry to succeed: {e}"))?;
        assert_eq!(glue_hits.load(Ordering::SeqCst), 2);

        let rows = client
            .query_athena("SELECT 7", &[], None, "retry athena")
            .await
            .map_err(|e| format!("expected Athena retry to succeed: {e}"))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("v").as_text().as_deref(), Some("7"));

        let recorded = seen_tokens.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(recorded.len(), 3, "expected 3 tries (503, 429, 200)");
        assert!(!recorded[0].0.is_empty());
        assert_eq!(recorded[0].0, recorded[1].0);
        assert_eq!(recorded[0].0, recorded[2].0);
        assert!(recorded
            .iter()
            .all(|(_, auth)| auth.starts_with("AWS4-HMAC-SHA256")));

        // 400 AccessDeniedException must NOT be retried.
        let err = client
            .query_athena("SELECT DENIED", &[], None, "denied athena")
            .await
            .err()
            .ok_or("expected AccessDeniedException error")?;
        assert!(err.message.contains("HTTP 400"));
        assert!(err.busy.is_none());
        assert_eq!(denied_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn athena_check_restarts_once_on_retryable_failure_but_not_timeout_error_type(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_tokens: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let tokens_clone = Arc::clone(&seen_tokens);
        let timeout_hits = Arc::new(AtomicUsize::new(0));
        let timeout_clone = Arc::clone(&timeout_hits);
        let app = Router::new().route(
            "/",
            post(move |headers: axum::http::HeaderMap, body_str: String| {
                let seen_tokens = Arc::clone(&tokens_clone);
                let timeout_hits = Arc::clone(&timeout_clone);
                async move {
                    let body: Value = serde_json::from_str(&body_str).unwrap_or_default();
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    match target {
                        "AmazonAthena.StartQueryExecution" => {
                            let sql = body
                                .get("QueryString")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if sql.contains("TIMEOUT_206") {
                                timeout_hits.fetch_add(1, Ordering::SeqCst);
                                return Json(json!({ "QueryExecutionId": "exec-timeout-206" }));
                            }
                            let tok = body
                                .get("ClientRequestToken")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let n = if let Ok(mut guard) = seen_tokens.lock() {
                                guard.push(tok);
                                guard.len()
                            } else {
                                0
                            };
                            Json(json!({ "QueryExecutionId": format!("exec-{n}") }))
                        }
                        "AmazonAthena.GetQueryExecution" => {
                            let id = body
                                .get("QueryExecutionId")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            match id {
                                "exec-1" => Json(json!({
                                    "QueryExecution": {
                                        "Status": {
                                            "State": "FAILED",
                                            "StateChangeReason": "Transient internal error",
                                            "AthenaError": { "Retryable": true, "ErrorType": 100 }
                                        }
                                    }
                                })),
                                "exec-timeout-206" => Json(json!({
                                    "QueryExecution": {
                                        "Status": {
                                            "State": "FAILED",
                                            "StateChangeReason": "Query timed out",
                                            "AthenaError": { "Retryable": true, "ErrorType": 206 }
                                        }
                                    }
                                })),
                                _ => Json(json!({
                                    "QueryExecution": { "Status": { "State": "SUCCEEDED" } }
                                })),
                            }
                        }
                        "AmazonAthena.GetQueryResults" => Json(json!({
                            "ResultSet": {
                                "ResultSetMetadata": { "ColumnInfo": [{ "Name": "value" }] },
                                "Rows": [
                                    { "Data": [{ "VarCharValue": "value" }] },
                                    { "Data": [{ "VarCharValue": "11" }] }
                                ]
                            }
                        })),
                        _ => Json(json!({})),
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let base = format!("http://{addr}");
        let mut client = AthenaApiClient::new(
            test_connection(),
            base.clone(),
            base,
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let mk = |id: &str, sql: &str| PlannedDataCheck {
            check_id: id.to_string(),
            check_type: "null_rate".to_string(),
            is_segmented: false,
            sql: sql.to_string(),
            params: Vec::new(),
            sample: None,
            limits: None,
        };
        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-ath".to_string(),
            engine: Some("athena".to_string()),
            probe_connection_variable: "ATH_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![
                mk("chk-retryable", "SELECT 11 AS value"),
                mk("chk-timeout-206", "SELECT TIMEOUT_206"),
            ],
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
        assert_eq!(checks.len(), 2);

        assert_eq!(checks[0].error, None);
        assert_eq!(checks[0].values[0].value, 11.0);
        assert!(
            checks[0]
                .restarted_after
                .as_deref()
                .is_some_and(|note| note.contains("Transient internal error")),
            "expected restarted_after note, got {:?}",
            checks[0].restarted_after
        );
        let recorded = seen_tokens.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(recorded.len(), 2);
        assert_ne!(
            recorded[0], recorded[1],
            "restarted Athena check must use a fresh ClientRequestToken"
        );

        // Athena ErrorType 206 ("Query timed out") is excluded even when Retryable=true.
        assert!(checks[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Query timed out") && !e.contains("started again")));
        assert_eq!(checks[1].restarted_after, None);
        assert_eq!(timeout_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
