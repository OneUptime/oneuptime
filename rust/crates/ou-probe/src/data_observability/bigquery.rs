//! Google BigQuery REST API v2 table-health collector with Service Account RS256 OAuth2
//! (`BigQueryApi.ts` and `BigQueryCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness_with_restarts, json_map_to_row, stringify_json, CheckQueryRunner,
    CollectCtx, GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::Method;
use ou_data_source_reader::http::{
    busy_of_exchange, classify_bigquery_answer, read_error_code, read_google_error,
    DataCheckRestarts, DataSourceBusy, DataSourceHttpRetry, EngineError, BIGQUERY_BUSY_JOB_REASONS,
};
use ou_data_source_reader::spend::{read_spend_row, WrittenTableRef};
use ou_data_source_reader::sql_tables::{
    read_sql_tables_for_dialect, BiTableDefaults, SqlTableDialect,
};
use ou_data_source_reader::warehouse::{build_bigquery_lineage_query, build_bigquery_spend_query};
use ou_http_kit::SsrfPolicy;
use ou_security_connectors::transport::{HttpBody, HttpRequest};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use std::sync::Arc;
use uuid::Uuid;

const BIGQUERY_API_ORIGIN: &str = "https://bigquery.googleapis.com";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const BIGQUERY_READ_SCOPE: &str = "https://www.googleapis.com/auth/bigquery.readonly";
const QUERY_WAIT_MS: u64 = 30_000;
const QUERY_MAX_ROWS: usize = 10_000;
const MAX_CALLS: usize = 30;

/// Parsed Google BigQuery JSON connection (`BigQueryConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct BigQueryConnection {
    /// GCP project ID.
    pub project_id: String,
    /// BigQuery dataset ID.
    pub dataset: String,
    /// Optional BigQuery location (e.g. `US`, `EU`, `us-central1`).
    pub location: Option<String>,
    /// Raw Google Service Account JSON containing `client_email` and `private_key`.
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

fn is_valid_gcp_project_id(id: &str) -> bool {
    (6..=30).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id.as_bytes()[id.len() - 1].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_dataset(dataset: &str) -> bool {
    !dataset.is_empty()
        && dataset.len() <= 1024
        && dataset
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parses a BigQuery JSON connection string (`readBigQueryConnection`).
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

struct ServiceAccountKey {
    client_email: String,
    private_key_pem: String,
    token_uri: String,
}

fn parse_service_account(json_text: &str) -> Result<ServiceAccountKey, String> {
    let parsed: Value = serde_json::from_str(json_text.trim())
        .map_err(|_| "BigQuery serviceAccountJson is not valid JSON.".to_string())?;
    let email = parsed
        .get("client_email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "BigQuery serviceAccountJson is missing client_email.".to_string())?
        .to_string();
    let private_key_pem = parsed
        .get("private_key")
        .and_then(Value::as_str)
        .filter(|s| s.contains("-----BEGIN "))
        .ok_or_else(|| "BigQuery serviceAccountJson is missing private_key PEM.".to_string())?
        .to_string();
    Ok(ServiceAccountKey {
        client_email: email,
        private_key_pem,
        token_uri: GOOGLE_TOKEN_URL.to_string(),
    })
}

fn sign_google_jwt(
    account: &ServiceAccountKey,
    audience: &str,
    now: DateTime<Utc>,
) -> Result<String, String> {
    let der = PrivateKeyDer::from_pem_slice(account.private_key_pem.as_bytes()).map_err(|_| {
        "BigQuery service account private_key PEM could not be decoded.".to_string()
    })?;
    let key_pair = match der {
        PrivateKeyDer::Pkcs8(pkcs8) => RsaKeyPair::from_pkcs8(pkcs8.secret_pkcs8_der()),
        PrivateKeyDer::Pkcs1(pkcs1) => RsaKeyPair::from_der(pkcs1.secret_pkcs1_der()),
        _ => return Err("BigQuery service account private_key must be an RSA key.".to_string()),
    }
    .map_err(|_| "BigQuery service account RSA private key is invalid.".to_string())?;

    let iat = now.timestamp();
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "RS256", "typ": "JWT" }).to_string());
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": account.client_email,
            "scope": BIGQUERY_READ_SCOPE,
            "aud": audience,
            "iat": iat,
            "exp": iat + 3600,
        })
        .to_string(),
    );
    let signing_input = format!("{header}.{claims}");
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(|_| "Failed to sign BigQuery OAuth2 JWT assertion.".to_string())?;
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
}

