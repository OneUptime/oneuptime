//! Amazon Athena & AWS Glue Data Catalog table-health collector signed with AWS SigV4
//! (`AthenaApi.ts` and `AthenaCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness, read_count_json, stringify_json, CheckQueryRunner, CollectCtx,
    GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use http::Method;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::{sign_aws_request, AwsSignInput, SsrfPolicy};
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

fn read_glue_kind(table_type: Option<&Value>) -> &'static str {
    if table_type
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("VIRTUAL_VIEW"))
    {
        asset_kind::VIEW
    } else {
        asset_kind::TABLE
    }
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
    http: GuardedHttpClient,
    poll_wait: Duration,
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
        Self {
            connection,
            glue_endpoint,
            athena_endpoint,
            http: GuardedHttpClient::new(trusted_cas, policy, REQUEST_TIMEOUT),
            poll_wait,
        }
    }

    async fn aws_rpc(
        &self,
        service: &str,
        endpoint: &str,
        target: &str,
        body: &Value,
        operation: &str,
    ) -> Result<Map<String, Value>, String> {
        let parsed = Url::parse(endpoint).map_err(|e| format!("Invalid AWS endpoint: {e}"))?;
        let host = match parsed.port() {
            Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };
        let payload_bytes = body.to_string().into_bytes();
        let extra = vec![
            ("Content-Type", "application/x-amz-json-1.1"),
            ("X-Amz-Target", target),
        ];
        let signed = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: parsed.path(),
            query: &[],
            region: &self.connection.region,
            service,
            access_key_id: &self.connection.access_key_id,
            secret_access_key: &self.connection.secret_access_key,
            session_token: self.connection.session_token.as_deref(),
            headers: &extra,
            body: &payload_bytes,
            now: Utc::now(),
        });
        let mut headers: Vec<(String, String)> = signed
            .into_iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
            .collect();
        headers.push(("Accept".to_string(), "application/json".to_string()));

        let resp = self
            .http
            .send(Method::POST, endpoint, &headers, Some(payload_bytes), None)
            .await
            .map_err(|e| format!("AWS {service} could not be reached while {operation}: {e}"))?;
        if (300..400).contains(&resp.status) {
            return Err(format!(
                "AWS {service} returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            ));
        }
        let parsed_body = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let msg = parsed_body
                .as_ref()
                .and_then(|o| o.get("Message").or_else(|| o.get("message")))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            return Err(format!(
                "AWS {service} returned HTTP {} while {operation}: {msg}",
                resp.status
            ));
        }
        parsed_body.ok_or_else(|| {
            format!(
                "AWS {service} returned non-JSON body (HTTP {}) while {operation}.",
                resp.status
            )
        })
    }

    async fn get_database(&self) -> Result<(), String> {
        self.aws_rpc(
            "glue",
            &self.glue_endpoint,
            "AWSGlue.GetDatabase",
            &json!({ "Name": self.connection.database }),
            "checking Glue database",
        )
        .await
        .map(|_| ())
    }

    async fn get_tables(&self, max_tables: usize) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let mut next_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        for _ in 0..MAX_TABLE_PAGES {
            let mut req = json!({
                "DatabaseName": self.connection.database,
                "MaxResults": 100
            });
            if let Some(tok) = &next_token {
                req["NextToken"] = json!(tok);
            }
            let body = self
                .aws_rpc(
                    "glue",
                    &self.glue_endpoint,
                    "AWSGlue.GetTables",
                    &req,
                    "listing Glue tables",
                )
                .await?;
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
        &self,
        sql: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Row>, String> {
        let mut start_req = json!({
            "QueryString": sql,
            "ClientRequestToken": Uuid::new_v4().to_string(),
            "QueryExecutionContext": {
                "Database": self.connection.database,
                "Catalog": self.connection.catalog,
            },
            "WorkGroup": self.connection.workgroup,
        });
        if !params.is_empty() {
            start_req["ExecutionParameters"] = json!(params);
        }
        if let Some(loc) = &self.connection.output_location {
            start_req["ResultConfiguration"] = json!({ "OutputLocation": loc });
        }
        let started_body = self
            .aws_rpc(
                "athena",
                &self.athena_endpoint,
                "AmazonAthena.StartQueryExecution",
                &start_req,
                operation,
            )
            .await?;
        let exec_id = started_body
            .get("QueryExecutionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Athena StartQueryExecution returned no QueryExecutionId.".to_string())?
            .to_string();

        let started_at = Instant::now();
        loop {
            let status_body = self
                .aws_rpc(
                    "athena",
                    &self.athena_endpoint,
                    "AmazonAthena.GetQueryExecution",
                    &json!({ "QueryExecutionId": exec_id }),
                    operation,
                )
                .await?;
            let state = status_body
                .get("QueryExecution")
                .and_then(|q| q.get("Status"))
                .and_then(|s| s.get("State"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            match state {
                "SUCCEEDED" => break,
                "FAILED" | "CANCELLED" => {
                    let reason = status_body
                        .get("QueryExecution")
                        .and_then(|q| q.get("Status"))
                        .and_then(|s| s.get("StateChangeReason"))
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    return Err(format!("Athena query {state}: {reason}"));
                }
                _ => {
                    if started_at.elapsed() > ATHENA_QUERY_DEADLINE {
                        let _ = self
                            .aws_rpc(
                                "athena",
                                &self.athena_endpoint,
                                "AmazonAthena.StopQueryExecution",
                                &json!({ "QueryExecutionId": exec_id }),
                                "stopping timed-out query",
                            )
                            .await;
                        return Err("Athena query did not finish in time.".to_string());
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
                    &self.athena_endpoint,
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
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, String> {
        self.query_athena(sql, params, "running an Athena check")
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
    let mut api = AthenaApiClient::new(
        connection,
        glue_endpoint,
        athena_endpoint,
        trusted_cas,
        policy,
        poll_wait,
    );
    api.get_database().await?;
    let collected_at = Utc::now();
    let glue_tables = api.get_tables(work.max_tables).await?;
    let mut tables = Vec::new();
    let mut columns: Vec<ColumnRow> = Vec::new();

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
    }

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut api).await;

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
        lineage: None,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
