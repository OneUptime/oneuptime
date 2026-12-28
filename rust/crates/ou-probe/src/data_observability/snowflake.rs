//! Snowflake SQL API v2 table-health collector with RS256 key-pair JWT authentication
//! (`SnowflakeSqlApi.ts` and `SnowflakeCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness_with_restarts, json_map_to_row, stringify_json, CheckQueryRunner,
    CollectCtx, GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::PublicKeyComponents;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use http::Method;
use ou_data_source_reader::http::{
    busy_of_exchange, classify_snowflake_answer, read_error_code, DataCheckRestarts,
    DataSourceHttpRetry, EngineError,
};
use ou_data_source_reader::snowflake::{
    build_snowflake_column_lineage_query, build_snowflake_query_lineage_query,
    build_snowflake_spend_query, read_snowflake_column_type, read_snowflake_object_name,
    read_snowflake_object_parts, read_snowflake_table_kind, snowflake_identifier,
    snowflake_view_lineage_query, snowflake_written_tables_query, SnowflakeConnection,
    SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS,
};
use ou_data_source_reader::spend::{read_spend_row, WrittenTableRef};
use ou_data_source_reader::warehouse::ColumnMappingWire;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use ou_security_connectors::transport::{HttpBody, HttpRequest};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

const SNOWFLAKE_STATEMENT_TIMEOUT_SECS: u64 = 30;
const MAX_POLLS: usize = 20;
const POLL_WAIT: Duration = Duration::from_millis(500);
const MAX_PARTITIONS: usize = 50;
const TOKEN_LIFETIME_SECS: i64 = 59 * 60;
const MAX_COLUMN_NAME_LEN: usize = 240;

fn get_token_account(account: &str) -> String {
    account
        .split('.')
        .next()
        .unwrap_or(account)
        .to_ascii_uppercase()
}

fn parse_rsa_key(pem: &str) -> Result<RsaKeyPair, String> {
    let der = PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| {
        "The Snowflake private key could not be read: provide an unencrypted PKCS#8 PEM key."
            .to_string()
    })?;
    match der {
        PrivateKeyDer::Pkcs8(pkcs8) => RsaKeyPair::from_pkcs8(pkcs8.secret_pkcs8_der()),
        PrivateKeyDer::Pkcs1(pkcs1) => RsaKeyPair::from_der(pkcs1.secret_pkcs1_der()),
        _ => return Err("The Snowflake private key must be an RSA key.".to_string()),
    }
    .map_err(|_| "The Snowflake private key could not be loaded as an RSA key.".to_string())
}

/// Builds a Snowflake key-pair RS256 JWT signed with `connection.private_key`.
pub(super) fn build_snowflake_token(
    connection: &SnowflakeConnection,
    now: DateTime<Utc>,
) -> Result<String, String> {
    let key_pair = parse_rsa_key(&connection.private_key)?;
    let components = PublicKeyComponents::<Vec<u8>>::from(key_pair.public_key());
    let spki: PublicKeyX509Der<'static> = components
        .as_der()
        .map_err(|_| "Could not encode the Snowflake public key.".to_string())?;
    let fingerprint = format!("SHA256:{}", STANDARD.encode(Sha256::digest(spki.as_ref())));
    let qualified_user = format!(
        "{}.{}",
        get_token_account(&connection.account),
        connection.user.to_ascii_uppercase()
    );
    let issued_at = now.timestamp();
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "RS256", "typ": "JWT" }).to_string());
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": format!("{qualified_user}.{fingerprint}"),
            "sub": qualified_user,
            "iat": issued_at,
            "exp": issued_at + TOKEN_LIFETIME_SECS,
        })
        .to_string(),
    );
    let signing_input = format!("{header}.{claims}");
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )
        .map_err(|_| "Could not sign the Snowflake JWT.".to_string())?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(&signature)
    ))
}

