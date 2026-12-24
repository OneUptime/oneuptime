//! Snowflake SQL API v2 table-health collector with RS256 key-pair JWT authentication
//! (`SnowflakeSqlApi.ts` and `SnowflakeCatalog` in `TableHealthCollector.ts`).

use super::egress::{
    execute_checks_and_freshness, json_map_to_row, stringify_json, CheckQueryRunner, CollectCtx,
    GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::PublicKeyComponents;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use http::Method;
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::SsrfPolicy;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

const SNOWFLAKE_STATEMENT_TIMEOUT_SECS: u64 = 30;
const MAX_POLLS: usize = 20;
const POLL_WAIT: Duration = Duration::from_millis(500);
const MAX_PARTITIONS: usize = 50;
const TOKEN_LIFETIME_SECS: i64 = 59 * 60;
const MAX_COLUMN_NAME_LEN: usize = 240;
const MAX_COLUMN_TYPE_LEN: usize = 120;

/// Parsed Snowflake SQL API v2 connection (`SnowflakeConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct SnowflakeConnection {
    /// Snowflake account identifier (e.g., `org-account`).
    pub account: String,
    /// Snowflake user name.
    pub user: String,
    /// Unencrypted PKCS#8 or PKCS#1 RSA private key PEM.
    pub private_key: String,
    /// Target database name.
    pub database: String,
    /// Optional warehouse name.
    pub warehouse: Option<String>,
    /// Optional role name.
    pub role: Option<String>,
}

impl std::fmt::Debug for SnowflakeConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnowflakeConnection")
            .field("account", &self.account)
            .field("user", &self.user)
            .field("database", &self.database)
            .field("warehouse", &self.warehouse)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

fn is_valid_account(account: &str) -> bool {
    let bytes = account.as_bytes();
    (2..=251).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.chars().any(|c| c.is_whitespace() || c == '"')
}