fn read_bigquery_rows(
    body: &Map<String, Value>,
    schema: Option<&Map<String, Value>>,
) -> Vec<Map<String, Value>> {
    let fields: Vec<String> = schema
        .and_then(|s| s.get("fields"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|f| {
                    f.get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.trim().to_ascii_lowercase())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let Some(raw_rows) = body.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(raw_rows.len());
    for row_val in raw_rows {
        let Some(cells) = row_val.get("f").and_then(Value::as_array) else {
            continue;
        };
        let mut map = Map::new();
        for (idx, name) in fields.iter().enumerate() {
            let cell = cells
                .get(idx)
                .and_then(|c| c.get("v"))
                .cloned()
                .unwrap_or(Value::Null);
            map.insert(name.clone(), cell);
        }
        out.push(map);
    }
    out
}

fn read_bigquery_kind(ty: Option<&Value>) -> Option<&'static str> {
    match stringify_json(ty, 10).as_str() {
        "1" => Some(asset_kind::TABLE),
        "2" => Some(asset_kind::VIEW),
        _ => None,
    }
}

struct BigQueryApiClient {
    connection: BigQueryConnection,
    account: ServiceAccountKey,
    api_origin: String,
    token_url: String,
    retry: DataSourceHttpRetry,
    request_timeout: Duration,
    token: Option<(String, i64)>,
}

impl BigQueryApiClient {
    fn new(
        connection: BigQueryConnection,
        api_origin: String,
        token_url: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
    ) -> Result<Self, String> {
        let account = parse_service_account(&connection.service_account_json)?;
        let request_timeout = Duration::from_millis(QUERY_WAIT_MS + 15_000);
        let transport = Arc::new(GuardedHttpClient::new(trusted_cas, policy, request_timeout));
        Ok(Self {
            connection,
            account,
            api_origin: api_origin.trim_end_matches('/').to_string(),
            token_url,
            retry: DataSourceHttpRetry::new(transport, classify_bigquery_answer, "BigQuery"),
            request_timeout,
            token: None,
        })
    }

    #[cfg(test)]
    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    async fn access_token(&mut self) -> Result<String, EngineError> {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        if let Some((tok, exp_ms)) = &self.token {
            if *exp_ms - 60_000 > now_ms {
                return Ok(tok.clone());
            }
        }
        let assertion = sign_google_jwt(&self.account, &self.account.token_uri, now)
            .map_err(EngineError::plain)?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &assertion)
            .finish();
        let token_url = self.token_url.clone();
        let timeout = self.request_timeout;
        let exchange = self
            .retry
            .exchange(true, true, move |_attempt| {
                let token_url = token_url.clone();
                let form = form.clone();
                async move {
                    let mut req = HttpRequest::new(Method::POST, token_url, timeout)
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .header("Accept", "application/json");
                    req.body = Some(HttpBody::Text(form));
                    Ok(req)
                }
            })
            .await
            .map_err(|e| {
                EngineError::network(format!(
                    "Google BigQuery OAuth2 sign-in failed: {}",
                    e.message
                ))
            })?;
        let resp = &exchange.response;
        if resp.status >= 400 {
            let message = format!(
                "Google BigQuery OAuth2 sign-in returned HTTP {}: {}",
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
            .map_err(|_| EngineError::plain("Google OAuth2 did not return valid JSON."))?;
        let token = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| EngineError::plain("Google OAuth2 response contained no access_token."))?
            .to_string();
        let lifetime = parsed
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
        body: Option<&Value>,
        operation: &str,
    ) -> Result<Map<String, Value>, EngineError> {
        let token = self.access_token().await?;
        let url_owned = url.to_string();
        let payload = body.map(Value::to_string);
        let timeout = self.request_timeout;
        let exchange = self
            .retry
            .exchange(true, true, move |_attempt| {
                let method = method.clone();
                let url = url_owned.clone();
                let token = token.clone();
                let payload = payload.clone();
                async move {
                    let mut req = HttpRequest::new(method, url, timeout)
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
                    "BigQuery could not be reached while {operation}: {}",
                    e.message
                ))
            })?;
        let resp = &exchange.response;
        if (300..400).contains(&resp.status) {
            return Err(EngineError::plain(format!(
                "BigQuery returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            )));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let (reason, status_name, google_msg) = read_google_error(resp);
            let raw_code = if !reason.is_empty() {
                reason.as_str()
            } else {
                status_name.as_str()
            };
            let error_code = read_error_code(Some(&Value::String(raw_code.to_string())));
            let msg = if !google_msg.is_empty() {
                google_msg
            } else {
                parsed
                    .as_ref()
                    .and_then(|o| o.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or(&resp.body_text)
                    .to_string()
            };
            let message = format!(
                "BigQuery returned HTTP {} while {operation}: {msg}",
                resp.status
            );
            let busy =
                busy_of_exchange(&exchange, error_code.clone(), Utc::now().timestamp_millis())
                    .or_else(|| {
                        BIGQUERY_BUSY_JOB_REASONS
                            .contains(&reason.as_str())
                            .then_some(DataSourceBusy {
                                code: error_code,
                                wait_in_ms: None,
                            })
                    });
            return Err(match busy {
                Some(busy) => EngineError::busy(message, busy),
                None => EngineError::plain(message),
            });
        }
        let status = resp.status;
        parsed.ok_or_else(|| {
            EngineError::plain(format!(
                "BigQuery returned non-JSON body (HTTP {status}) while {operation}."
            ))
        })
    }

    async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        maximum_bytes_billed: Option<u64>,
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let encoded_project: String =
            url::form_urlencoded::byte_serialize(self.connection.project_id.as_bytes()).collect();
        let base = format!(
            "{}/bigquery/v2/projects/{encoded_project}/queries",
            self.api_origin
        );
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
        if let Some(loc) = &self.connection.location {
            payload.insert("location".to_string(), json!(loc));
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
            .request(
                Method::POST,
                &base,
                Some(&Value::Object(payload)),
                operation,
            )
            .await?;
        let job_ref = answer.get("jobReference").and_then(Value::as_object);
        let job_id = job_ref
            .and_then(|j| j.get("jobId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let encoded_job_id: String =
            url::form_urlencoded::byte_serialize(job_id.as_bytes()).collect();
        let location = job_ref
            .and_then(|j| j.get("location"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();

        let mut rows = Vec::new();
        let mut schema: Option<Map<String, Value>> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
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
                if page_token.is_empty() || !seen_tokens.insert(page_token.clone()) {
                    return Ok(rows);
                }
                let qs = url::form_urlencoded::Serializer::new(String::new())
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
            let qs = url::form_urlencoded::Serializer::new(String::new())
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

#[async_trait]
impl CheckQueryRunner for BigQueryApiClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self
            .query(sql, params, max_bytes_scanned, "running a check")
            .await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }
}

pub(super) async fn collect_bigquery(ctx: &CollectCtx<'_>) -> Result<TableHealthSnapshot, String> {
    let connection = read_bigquery_connection(ctx.connection_string)?;
    collect_bigquery_at(
        connection,
        BIGQUERY_API_ORIGIN.to_string(),
        GOOGLE_TOKEN_URL.to_string(),
        ctx,
    )
    .await
}

#[cfg(test)]
pub(super) async fn collect_bigquery_with_endpoints(
    connection_string: &str,
    api_origin: &str,
    token_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let connection = read_bigquery_connection(connection_string)?;
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    collect_bigquery_at(
        connection,
        api_origin.to_string(),
        token_url.to_string(),
        &ctx,
    )
    .await
}

async fn collect_bigquery_at(
    connection: BigQueryConnection,
    api_origin: String,
    token_url: String,
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let CollectCtx {
        connection_string,
        work,
        secrets,
        trusted_cas,
        policy,
    } = *ctx;
    let ds_ref = format!("`{}`.`{}`", connection.project_id, connection.dataset);
    let dataset = connection.dataset.clone();
    let conn_copy = connection.clone();
    let mut api = BigQueryApiClient::new(connection, api_origin, token_url, trusted_cas, policy)?;
    #[cfg(test)]
    {
        api = api.without_sleep();
    }
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let mut tables = Vec::new();

    for row_map in api
        .query(
            &format!(
                "SELECT table_id, type, row_count, size_bytes,
                   TIMESTAMP_DIFF(CURRENT_TIMESTAMP(), TIMESTAMP_MILLIS(last_modified_time), SECOND) AS seconds_since_change
                 FROM {ds_ref}.__TABLES__
                 ORDER BY table_id
                 LIMIT {}",
                work.max_tables
            ),
            &[],
            None,
            "listing tables (__TABLES__)",
        )
        .await
        .map_err(EngineError::into_message)?
    {
        let Some(kind) = read_bigquery_kind(row_map.get("type")) else {
            continue;
        };
        let row = json_map_to_row(&row_map);
        let name = utf16_prefix(&row.get("table_id").as_text().unwrap_or_default(), MAX_IDENTIFIER_LENGTH).to_string();
        if name.is_empty() {
            continue;
        }
        let is_table = kind == asset_kind::TABLE;
        tables.push(RawTable {
            schema: dataset.clone(),
            name,
            kind: kind.to_string(),
            estimated_rows: is_table.then(|| read_count(row.get("row_count"))).flatten(),
            size_in_bytes: is_table.then(|| read_count(row.get("size_bytes"))).flatten(),
            write_count: None,
            seconds_since_change: is_table
                .then(|| read_count(row.get("seconds_since_change")))
                .flatten(),
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });
    }

    let mut columns: Vec<ColumnRow> = Vec::new();
    match api
        .query(
            &format!(
                "SELECT table_name, column_name, data_type, is_nullable, ordinal_position
                 FROM {ds_ref}.INFORMATION_SCHEMA.COLUMNS
                 ORDER BY table_name, ordinal_position
                 LIMIT {}",
                work.max_columns
            ),
            &[],
            None,
            "reading columns (INFORMATION_SCHEMA.COLUMNS)",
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
        Err(err) => warnings.push(format!(
            "Columns were left out (INFORMATION_SCHEMA.COLUMNS could not be read): {}",
            utf16_prefix(&err.message, 200)
        )),
    }

    let has_views = tables.iter().any(|t| t.kind == asset_kind::VIEW);
    let (lineage, spend) = if work.query_history_lookback_in_seconds > 0 {
        let lineage = read_bigquery_lineage(
            &mut api,
            &conn_copy,
            &ds_ref,
            has_views,
            work.query_history_lookback_in_seconds,
        )
        .await;
        let spend = read_bigquery_spend(&mut api, &conn_copy).await;
        (Some(lineage), Some(spend))
    } else {
        (None, None)
    };

    #[cfg(test)]
    let restarts = DataCheckRestarts::new().without_sleep();
    #[cfg(not(test))]
    let restarts = DataCheckRestarts::new();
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
        engine: "bigquery",
        connection_string,
        collected_at,
        catalog,
        lineage,
        spend,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

fn read_bigquery_view_lineage(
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
        for table_ref in read_sql_tables_for_dialect(
            &definition,
            &BiTableDefaults::default(),
            SqlTableDialect::BigQuery,
        ) {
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
            if let Some(edge) = read_lineage_rows(&[json_map_to_row(&m)], VIEW_DEFINITION_SOURCE)
                .into_iter()
                .next()
            {
                edges.push(edge);
            }
        }
    }
    edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
    edges
}

async fn read_bigquery_lineage(
    api: &mut BigQueryApiClient,
    connection: &BigQueryConnection,
    ds_ref: &str,
    has_views: bool,
    lookback: u64,
) -> LineageRead {
    let mut edges = Vec::new();
    let mut warnings = Vec::new();
    let mut is_view_lineage_complete = false;

    if !has_views {
        is_view_lineage_complete = true;
    } else {
        match api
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
                edges.extend(read_bigquery_view_lineage(&view_rows, connection));
                is_view_lineage_complete = count < MAX_LINEAGE_EDGES_PER_COLLECTION;
            }
            Err(error) => {
                warnings.push(format!(
                    "The lineage of views was left out (INFORMATION_SCHEMA.VIEWS could not be read): {}",
                    utf16_prefix(&error.message, 200)
                ));
            }
        }
    }

    if let Some((stmt, params)) = build_bigquery_lineage_query(
        &connection.project_id,
        &connection.dataset,
        connection.location.as_deref(),
        lookback,
        MAX_LINEAGE_EDGES_PER_COLLECTION,
    ) {
        match api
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
                edges.extend(read_lineage_rows(&agent_rows, QUERY_HISTORY_SOURCE));
            }
            Err(error) => {
                warnings.push(format!(
                    "Lineage from query history was left out (INFORMATION_SCHEMA.JOBS needs the BigQuery Resource Viewer role): {}",
                    utf16_prefix(&error.message, 200)
                ));
            }
        }
    }

    edges.truncate(MAX_LINEAGE_EDGES_PER_COLLECTION);
    LineageRead {
        edges,
        is_view_lineage_complete,
        warnings,
    }
}

async fn read_bigquery_spend(
    api: &mut BigQueryApiClient,
    connection: &BigQueryConnection,
) -> SpendRead {
    let Some((stmt, params)) = build_bigquery_spend_query(
        &connection.project_id,
        &connection.dataset,
        connection.location.as_deref(),
    ) else {
        return SpendRead::default();
    };
    match api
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
                            schema: connection.dataset.clone(),
                            table,
                        }]
                    };
                    read_spend_row(row_map, written)
                })
                .collect();
            SpendRead {
                jobs,
                warnings: Vec::new(),
                is_read: true,
            }
        }
        Err(error) => SpendRead {
            jobs: Vec::new(),
            warnings: vec![format!(
                "Warehouse spend was left out (INFORMATION_SCHEMA.JOBS needs the BigQuery Resource Viewer role): {}",
                utf16_prefix(&error.message, 200)
            )],
            is_read: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use aws_lc_rs::encoding::AsDer as _;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::RsaKeyPair;
    use axum::{
        extract::{Path, Query},
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use base64::engine::general_purpose::STANDARD as B64_STANDARD;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn test_connection() -> Result<BigQueryConnection, Box<dyn std::error::Error>> {
        let key_pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
        let pkcs8 = key_pair.as_der().map_err(|_| "pkcs8 encode failed")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            B64_STANDARD.encode(pkcs8.as_ref())
        );
        let sa_json = json!({
            "client_email": "ou-reader@my-gcp-project.iam.gserviceaccount.com",
            "private_key": pem
        })
        .to_string();
        Ok(BigQueryConnection {
            project_id: "my-gcp-project".to_string(),
            dataset: "warehouse".to_string(),
            location: Some("US".to_string()),
            service_account_json: sa_json,
        })
    }

    #[tokio::test]
    async fn request_reports_http_errors_redirects_and_non_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/token",
                post(|| async { Json(json!({ "access_token": "tok", "expires_in": 3600 })) }),
            )
            .route(
                "/json-err",
                get(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "error": { "message": "Access Denied" } })),
                    )
                }),
            )
            .route(
                "/plain-err",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "backend boom") }),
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
            .route("/not-json", get(|| async { (StatusCode::OK, "not json") }));

        let addr = serve(app).await?;
        let origin = format!("http://{addr}");
        let mut client = BigQueryApiClient::new(
            test_connection()?,
            origin.clone(),
            format!("{origin}/token"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .map_err(|e| format!("init failed: {e}"))?
        .without_sleep();

        let err_json = client
            .request(Method::GET, &format!("{origin}/json-err"), None, "querying")
            .await
            .err()
            .ok_or("expected 403")?;
        assert!(err_json.message.contains("HTTP 403"));
        assert!(err_json.message.contains("Access Denied"));
        assert!(err_json.busy.is_none());

        let err_plain = client
            .request(
                Method::GET,
                &format!("{origin}/plain-err"),
                None,
                "querying",
            )
            .await
            .err()
            .ok_or("expected 500")?;
        assert!(err_plain.message.contains("HTTP 500"));
        assert!(err_plain.message.contains("backend boom"));
        assert!(err_plain.busy.is_some());

        let err_redir = client
            .request(Method::GET, &format!("{origin}/redirect"), None, "querying")
            .await
            .err()
            .ok_or("expected 302")?;
        assert!(err_redir.message.contains("redirect"));

        let err_non_json = client
            .request(Method::GET, &format!("{origin}/not-json"), None, "querying")
            .await
            .err()
            .ok_or("expected non-json")?;
        assert!(err_non_json.message.contains("non-JSON"));
        Ok(())
    }

    #[tokio::test]
    async fn query_sends_positional_params_max_bytes_and_follows_page_tokens(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page_hits = Arc::new(AtomicUsize::new(0));
        let page_hits_bg = Arc::clone(&page_hits);
        let app = Router::new()
            .route(
                "/token",
                post(|| async { Json(json!({ "access_token": "tok", "expires_in": 3600 })) }),
            )
            .route(
                "/bigquery/v2/projects/{project}/queries",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body.get("parameterMode"), Some(&json!("POSITIONAL")));
                    assert_eq!(body.get("maximumBytesBilled"), Some(&json!("1048576")));
                    assert_eq!(body.get("location"), Some(&json!("US")));
                    assert_eq!(
                        body.get("queryParameters")
                            .and_then(Value::as_array)
                            .map(Vec::len),
                        Some(2)
                    );
                    Json(json!({
                        "jobComplete": true,
                        "jobReference": { "jobId": "job-paged", "location": "US" },
                        "schema": { "fields": [{ "name": "k" }] },
                        "rows": [{ "f": [{ "v": "first" }] }],
                        "pageToken": "tok-2"
                    }))
                }),
            )
            .route(
                "/bigquery/v2/projects/{project}/queries/{job_id}",
                get(
                    move |Path((_, job_id)): Path<(String, String)>,
                          Query(q): Query<HashMap<String, String>>| {
                        let hits = Arc::clone(&page_hits_bg);
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(job_id, "job-paged");
                            assert_eq!(q.get("location").map(String::as_str), Some("US"));
                            assert_eq!(q.get("pageToken").map(String::as_str), Some("tok-2"));
                            // Repeat tok-2 to verify duplicate pageToken terminates pagination.
                            Json(json!({
                                "jobComplete": true,
                                "rows": [{ "f": [{ "v": "second" }] }],
                                "pageToken": "tok-2"
                            }))
                        }
                    },
                ),
            );

        let addr = serve(app).await?;
        let origin = format!("http://{addr}");
        let mut client = BigQueryApiClient::new(
            test_connection()?,
            origin.clone(),
            format!("{origin}/token"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .map_err(|e| format!("init failed: {e}"))?
        .without_sleep();

        let rows = client
            .query(
                "SELECT k FROM t WHERE a = ? AND b = ?",
                &["x".to_string(), "y".to_string()],
                Some(1_048_576),
                "paged check",
            )
            .await
            .map_err(|e| format!("query failed: {e}"))?;

        assert_eq!(page_hits.load(Ordering::SeqCst), 1);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("k"), Some(&json!("first")));
        assert_eq!(rows[1].get("k"), Some(&json!("second")));
        Ok(())
    }

    #[tokio::test]
    async fn retries_oauth_503_and_rate_limit_keeping_request_id_without_retrying_quota(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let token_hits = Arc::new(AtomicUsize::new(0));
        let token_hits_bg = Arc::clone(&token_hits);
        let seen_ids: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_ids_bg = Arc::clone(&seen_ids);
        let quota_hits = Arc::new(AtomicUsize::new(0));
        let quota_hits_bg = Arc::clone(&quota_hits);

        let app = Router::new()
            .route(
                "/token",
                post(move || {
                    let hits = Arc::clone(&token_hits_bg);
                    async move {
                        if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                            (StatusCode::SERVICE_UNAVAILABLE, "oauth busy").into_response()
                        } else {
                            Json(json!({ "access_token": "bq-tok", "expires_in": 3600 }))
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/bigquery/v2/projects/{project}/queries",
                post(move |Json(body): Json<Value>| {
                    let ids = Arc::clone(&seen_ids_bg);
                    let quota = Arc::clone(&quota_hits_bg);
                    async move {
                        let sql = body
                            .get("query")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if sql.contains("QUOTA") {
                            quota.fetch_add(1, Ordering::SeqCst);
                            return (
                                StatusCode::FORBIDDEN,
                                Json(json!({
                                    "error": {
                                        "message": "Quota exceeded",
                                        "errors": [{ "reason": "quotaExceeded" }]
                                    }
                                })),
                            )
                                .into_response();
                        }
                        let req_id = body
                            .get("requestId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let attempt = {
                            let mut guard = ids.lock().ok();
                            if let Some(ref mut list) = guard {
                                list.push(req_id);
                                list.len()
                            } else {
                                1
                            }
                        };
                        match attempt {
                            1 => (
                                StatusCode::FORBIDDEN,
                                Json(json!({
                                    "error": {
                                        "message": "Rate limited",
                                        "errors": [{ "reason": "rateLimitExceeded" }]
                                    }
                                })),
                            )
                                .into_response(),
                            2 => (StatusCode::SERVICE_UNAVAILABLE, "transient 503").into_response(),
                            _ => Json(json!({
                                "jobComplete": true,
                                "schema": { "fields": [{ "name": "ok" }] },
                                "rows": [{ "f": [{ "v": "1" }] }]
                            }))
                            .into_response(),
                        }
                    }
                }),
            );

        let addr = serve(app).await?;
        let origin = format!("http://{addr}");
        let mut client = BigQueryApiClient::new(
            test_connection()?,
            origin.clone(),
            format!("{origin}/token"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .map_err(|e| format!("init failed: {e}"))?
        .without_sleep();

        let rows = client
            .query("SELECT 1", &[], None, "retry check")
            .await
            .map_err(|e| format!("expected retry to succeed: {e}"))?;
        assert_eq!(token_hits.load(Ordering::SeqCst), 2);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("ok"), Some(&json!("1")));

        let recorded = seen_ids.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(
            recorded.len(),
            3,
            "expected 3 tries (403 rateLimit, 503, 200)"
        );
        assert!(!recorded[0].is_empty());
        assert_eq!(recorded[0], recorded[1]);
        assert_eq!(recorded[0], recorded[2]);

        // 403 quotaExceeded must NOT be retried.
        let err = client
            .query("SELECT QUOTA", &[], None, "quota check")
            .await
            .err()
            .ok_or("expected 403 quota error")?;
        assert!(err.message.contains("HTTP 403"));
        assert!(err.busy.is_none());
        assert_eq!(quota_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn bigquery_check_restarts_once_on_job_backend_error_with_fresh_request_id(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_ids: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let ids_clone = Arc::clone(&seen_ids);
        let app = Router::new()
            .route(
                "/token",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "tok", "expires_in": 3600 })),
                    )
                }),
            )
            .route(
                "/bigquery/v2/projects/my-gcp-project/queries",
                post(move |Json(body): Json<Value>| {
                    let seen_ids = Arc::clone(&ids_clone);
                    async move {
                        let req_id = body
                            .get("requestId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let attempt = if let Ok(mut guard) = seen_ids.lock() {
                            guard.push(req_id);
                            guard.len()
                        } else {
                            0
                        };
                        if attempt == 1 {
                            // 400 jobBackendError is not retried by HTTP retry, but IS marked
                            // DataSourceBusy so DataCheckRestarts restarts once with a new ID.
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({
                                    "error": {
                                        "code": 400,
                                        "message": "Job failed in backend",
                                        "errors": [{ "reason": "jobBackendError" }]
                                    }
                                })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "jobComplete": true,
                                    "jobReference": { "jobId": "job-ok", "location": "US" },
                                    "schema": { "fields": [{ "name": "value", "type": "INTEGER" }] },
                                    "rows": [{ "f": [{ "v": "9" }] }]
                                })),
                            )
                                .into_response()
                        }
                    }
                }),
            );
        let addr = serve(app).await?;
        let origin = format!("http://{addr}");
        let mut client = BigQueryApiClient::new(
            test_connection()?,
            origin.clone(),
            format!("{origin}/token"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
        )
        .map_err(|e| format!("init: {e}"))?
        .without_sleep();

        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-bq".to_string(),
            engine: Some("bigquery".to_string()),
            probe_connection_variable: "BQ_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![PlannedDataCheck {
                check_id: "chk-bq-1".to_string(),
                check_type: "null_rate".to_string(),
                is_segmented: false,
                sql: "SELECT 9 AS value".to_string(),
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
        assert_eq!(checks[0].values[0].value, 9.0);
        assert!(
            checks[0]
                .restarted_after
                .as_deref()
                .is_some_and(|note| note.contains("Job failed in backend")),
            "expected restarted_after note, got {:?}",
            checks[0].restarted_after
        );
        let recorded = seen_ids.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(recorded.len(), 2);
        assert_ne!(
            recorded[0], recorded[1],
            "restarted BigQuery check must send a fresh requestId"
        );
        Ok(())
    }
}