fn read_snowflake_rows(
    body: &Map<String, Value>,
    fallback_metadata: Option<&Value>,
) -> Vec<Map<String, Value>> {
    let names: Vec<String> = body
        .get("resultSetMetaData")
        .or(fallback_metadata)
        .and_then(|m| m.get("rowType"))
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
    let Some(data) = body.get("data").and_then(Value::as_array) else {
        return rows;
    };
    for values in data {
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

struct SnowflakeApiClient {
    connection: SnowflakeConnection,
    base_url: String,
    retry: DataSourceHttpRetry,
    request_timeout: Duration,
    token: Option<(String, i64)>,
    poll_wait: Duration,
}

impl SnowflakeApiClient {
    fn new(
        connection: SnowflakeConnection,
        base_url: String,
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
        poll_wait: Duration,
    ) -> Self {
        let request_timeout = Duration::from_secs(SNOWFLAKE_STATEMENT_TIMEOUT_SECS + 15);
        let transport = Arc::new(GuardedHttpClient::new(trusted_cas, policy, request_timeout));
        Self {
            connection,
            base_url: base_url.trim_end_matches('/').to_string(),
            retry: DataSourceHttpRetry::new(transport, classify_snowflake_answer, "Snowflake"),
            request_timeout,
            token: None,
            poll_wait,
        }
    }

    #[cfg(test)]
    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    fn bearer_token(&mut self) -> Result<String, String> {
        let now = Utc::now();
        if let Some((tok, exp)) = &self.token {
            if *exp - 60 > now.timestamp() {
                return Ok(tok.clone());
            }
        }
        let tok = build_snowflake_token(&self.connection, now)?;
        self.token = Some((tok.clone(), now.timestamp() + TOKEN_LIFETIME_SECS));
        Ok(tok)
    }

    async fn send_api(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        operation: &str,
    ) -> Result<(u16, Map<String, Value>), EngineError> {
        self.send_api_with_retry_flag(method, path, body, operation, false)
            .await
    }

    async fn send_api_with_retry_flag(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        operation: &str,
        append_retry_param: bool,
    ) -> Result<(u16, Map<String, Value>), EngineError> {
        let token = self.bearer_token().map_err(EngineError::plain)?;
        let base_url = self.base_url.clone();
        let path_owned = path.to_string();
        let timeout = self.request_timeout;
        let payload = body.map(Value::to_string);
        let exchange = self
            .retry
            .exchange(true, true, move |attempt| {
                let method = method.clone();
                let token = token.clone();
                let payload = payload.clone();
                let url = if append_retry_param && attempt > 1 {
                    let sep = if path_owned.contains('?') { '&' } else { '?' };
                    format!("{base_url}{path_owned}{sep}retry=true")
                } else {
                    format!("{base_url}{path_owned}")
                };
                async move {
                    let mut req = HttpRequest::new(method, url, timeout)
                        .header("Accept", "application/json")
                        .header("Authorization", format!("Bearer {token}"))
                        .header("X-Snowflake-Authorization-Token-Type", "KEYPAIR_JWT");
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
                    "Snowflake could not be reached while {operation}: {}",
                    e.message
                ))
            })?;
        let resp = &exchange.response;
        if (300..400).contains(&resp.status) {
            return Err(EngineError::plain(format!(
                "Snowflake returned HTTP {} redirect while {operation}; redirects are not followed.",
                resp.status
            )));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if resp.status >= 400 {
            let error_code = read_error_code(parsed.as_ref().and_then(|o| o.get("code")));
            let msg = parsed
                .as_ref()
                .and_then(|o| o.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&resp.body_text);
            let message = format!(
                "Snowflake returned HTTP {} while {operation}: {msg}",
                resp.status
            );
            let busy = busy_of_exchange(&exchange, error_code, Utc::now().timestamp_millis());
            return Err(match busy {
                Some(busy) => EngineError::busy(message, busy),
                None => EngineError::plain(message),
            });
        }
        let status = resp.status;
        let obj = parsed.ok_or_else(|| {
            EngineError::plain(format!(
                "Snowflake returned non-JSON body (HTTP {status}) while {operation}."
            ))
        })?;
        Ok((status, obj))
    }

    async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        let mut payload = Map::new();
        payload.insert("statement".to_string(), json!(statement));
        payload.insert(
            "timeout".to_string(),
            json!(SNOWFLAKE_STATEMENT_TIMEOUT_SECS),
        );
        payload.insert("database".to_string(), json!(self.connection.database));
        if let Some(wh) = &self.connection.warehouse {
            payload.insert("warehouse".to_string(), json!(wh));
        }
        if let Some(role) = &self.connection.role {
            payload.insert("role".to_string(), json!(role));
        }
        if !params.is_empty() {
            let mut bindings = Map::new();
            for (idx, val) in params.iter().enumerate() {
                bindings.insert(
                    (idx + 1).to_string(),
                    json!({ "type": "TEXT", "value": val }),
                );
            }
            payload.insert("bindings".to_string(), Value::Object(bindings));
        }

        let req_id = Uuid::new_v4();
        let (mut status, mut body) = self
            .send_api_with_retry_flag(
                Method::POST,
                &format!("/api/v2/statements?requestId={req_id}"),
                Some(&Value::Object(payload)),
                operation,
                true,
            )
            .await?;

        let handle = body
            .get("statementHandle")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let encoded_handle: String =
            url::form_urlencoded::byte_serialize(handle.as_bytes()).collect();
        for _ in 0..MAX_POLLS {
            if status != 202 {
                break;
            }
            if handle.is_empty() {
                return Err(EngineError::plain(
                    "Snowflake returned 202 without a statementHandle.",
                ));
            }
            if !self.poll_wait.is_zero() {
                tokio::time::sleep(self.poll_wait).await;
            }
            let next = self
                .send_api(
                    Method::GET,
                    &format!("/api/v2/statements/{encoded_handle}"),
                    None,
                    operation,
                )
                .await?;
            status = next.0;
            body = next.1;
        }
        if status == 202 {
            return Err(EngineError::plain(
                "Snowflake statement did not finish in time.",
            ));
        }

        let metadata = body.get("resultSetMetaData");
        let mut rows = read_snowflake_rows(&body, None);
        let partitions = metadata
            .and_then(|m| m.get("partitionInfo"))
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(1)
            .min(MAX_PARTITIONS);
        if !handle.is_empty() && partitions > 1 {
            for part in 1..partitions {
                let (_, part_body) = self
                    .send_api(
                        Method::GET,
                        &format!("/api/v2/statements/{encoded_handle}?partition={part}"),
                        None,
                        operation,
                    )
                    .await?;
                rows.extend(read_snowflake_rows(&part_body, metadata));
            }
        }
        Ok(rows)
    }
}

#[async_trait]
impl CheckQueryRunner for SnowflakeApiClient {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self.query(sql, params, "running a check").await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }
}