/// Normalizes a single-line pasted PEM back into standard 64-char PEM lines.
pub(super) fn normalize_pem(value: &str) -> String {
    let Some(begin_pos) = value.find("-----BEGIN ") else {
        return value.to_string();
    };
    let after_begin = &value[begin_pos + 11..];
    let Some(label_end) = after_begin.find("-----") else {
        return value.to_string();
    };
    let label = &after_begin[..label_end];
    if !label.bytes().all(|b| b.is_ascii_uppercase() || b == b' ') {
        return value.to_string();
    }
    let body_start = &after_begin[label_end + 5..];
    let end_marker = format!("-----END {label}-----");
    let Some(end_pos) = body_start.find(&end_marker) else {
        return value.to_string();
    };
    let body: Vec<char> = body_start[..end_pos]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let lines: Vec<String> = body.chunks(64).map(|line| line.iter().collect()).collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

fn from_url(value: &str) -> Option<Map<String, Value>> {
    let url = Url::parse(value).ok()?;
    let encoded_key = url
        .query_pairs()
        .find_map(|(k, v)| (k == "private_key").then(|| v.into_owned()))
        .unwrap_or_default();
    let decoded_key = if encoded_key.is_empty() {
        String::new()
    } else {
        STANDARD
            .decode(encoded_key.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default()
    };
    let mut map = Map::new();
    map.insert(
        "account".to_string(),
        Value::String(url.host_str().unwrap_or_default().to_string()),
    );
    map.insert(
        "user".to_string(),
        Value::String(percent_decode(url.username()).unwrap_or_default()),
    );
    map.insert("privateKey".to_string(), Value::String(decoded_key));
    map.insert(
        "database".to_string(),
        Value::String(percent_decode(url.path().trim_start_matches('/')).unwrap_or_default()),
    );
    for (param, key) in [("warehouse", "warehouse"), ("role", "role")] {
        if let Some(v) = url
            .query_pairs()
            .find_map(|(k, v)| (k == param).then(|| v.into_owned()))
        {
            map.insert(key.to_string(), Value::String(v));
        }
    }
    Some(map)
}

/// Parses a Snowflake connection string (JSON or `snowflake://` URL).
pub fn read_snowflake_connection(value: &str) -> Result<SnowflakeConnection, String> {
    let trimmed = value.trim();
    let raw = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else if trimmed
        .get(..12)
        .is_some_and(|p| p.eq_ignore_ascii_case("snowflake://"))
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
    let account = read_str("account")
        .trim_end_matches(".snowflakecomputing.com")
        .to_string();
    let user = read_str("user");
    let private_key = normalize_pem(&read_str("privateKey"));
    let database = read_str("database");
    let warehouse = Some(read_str("warehouse")).filter(|s| !s.is_empty());
    let role = Some(read_str("role")).filter(|s| !s.is_empty());

    if !is_valid_account(&account) {
        return Err("The Snowflake connection needs a valid account identifier.".to_string());
    }
    if !is_valid_name(&user) {
        return Err("The Snowflake connection needs a user name.".to_string());
    }
    if !private_key.contains("-----BEGIN ") {
        return Err("The Snowflake connection needs a PEM-encoded RSA privateKey.".to_string());
    }
    if !is_valid_name(&database) {
        return Err("The Snowflake connection needs a database name.".to_string());
    }
    Ok(SnowflakeConnection {
        account,
        user,
        private_key,
        database,
        warehouse,
        role,
    })
}

pub(super) fn get_snowflake_host(account: &str) -> String {
    format!("{}.snowflakecomputing.com", account.to_ascii_lowercase())
}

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

fn snowflake_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn read_snowflake_rows(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let names: Vec<String> = body
        .get("resultSetMetaData")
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

fn read_snowflake_table_kind(row: &Map<String, Value>) -> Option<&'static str> {
    let kind = stringify_json(row.get("kind"), 40).to_ascii_uppercase();
    if kind.contains("TEMPORARY") {
        return None;
    }
    if kind.contains("EXTERNAL") {
        return Some(asset_kind::FOREIGN_TABLE);
    }
    Some(asset_kind::TABLE)
}

fn read_snowflake_column_type(data_type: Option<&Value>) -> (String, bool) {
    let raw = match data_type {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };
    if let Some(obj) = raw.as_ref().and_then(Value::as_object) {
        let ty = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase();
        let nullable = obj.get("nullable") != Some(&Value::Bool(false));
        return (utf16_prefix(&ty, MAX_COLUMN_TYPE_LEN).to_string(), nullable);
    }
    let fallback = stringify_json(data_type, MAX_COLUMN_TYPE_LEN).to_ascii_lowercase();
    (fallback, true)
}

struct SnowflakeApiClient {
    connection: SnowflakeConnection,
    base_url: String,
    http: GuardedHttpClient,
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
        Self {
            connection,
            base_url: base_url.trim_end_matches('/').to_string(),
            http: GuardedHttpClient::new(
                trusted_cas,
                policy,
                Duration::from_secs(SNOWFLAKE_STATEMENT_TIMEOUT_SECS + 15),
            ),
            token: None,
            poll_wait,
        }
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
    ) -> Result<(u16, Map<String, Value>), String> {
        let token = self.bearer_token()?;
        let url = format!("{}{path}", self.base_url);
        let headers = vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            (
                "X-Snowflake-Authorization-Token-Type".to_string(),
                "KEYPAIR_JWT".to_string(),
            ),
        ];
        let resp = self
            .http
            .send_json(method, &url, &headers, body, None)
            .await
            .map_err(|e| format!("Snowflake could not be reached while {operation}: {e}"))?;
        if (300..400).contains(&resp.status) {
            return Err(format!(
                "Snowflake returned HTTP {} redirect while {operation}; redirects are not followed.",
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
                "Snowflake returned HTTP {} while {operation}: {msg}",
                resp.status
            ));
        }
        let obj = parsed.ok_or_else(|| {
            format!(
                "Snowflake returned non-JSON body (HTTP {}) while {operation}.",
                resp.status
            )
        })?;
        Ok((resp.status, obj))
    }

    async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Map<String, Value>>, String> {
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
            .send_api(
                Method::POST,
                &format!("/api/v2/statements?requestId={req_id}"),
                Some(&Value::Object(payload)),
                operation,
            )
            .await?;

        let handle = body
            .get("statementHandle")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        for _ in 0..MAX_POLLS {
            if status != 202 {
                break;
            }
            if handle.is_empty() {
                return Err("Snowflake returned 202 without a statementHandle.".to_string());
            }
            if !self.poll_wait.is_zero() {
                tokio::time::sleep(self.poll_wait).await;
            }
            let next = self
                .send_api(
                    Method::GET,
                    &format!("/api/v2/statements/{handle}"),
                    None,
                    operation,
                )
                .await?;
            status = next.0;
            body = next.1;
        }
        if status == 202 {
            return Err("Snowflake statement did not finish in time.".to_string());
        }

        let mut rows = read_snowflake_rows(&body);
        let partitions = body
            .get("resultSetMetaData")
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
                        &format!("/api/v2/statements/{handle}?partition={part}"),
                        None,
                        operation,
                    )
                    .await?;
                rows.extend(read_snowflake_rows(&part_body));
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
    ) -> Result<Vec<Row>, String> {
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
        .await?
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
                    is_change_time_from_data: None,
                    columns_not_read: None,
                    entity_set_name: None,
                });
            }
        }
        Err(err) => warnings.push(format!("Views were left out: {}", utf16_prefix(&err, 200))),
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
                utf16_prefix(&err, 200)
            )),
        }
    }

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let sql = format!(
            "SELECT REFERENCED_DATABASE AS upstream_database, REFERENCED_SCHEMA AS upstream_schema,
               REFERENCED_OBJECT_NAME AS upstream_table, REFERENCING_SCHEMA AS downstream_schema,
               REFERENCING_OBJECT_NAME AS downstream_table
             FROM SNOWFLAKE.ACCOUNT_USAGE.OBJECT_DEPENDENCIES
             WHERE UPPER(REFERENCING_DATABASE) = UPPER(?)
               AND REFERENCING_OBJECT_DOMAIN IN ('VIEW', 'MATERIALIZED VIEW')
             LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
        );
        match api
            .query(
                &sql,
                std::slice::from_ref(&database),
                "reading view lineage",
            )
            .await
        {
            Ok(rows) => {
                let is_complete = rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION;
                let normalized: Vec<Row> = rows
                    .into_iter()
                    .map(|mut m| {
                        if stringify_json(m.get("upstream_database"), MAX_IDENTIFIER_LENGTH)
                            .eq_ignore_ascii_case(&database)
                        {
                            m.insert(
                                "upstream_database".to_string(),
                                Value::String(String::new()),
                            );
                        }
                        json_map_to_row(&m)
                    })
                    .collect();
                Some(LineageRead {
                    edges: read_lineage_rows(&normalized, VIEW_DEFINITION_SOURCE),
                    is_view_lineage_complete: is_complete,
                    warnings: Vec::new(),
                })
            }
            Err(_) => Some(LineageRead::empty()),
        }
    } else {
        None
    };

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, &mut api).await;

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
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}