pub(super) async fn collect_snowflake(ctx: &CollectCtx<'_>) -> Result<TableHealthSnapshot, String> {
    let connection = read_snowflake_connection(ctx.connection_string)?;
    let base_url = format!("https://{}", get_snowflake_host(&connection.account));
    collect_snowflake_at(connection, base_url, ctx, POLL_WAIT).await
}

#[cfg(test)]
pub(super) async fn collect_snowflake_with_base_url(
    connection_string: &str,
    base_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let connection = read_snowflake_connection(connection_string)?;
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    collect_snowflake_at(connection, base_url.to_string(), &ctx, Duration::ZERO).await
}

async fn collect_snowflake_at(
    connection: SnowflakeConnection,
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
    let database = connection.database.clone();
    let mut api = SnowflakeApiClient::new(connection, base_url, trusted_cas, policy, poll_wait);
    #[cfg(test)]
    if poll_wait.is_zero() {
        api = api.without_sleep();
    }
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let db_ident = snowflake_identifier(&database);
    let limit = work.max_tables.min(10_000);
    let mut tables = Vec::new();

    for row_map in api
        .query(
            &format!("SHOW TABLES IN DATABASE {db_ident} LIMIT {limit}"),
            &[],
            "listing tables (SHOW TABLES)",
        )
        .await
        .map_err(EngineError::into_message)?
    {
        let Some(kind) = read_snowflake_table_kind(&row_map) else {
            continue;
        };
        let row = json_map_to_row(&row_map);
        let schema = utf16_prefix(
            &row.get("schema_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        if name.is_empty() || schema == "INFORMATION_SCHEMA" {
            continue;
        }
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: read_count(row.get("rows")),
            size_in_bytes: read_count(row.get("bytes")),
            write_count: None,
            seconds_since_change: None,
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });
    }

    match api
        .query(
            &format!("SHOW VIEWS IN DATABASE {db_ident} LIMIT {limit}"),
            &[],
            "listing views (SHOW VIEWS)",
        )
        .await
    {
        Ok(view_rows) => {
            for row_map in view_rows {
                let row = json_map_to_row(&row_map);
                let schema = utf16_prefix(
                    &row.get("schema_name").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                let name = utf16_prefix(
                    &row.get("name").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                if name.is_empty() || schema == "INFORMATION_SCHEMA" {
                    continue;
                }
                let is_mat = stringify_json(row_map.get("is_materialized"), 10) == "true";
                tables.push(RawTable {
                    schema,
                    name,
                    kind: if is_mat {
                        asset_kind::MATERIALIZED_VIEW
                    } else {
                        asset_kind::VIEW
                    }
                    .to_string(),
                    estimated_rows: None,
                    size_in_bytes: None,
                    write_count: None,
                    seconds_since_change: None,
                    read_count: None,
                    seconds_since_read: None,
                    columns: None,
                    columns_are_inferred: None,
                    is_change_time_from_data: None,
                    columns_not_read: None,
                    entity_set_name: None,
                });
            }
        }
        Err(err) => warnings.push(format!(
            "Views were left out: {}",
            utf16_prefix(&err.message, 200)
        )),
    }

    let mut columns: Vec<ColumnRow> = Vec::new();
    let schemas: BTreeSet<String> = tables.iter().map(|t| t.schema.clone()).collect();
    for schema in schemas {
        if columns.len() >= work.max_columns {
            break;
        }
        let op = format!("reading columns of {}", utf16_prefix(&schema, 60));
        match api
            .query(
                &format!(
                    "SHOW COLUMNS IN SCHEMA {db_ident}.{}",
                    snowflake_identifier(&schema)
                ),
                &[],
                &op,
            )
            .await
        {
            Ok(col_rows) => {
                let mut positions: HashMap<String, u64> = HashMap::new();
                for row_map in col_rows {
                    let row = json_map_to_row(&row_map);
                    let table = utf16_prefix(
                        &row.get("table_name").as_text().unwrap_or_default(),
                        MAX_IDENTIFIER_LENGTH,
                    )
                    .to_string();
                    let col_name = utf16_prefix(
                        &row.get("column_name").as_text().unwrap_or_default(),
                        MAX_COLUMN_NAME_LEN,
                    )
                    .to_string();
                    if table.is_empty() || col_name.is_empty() || columns.len() >= work.max_columns
                    {
                        continue;
                    }
                    let pos = positions.entry(table.clone()).or_insert(0);
                    *pos += 1;
                    let (data_type, is_nullable) =
                        read_snowflake_column_type(row_map.get("data_type"));
                    columns.push(ColumnRow {
                        schema: schema.clone(),
                        table,
                        column: DatabaseAgentColumn {
                            name: col_name,
                            data_type,
                            is_nullable,
                            position: *pos,
                        },
                    });
                }
            }
            Err(err) => warnings.push(format!(
                "The columns of {schema} were left out: {}",
                utf16_prefix(&err.message, 200)
            )),
        }
    }

    tables.sort_by_key(|a| data_table_key(&a.schema, &a.name));
    tables.truncate(work.max_tables);

    let (lineage, spend) = if work.query_history_lookback_in_seconds > 0 {
        let lineage =
            read_snowflake_lineage(&mut api, &database, work.query_history_lookback_in_seconds)
                .await;
        let spend = read_snowflake_spend(&mut api, &database).await;
        (Some(lineage), Some(spend))
    } else {
        (None, None)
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
        engine: "snowflake",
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

async fn read_snowflake_lineage(
    api: &mut SnowflakeApiClient,
    database: &str,
    lookback: u64,
) -> LineageRead {
    let window = lookback.max(SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS);
    let mut warnings = Vec::new();
    let mut edges = Vec::new();
    let mut is_view_lineage_complete = false;
    let db_bindings = vec![database.to_string()];

    match api
        .query(
            &snowflake_view_lineage_query(MAX_LINEAGE_EDGES_PER_COLLECTION),
            &db_bindings,
            "reading view lineage (OBJECT_DEPENDENCIES)",
        )
        .await
    {
        Ok(rows) => {
            let row_count = rows.len();
            let normalized: Vec<Row> = rows
                .into_iter()
                .map(|mut m| {
                    if stringify_json(m.get("upstream_database"), MAX_IDENTIFIER_LENGTH)
                        .eq_ignore_ascii_case(database)
                    {
                        m.insert(
                            "upstream_database".to_string(),
                            Value::String(String::new()),
                        );
                    }
                    json_map_to_row(&m)
                })
                .collect();
            edges.extend(read_lineage_rows(&normalized, VIEW_DEFINITION_SOURCE));
            is_view_lineage_complete = row_count < MAX_LINEAGE_EDGES_PER_COLLECTION;
        }
        Err(error) => {
            warnings.push(format!(
                "View lineage was left out (SNOWFLAKE.ACCOUNT_USAGE needs IMPORTED PRIVILEGES): {}",
                utf16_prefix(&error.message, 200)
            ));
        }
    }

    match api
        .query(
            &build_snowflake_query_lineage_query(window, MAX_LINEAGE_EDGES_PER_COLLECTION),
            &db_bindings,
            "reading query lineage (ACCESS_HISTORY)",
        )
        .await
    {
        Ok(rows) => {
            let mut query_edges: Vec<(String, CollectedLineageEdge)> = Vec::new();
            let mut edge_index: HashMap<String, usize> = HashMap::new();
            for row_map in rows {
                let up_raw = stringify_json(row_map.get("upstream_object"), 1000);
                let down_raw = stringify_json(row_map.get("downstream_object"), 1000);
                let Some((up_db, up_schema, up_table)) =
                    read_snowflake_object_parts(row_map.get("upstream_object"), database)
                else {
                    continue;
                };
                let Some((down_db, down_schema, down_table)) =
                    read_snowflake_object_parts(row_map.get("downstream_object"), database)
                else {
                    continue;
                };
                if !down_db.is_empty() {
                    continue;
                }
                let mut m = Map::new();
                m.insert("upstream_database".to_string(), Value::String(up_db));
                m.insert("upstream_schema".to_string(), Value::String(up_schema));
                m.insert("upstream_table".to_string(), Value::String(up_table));
                m.insert("downstream_schema".to_string(), Value::String(down_schema));
                m.insert("downstream_table".to_string(), Value::String(down_table));
                if let Some(s) = row_map.get("seconds_since_seen") {
                    m.insert("seconds_since_seen".to_string(), s.clone());
                }
                if let Some(sb) = row_map.get("seen_by") {
                    m.insert("seen_by".to_string(), sb.clone());
                }
                if let Some(edge) = read_lineage_rows(&[json_map_to_row(&m)], QUERY_HISTORY_SOURCE)
                    .into_iter()
                    .next()
                {
                    let key = format!("{up_raw}\0{down_raw}").to_ascii_uppercase();
                    if let Some(&idx) = edge_index.get(&key) {
                        query_edges[idx].1 = edge;
                    } else {
                        edge_index.insert(key.clone(), query_edges.len());
                        query_edges.push((key, edge));
                    }
                }
            }

            match api
                .query(
                    &build_snowflake_column_lineage_query(window, MAX_LINEAGE_EDGES_PER_COLLECTION),
                    &db_bindings,
                    "reading column lineage (ACCESS_HISTORY)",
                )
                .await
            {
                Ok(col_rows) => {
                    for row_map in col_rows {
                        let up_raw = stringify_json(row_map.get("upstream_object"), 1000);
                        let down_raw = stringify_json(row_map.get("downstream_object"), 1000);
                        let key = format!("{up_raw}\0{down_raw}").to_ascii_uppercase();
                        let up_col =
                            stringify_json(row_map.get("upstream_column"), MAX_COLUMN_NAME_LEN);
                        let down_col =
                            stringify_json(row_map.get("downstream_column"), MAX_COLUMN_NAME_LEN);
                        if !up_col.is_empty() && !down_col.is_empty() {
                            if let Some(&idx) = edge_index.get(&key) {
                                query_edges[idx].1.column_mappings.push(ColumnMappingWire {
                                    upstream_column: up_col,
                                    downstream_column: down_col,
                                });
                            }
                        }
                    }
                }
                Err(error) => {
                    warnings.push(format!(
                        "Column lineage was left out: {}",
                        utf16_prefix(&error.message, 200)
                    ));
                }
            }
            edges.extend(query_edges.into_iter().map(|(_, e)| e));
        }
        Err(error) => {
            warnings.push(format!(
                "Query lineage was left out (ACCESS_HISTORY is Snowflake Enterprise's): {}",
                utf16_prefix(&error.message, 200)
            ));
        }
    }

    LineageRead {
        edges,
        is_view_lineage_complete,
        warnings,
    }
}

async fn read_snowflake_spend(api: &mut SnowflakeApiClient, database: &str) -> SpendRead {
    let mut warnings = Vec::new();
    let db_bindings = vec![database.to_string()];
    let rows = match api
        .query(
            &build_snowflake_spend_query(true),
            &db_bindings,
            "reading credits per job (QUERY_ATTRIBUTION_HISTORY)",
        )
        .await
    {
        Ok(rows) => rows,
        Err(attr_err) => match api
            .query(
                &build_snowflake_spend_query(false),
                &db_bindings,
                "reading warehouse spend (QUERY_HISTORY)",
            )
            .await
        {
            Ok(rows) => {
                warnings.push(format!(
                    "Credits per job were left out (QUERY_ATTRIBUTION_HISTORY could not be read): {}",
                    utf16_prefix(&attr_err.message, 200)
                ));
                rows
            }
            Err(error) => {
                return SpendRead {
                    jobs: Vec::new(),
                    warnings: vec![format!(
                        "Warehouse spend was left out (SNOWFLAKE.ACCOUNT_USAGE needs IMPORTED PRIVILEGES on the SNOWFLAKE database): {}",
                        utf16_prefix(&error.message, 200)
                    )],
                    is_read: false,
                };
            }
        },
    };

    let mut written: HashMap<String, Vec<WrittenTableRef>> = HashMap::new();
    if let Ok(w_rows) = api
        .query(
            &snowflake_written_tables_query(),
            &db_bindings,
            "reading the tables jobs wrote (ACCESS_HISTORY)",
        )
        .await
    {
        for row_map in w_rows {
            let job_key = stringify_json(row_map.get("job_key"), 200);
            if let (false, Some(table)) = (
                job_key.is_empty(),
                read_snowflake_object_name(row_map.get("object_name"), database),
            ) {
                written.entry(job_key).or_default().push(table);
            }
        }
    }

    let jobs = rows
        .iter()
        .filter_map(|row_map| {
            let key = stringify_json(row_map.get("job_key"), 200);
            let tables = written.get(&key).cloned().unwrap_or_default();
            read_spend_row(row_map, tables)
        })
        .collect();
    SpendRead {
        jobs,
        warnings,
        is_read: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use aws_lc_rs::rsa::KeySize;
    use axum::{
        extract::Query,
        http::{StatusCode, Uri},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn test_rsa_pem() -> Result<String, Box<dyn std::error::Error>> {
        let key_pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
        let pkcs8 = key_pair.as_der().map_err(|_| "pkcs8 encode failed")?;
        let b64 = STANDARD.encode(pkcs8.as_ref());
        Ok(format!(
            "-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n"
        ))
    }

    fn test_connection() -> Result<SnowflakeConnection, Box<dyn std::error::Error>> {
        Ok(SnowflakeConnection {
            account: "acme-prod.us-east-1".to_string(),
            user: "OU_READER".to_string(),
            private_key: test_rsa_pem()?,
            database: "ANALYTICS".to_string(),
            warehouse: Some("COMPUTE_WH".to_string()),
            role: Some("READER_ROLE".to_string()),
        })
    }

    #[tokio::test]
    async fn query_preserves_metadata_across_partitions_and_percent_encodes_handle(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let part_hits = Arc::new(AtomicUsize::new(0));
        let part_hits_bg = Arc::clone(&part_hits);
        let app = Router::new()
            .route(
                "/api/v2/statements",
                post(|| async {
                    Json(json!({
                        "statementHandle": "h/part:1",
                        "resultSetMetaData": {
                            "rowType": [
                                { "name": "schema_name" },
                                { "name": "name" }
                            ],
                            "partitionInfo": [{}, {}]
                        },
                        "data": [["PUBLIC", "ORDERS"]]
                    }))
                }),
            )
            .route(
                "/api/v2/statements/{handle}",
                get(
                    move |uri: Uri, Query(query): Query<HashMap<String, String>>| {
                        let hits = Arc::clone(&part_hits_bg);
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(uri.path(), "/api/v2/statements/h%2Fpart%3A1");
                            assert_eq!(query.get("partition").map(String::as_str), Some("1"));
                            // Snowflake omits resultSetMetaData on partitions 1..N.
                            Json(json!({
                                "data": [["PUBLIC", "INVOICES"], ["SALES", "ACCOUNTS"]]
                            }))
                        }
                    },
                ),
            );

        let addr = serve(app).await?;
        let mut client = SnowflakeApiClient::new(
            test_connection()?,
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        );
        let rows = client
            .query("SHOW TABLES", &[], "listing tables")
            .await
            .map_err(|e| format!("snowflake query failed: {e}"))?;

        assert_eq!(part_hits.load(Ordering::SeqCst), 1);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].get("name"), Some(&json!("ORDERS")));
        assert_eq!(rows[1].get("schema_name"), Some(&json!("PUBLIC")));
        assert_eq!(rows[1].get("name"), Some(&json!("INVOICES")));
        assert_eq!(rows[2].get("schema_name"), Some(&json!("SALES")));
        assert_eq!(rows[2].get("name"), Some(&json!("ACCOUNTS")));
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
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "message": "SQL compilation error" })),
                    )
                }),
            )
            .route(
                "/plain-err",
                get(|| async { (StatusCode::BAD_GATEWAY, "upstream unavailable") }),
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
            .route("/not-json", get(|| async { (StatusCode::OK, "not-json") }));

        let addr = serve(app).await?;
        let mut client = SnowflakeApiClient::new(
            test_connection()?,
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let err_json = client
            .send_api(Method::GET, "/json-err", None, "testing 422")
            .await
            .err()
            .ok_or("expected 422 error")?;
        assert!(err_json.message.contains("HTTP 422"));
        assert!(err_json.message.contains("SQL compilation error"));
        assert!(err_json.busy.is_none());

        let err_plain = client
            .send_api(Method::GET, "/plain-err", None, "testing 502")
            .await
            .err()
            .ok_or("expected 502 error")?;
        assert!(err_plain.message.contains("HTTP 502"));
        assert!(err_plain.message.contains("upstream unavailable"));
        assert!(err_plain.busy.is_some());

        let err_redir = client
            .send_api(Method::GET, "/redirect", None, "testing 302")
            .await
            .err()
            .ok_or("expected 302 error")?;
        assert!(err_redir.message.contains("redirect"));
        assert!(err_redir.busy.is_none());

        let err_non_json = client
            .send_api(Method::GET, "/not-json", None, "testing non-json")
            .await
            .err()
            .ok_or("expected non-json error")?;
        assert!(err_non_json.message.contains("non-JSON"));
        assert!(err_non_json.busy.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn query_retries_transient_503_and_429_with_same_request_id_and_retry_flag(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_queries: Arc<std::sync::Mutex<Vec<HashMap<String, String>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen_queries);
        let timeout_hits = Arc::new(AtomicUsize::new(0));
        let timeout_hits_bg = Arc::clone(&timeout_hits);

        let app = Router::new()
            .route(
                "/api/v2/statements",
                post(move |Query(q): Query<HashMap<String, String>>| {
                    let seen = Arc::clone(&seen_bg);
                    async move {
                        let attempt = {
                            let mut guard = seen.lock().ok();
                            if let Some(ref mut v) = guard {
                                v.push(q);
                                v.len()
                            } else {
                                1
                            }
                        };
                        match attempt {
                            1 => (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "message": "busy" })),
                            )
                                .into_response(),
                            2 => (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(axum::http::header::RETRY_AFTER, "1")],
                                Json(json!({ "message": "rate limited" })),
                            )
                                .into_response(),
                            _ => Json(json!({
                                "resultSetMetaData": { "rowType": [{ "name": "NAME" }] },
                                "data": [["ORDERS"]]
                            }))
                            .into_response(),
                        }
                    }
                }),
            )
            .route(
                "/timeout-408",
                get(move || {
                    let hits = Arc::clone(&timeout_hits_bg);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::REQUEST_TIMEOUT,
                            Json(json!({ "message": "statement timed out" })),
                        )
                    }
                }),
            );

        let addr = serve(app).await?;
        let mut client = SnowflakeApiClient::new(
            test_connection()?,
            format!("http://{addr}"),
            &TrustedCas::default(),
            &default_data_observability_ssrf_policy(),
            Duration::ZERO,
        )
        .without_sleep();

        let rows = client
            .query("SHOW TABLES IN DATABASE ANALYTICS", &[], "listing tables")
            .await
            .map_err(|e| format!("expected retry to succeed: {e}"))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("name"), Some(&json!("ORDERS")));

        let recorded = seen_queries.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(recorded.len(), 3, "expected 3 tries (503, 429, 200)");
        let first_id = recorded[0]
            .get("requestId")
            .cloned()
            .ok_or("missing requestId")?;
        assert_eq!(recorded[0].get("retry"), None);
        assert_eq!(recorded[1].get("requestId"), Some(&first_id));
        assert_eq!(recorded[1].get("retry").map(String::as_str), Some("true"));
        assert_eq!(recorded[2].get("requestId"), Some(&first_id));
        assert_eq!(recorded[2].get("retry").map(String::as_str), Some("true"));

        // 408 (statement timeout) must never be retried.
        let err = client
            .send_api(Method::GET, "/timeout-408", None, "testing 408")
            .await
            .err()
            .ok_or("expected 408 error")?;
        assert!(err.message.contains("HTTP 408"));
        assert!(err.busy.is_none());
        assert_eq!(timeout_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn snowflake_check_restarts_once_after_exhausted_503_with_fresh_request_id_but_not_422(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_ids: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let ids_clone = Arc::clone(&seen_ids);
        let syntax_hits = Arc::new(AtomicUsize::new(0));
        let syntax_clone = Arc::clone(&syntax_hits);
        let app = Router::new().route(
            "/api/v2/statements",
            post(
                move |Query(params): Query<HashMap<String, String>>, Json(body): Json<Value>| {
                    let seen_ids = Arc::clone(&ids_clone);
                    let syntax_hits = Arc::clone(&syntax_clone);
                    async move {
                        let sql = body
                            .get("statement")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if sql.contains("BAD_422") {
                            syntax_hits.fetch_add(1, Ordering::SeqCst);
                            return (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                Json(
                                    json!({ "code": "001003", "message": "SQL compilation error" }),
                                ),
                            )
                                .into_response();
                        }
                        let req_id = params.get("requestId").cloned().unwrap_or_default();
                        let n = if let Ok(mut guard) = seen_ids.lock() {
                            guard.push(req_id);
                            guard.len()
                        } else {
                            0
                        };
                        // First 3 tries exhaust DataSourceHttpRetry with 503; 4th try is the
                        // DataCheckRestarts restart under a new requestId and succeeds.
                        if n <= 3 {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "message": "Warehouse temporarily busy" })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "statementHandle": "h-restart-ok",
                                    "resultSetMetaData": { "rowType": [{ "name": "value" }] },
                                    "data": [["13"]]
                                })),
                            )
                                .into_response()
                        }
                    }
                },
            ),
        );
        let addr = serve(app).await?;
        let mut client = SnowflakeApiClient::new(
            test_connection()?,
            format!("http://{addr}"),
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
            data_store_id: "store-sf".to_string(),
            engine: Some("snowflake".to_string()),
            probe_connection_variable: "SF_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![
                mk("chk-sf-busy", "SELECT 13 AS value"),
                mk("chk-sf-422", "SELECT BAD_422"),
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
        assert_eq!(checks[0].values[0].value, 13.0);
        assert!(
            checks[0]
                .restarted_after
                .as_deref()
                .is_some_and(|note| note.contains("HTTP 503")),
            "expected restarted_after note, got {:?}",
            checks[0].restarted_after
        );
        let recorded = seen_ids.lock().map_err(|_| "lock poisoned")?.clone();
        assert_eq!(recorded.len(), 4);
        assert_eq!(recorded[0], recorded[1]);
        assert_eq!(recorded[1], recorded[2]);
        assert_ne!(
            recorded[0], recorded[3],
            "restarted Snowflake check must send a fresh requestId"
        );

        assert!(checks[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("SQL compilation error") && !e.contains("started again")));
        assert_eq!(checks[1].restarted_after, None);
        assert_eq!(syntax_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
