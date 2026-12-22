//! Snowflake collector over its SQL API v2 with key-pair JWT authentication (Node's
//! `SnowflakeSqlApi.ts` and `SnowflakeCatalog` in `TableHealthCollector.ts` at `9d77202ce4e`).

use crate::data_observability::asset_facts::{data_table_key, DataAssetColumn};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::engines::http::{
    busy_of_exchange, failed_answer_error, is_request_id, read_body_text, read_error_code,
    unreached_error, DataSourceHttpRetry, EngineError, FailedAnswer, HttpRetryVerdict,
};
use crate::data_observability::engines::{
    json_map_to_row, read_count_cell, read_count_json, read_f64_json, read_lineage_row,
    read_lookback, read_text_cell, stringify_json, CatalogRead, CatalogSession, LineageRead,
    RawColumn, RawTable, SpendRead, MAX_COLUMN_NAME_LENGTH, MAX_IDENTIFIER_LENGTH,
    MAX_SEEN_BY_LENGTH,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::lineage::columns::ColumnMapping;
use crate::data_observability::spend_ingest::{
    name_job, read_team_of_tag, CollectedJobSpend, WrittenTableRef, MAX_SPEND_JOBS,
    MAX_WRITTEN_TABLES_PER_JOB, SPEND_WINDOW_IN_HOURS,
};
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::PublicKeyComponents;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Statement timeout on Snowflake's side (seconds).
pub const SNOWFLAKE_STATEMENT_TIMEOUT_IN_SECONDS: u64 = 30;
const MAX_POLLS: usize = 20;
const POLL_WAIT_IN_MS: u64 = 500;
const MAX_PARTITIONS: usize = 50;
const TOKEN_LIFETIME_IN_SECONDS: i64 = 59 * 60;
const SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS: u64 = 6 * 60 * 60;

/// Parsed Snowflake connection (`SnowflakeConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct SnowflakeConnection {
    pub account: String,
    pub user: String,
    pub private_key: String,
    pub database: String,
    pub warehouse: Option<String>,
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

/// Normalizes a single-line pasted PEM back into 64-character PEM lines (`normalizePem`).
pub fn normalize_pem(value: &str) -> String {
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
    let body: String = body_start[..end_pos]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut lines = Vec::new();
    let bytes = body.as_bytes();
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + 64).min(bytes.len());
        lines.push(&body[offset..end]);
        offset = end;
    }
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

fn percent_decode(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

fn from_url(value: &str) -> Option<Map<String, Value>> {
    let url = url::Url::parse(value).ok()?;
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
        Value::String(percent_decode(url.username())),
    );
    map.insert("privateKey".to_string(), Value::String(decoded_key));
    map.insert(
        "database".to_string(),
        Value::String(percent_decode(url.path().trim_start_matches('/'))),
    );
    for (param, key) in [("warehouse", "warehouse"), ("role", "role")] {
        let val = url
            .query_pairs()
            .find_map(|(k, v)| (k == param).then(|| v.into_owned()))
            .unwrap_or_default();
        map.insert(key.to_string(), Value::String(val));
    }
    Some(map)
}

/// Parses a Snowflake connection string (JSON or `snowflake://`) (`readSnowflakeConnection`).
pub fn read_snowflake_connection(value: &str) -> Result<SnowflakeConnection, String> {
    let text = value.trim();
    let raw: Map<String, Value> = if text.starts_with('{') {
        serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else if text.to_ascii_lowercase().starts_with("snowflake://") {
        from_url(text).unwrap_or_default()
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
    let mut account = read_str("account");
    let lower = account.to_ascii_lowercase();
    if lower.starts_with("https://") {
        account = account[8..].to_string();
    } else if lower.starts_with("http://") {
        account = account[7..].to_string();
    }
    if let Some(pos) = account.to_ascii_lowercase().find(".snowflakecomputing.com") {
        account.truncate(pos);
    }
    let user = read_str("user");
    let private_key_raw = {
        let camel = read_str("privateKey");
        if camel.is_empty() {
            read_str("private_key")
        } else {
            camel
        }
    };
    let private_key = normalize_pem(&private_key_raw);
    let database = read_str("database");
    let warehouse = Some(read_str("warehouse")).filter(|s| !s.is_empty());
    let role = Some(read_str("role")).filter(|s| !s.is_empty());

    if !is_valid_account(&account) {
        return Err("The Snowflake connection needs the account identifier, such as myorg-myaccount or xy12345.us-east-1.".to_string());
    }
    for (name, part) in [("user", &user), ("database", &database)] {
        if !is_valid_name(part) {
            return Err(format!("The Snowflake connection needs its {name}."));
        }
    }
    if !private_key.contains("PRIVATE KEY") {
        return Err(
            "The Snowflake connection needs the user's private key, an unencrypted PKCS#8 PEM."
                .to_string(),
        );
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

/// The account's SQL API host (`getSnowflakeHost`).
pub fn get_snowflake_host(account: &str) -> String {
    format!("{}.snowflakecomputing.com", account.to_ascii_lowercase())
}

/// Account identifier as JWT names it (`getTokenAccount`): upper-case, region suffix stripped.
pub fn get_token_account(account: &str) -> String {
    account
        .to_ascii_uppercase()
        .split('.')
        .next()
        .unwrap_or_default()
        .to_string()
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

/// Snowflake's SHA-256 public key fingerprint (`SHA256:<base64>` of SPKI DER)
/// (`getPublicKeyFingerprint`).
pub fn get_public_key_fingerprint(private_key_pem: &str) -> Result<String, String> {
    let key_pair = parse_rsa_key(private_key_pem)?;
    let components = PublicKeyComponents::<Vec<u8>>::from(key_pair.public_key());
    let spki: PublicKeyX509Der<'static> = components
        .as_der()
        .map_err(|_| "Could not encode the Snowflake public key.".to_string())?;
    let digest = Sha256::digest(spki.as_ref());
    Ok(format!("SHA256:{}", STANDARD.encode(digest)))
}

/// Builds a Snowflake key-pair RS256 JWT (`buildSnowflakeToken`).
pub fn build_snowflake_token(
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
            "exp": issued_at + TOKEN_LIFETIME_IN_SECONDS,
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

/// Classifies a Snowflake HTTP response for retry (`classifySnowflakeAnswer`).
pub fn classify_snowflake_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    match response.status {
        429 => Some(HttpRetryVerdict::throttled()),
        503 => Some(HttpRetryVerdict::unavailable().with_undone(true)),
        500 | 502 | 504 => Some(HttpRetryVerdict::unavailable()),
        _ => None,
    }
}

/// Describes a Snowflake statement for failure messages (`describeSnowflakeStatement`).
pub fn describe_snowflake_statement(statement: &str) -> String {
    let words: Vec<&str> = statement.split_whitespace().take(2).collect();
    if words.len() == 2
        && words[0].eq_ignore_ascii_case("SHOW")
        && words[1].bytes().all(|b| b.is_ascii_alphabetic())
    {
        format!("running SHOW {}", words[1].to_ascii_uppercase())
    } else {
        "running a query".to_string()
    }
}

/// Parses Snowflake SQL API v2 rows keyed by lowercase column name (`readSnowflakeRows`).
pub fn read_snowflake_rows(body: &Map<String, Value>) -> Vec<Map<String, Value>> {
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

/// Snowflake SQL API v2 client (`SnowflakeSqlApi`).
pub struct SnowflakeSqlApi {
    connection: SnowflakeConnection,
    retry: DataSourceHttpRetry,
    token: Option<(String, i64)>,
    skip_poll_sleep: bool,
}

impl SnowflakeSqlApi {
    pub fn new(connection: SnowflakeConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_snowflake_answer, "Snowflake"),
            token: None,
            skip_poll_sleep: false,
        }
    }

    fn bearer_token(&mut self) -> Result<String, EngineError> {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        if let Some((token, expires_at)) = &self.token {
            if *expires_at - 60_000 > now_ms {
                return Ok(token.clone());
            }
        }
        let token = build_snowflake_token(&self.connection, now).map_err(EngineError::plain)?;
        self.token = Some((token.clone(), now_ms + TOKEN_LIFETIME_IN_SECONDS * 1000));
        Ok(token)
    }

    fn secrets(&self) -> Vec<String> {
        self.token
            .as_ref()
            .map(|(tok, _)| vec![tok.clone()])
            .unwrap_or_default()
    }

    async fn send(
        &mut self,
        method: Method,
        path: &str,
        body: Option<Value>,
        operation: &str,
        request_id: Option<&str>,
    ) -> Result<(u16, Map<String, Value>), EngineError> {
        let token = self.bearer_token()?;
        let secrets = self.secrets();
        let host = get_snowflake_host(&self.connection.account);
        let timeout = Duration::from_secs(SNOWFLAKE_STATEMENT_TIMEOUT_IN_SECONDS + 15);
        let body_text = body.map(|b| b.to_string());
        let req_id_owned = request_id.map(str::to_string);
        let path_owned = path.to_string();

        let exchange = self
            .retry
            .exchange(true, true, |attempt| {
                let search = match &req_id_owned {
                    Some(id) => {
                        let encoded: String =
                            url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
                        if attempt > 1 {
                            format!("?requestId={encoded}&retry=true")
                        } else {
                            format!("?requestId={encoded}")
                        }
                    }
                    None => String::new(),
                };
                let url = format!("https://{host}{path_owned}{search}");
                let mut req = HttpRequest::new(method.clone(), url, timeout)
                    .header("Authorization", format!("Bearer {token}"))
                    .header("X-Snowflake-Authorization-Token-Type", "KEYPAIR_JWT")
                    .header("Accept", "application/json");
                if let Some(json_str) = &body_text {
                    req = req.json(json_str.clone());
                } else {
                    req = req.header("Content-Type", "application/json");
                }
                async move { Ok(req) }
            })
            .await
            .map_err(|err| unreached_error("Snowflake", operation, &err.message, &secrets))?;

        let response = &exchange.response;
        let parsed = serde_json::from_str::<Value>(&response.body_text).ok();
        let json_obj = parsed
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        if response.status >= 400 {
            let query_id = json_obj
                .get("statementHandle")
                .and_then(Value::as_str)
                .filter(|s| is_request_id(s))
                .map(|s| s.trim().to_string());
            let error_code = read_error_code(json_obj.get("code"));
            let msg = json_obj
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if parsed.is_none() {
                        read_body_text(&response.body_text)
                    } else {
                        String::new()
                    }
                });
            let busy =
                busy_of_exchange(&exchange, error_code.clone(), Utc::now().timestamp_millis());
            return Err(failed_answer_error(&FailedAnswer {
                provider: "Snowflake",
                status_code: response.status,
                error_code: error_code.as_deref(),
                operation,
                message: &msg,
                attempts: exchange.attempts,
                request_id: query_id.as_deref(),
                request_id_label: Some("Query ID"),
                refused_who: Some("the user"),
                refused_advice: None,
                is_refusal: false,
                secrets: &secrets,
                busy,
            }));
        }
        Ok((response.status, json_obj))
    }

    pub async fn query(
        &mut self,
        statement: &str,
        bindings: &[String],
        use_warehouse: bool,
        operation: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>, EngineError> {
        if use_warehouse && self.connection.warehouse.is_none() {
            return Err(EngineError::plain(
                "Name a warehouse in the Snowflake connection to run checks: a query on a table's rows needs one.",
            ));
        }
        let op = operation
            .map(str::to_string)
            .unwrap_or_else(|| describe_snowflake_statement(statement));
        let mut payload = Map::new();
        payload.insert("statement".to_string(), json!(statement));
        payload.insert(
            "timeout".to_string(),
            json!(SNOWFLAKE_STATEMENT_TIMEOUT_IN_SECONDS),
        );
        payload.insert("database".to_string(), json!(self.connection.database));
        if use_warehouse {
            if let Some(wh) = &self.connection.warehouse {
                payload.insert("warehouse".to_string(), json!(wh));
            }
        }
        if let Some(role) = &self.connection.role {
            payload.insert("role".to_string(), json!(role));
        }
        if !bindings.is_empty() {
            let mut bound = Map::new();
            for (idx, val) in bindings.iter().enumerate() {
                bound.insert(
                    (idx + 1).to_string(),
                    json!({ "type": "TEXT", "value": val }),
                );
            }
            payload.insert("bindings".to_string(), Value::Object(bound));
        }
        let request_id = Uuid::new_v4().to_string();
        let (mut status, mut body) = self
            .send(
                Method::POST,
                "/api/v2/statements",
                Some(Value::Object(payload)),
                &op,
                Some(&request_id),
            )
            .await?;
        let handle = body
            .get("statementHandle")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let encoded_handle: String =
            url::form_urlencoded::byte_serialize(handle.as_bytes()).collect();

        let mut poll = 0usize;
        while status == 202 {
            if poll >= MAX_POLLS || handle.is_empty() {
                return Err(EngineError::plain(
                    "The Snowflake statement did not finish in time.",
                ));
            }
            poll += 1;
            if !self.skip_poll_sleep {
                tokio::time::sleep(Duration::from_millis(POLL_WAIT_IN_MS)).await;
            }
            let next = self
                .send(
                    Method::GET,
                    &format!("/api/v2/statements/{encoded_handle}"),
                    None,
                    &op,
                    None,
                )
                .await?;
            status = next.0;
            body = next.1;
        }

        let mut rows = read_snowflake_rows(&body);
        let metadata = body.get("resultSetMetaData").cloned();
        let partitions = metadata
            .as_ref()
            .and_then(|m| m.get("partitionInfo"))
            .and_then(Value::as_array)
            .map_or(1, Vec::len);
        for partition in 1..partitions.min(MAX_PARTITIONS) {
            let (_, mut next_body) = self
                .send(
                    Method::GET,
                    &format!("/api/v2/statements/{encoded_handle}?partition={partition}"),
                    None,
                    &op,
                    None,
                )
                .await?;
            if let Some(meta) = &metadata {
                next_body.insert("resultSetMetaData".to_string(), meta.clone());
            }
            rows.extend(read_snowflake_rows(&next_body));
        }
        Ok(rows)
    }
}

/// Formats a Snowflake identifier (`snowflakeIdentifier`).
pub fn snowflake_identifier(name: &str) -> String {
    let is_bare = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'));
    if is_bare {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// Maps a Snowflake `SHOW TABLES` row to asset kind (`readSnowflakeTableKind`).
pub fn read_snowflake_table_kind(row: &Map<String, Value>) -> Option<&'static str> {
    let kind = row
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("TABLE")
        .to_ascii_uppercase();
    let is_external = row
        .get("is_external")
        .and_then(Value::as_str)
        .unwrap_or("N");
    if kind == "TEMPORARY" || is_external == "Y" {
        return None;
    }
    Some("Table")
}

/// Parses Snowflake `SHOW COLUMNS` JSON `data_type` (`readSnowflakeColumnType`).
pub fn read_snowflake_column_type(data_type: Option<&Value>) -> (String, bool) {
    let parsed: Map<String, Value> = data_type
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let ty = parsed
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let is_nullable = parsed.get("nullable") != Some(&Value::Bool(false));
    if ty == "FIXED" {
        let prec = parsed
            .get("precision")
            .map(|v| stringify_json(Some(v), 20))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "38".to_string());
        let scale = parsed
            .get("scale")
            .map(|v| stringify_json(Some(v), 20))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".to_string());
        return (format!("NUMBER({prec},{scale})"), is_nullable);
    }
    if ty == "TEXT" {
        let len = parsed
            .get("length")
            .map(|v| stringify_json(Some(v), 20))
            .filter(|s| !s.is_empty() && s != "0");
        return (
            match len {
                Some(l) => format!("VARCHAR({l})"),
                None => "VARCHAR".to_string(),
            },
            is_nullable,
        );
    }
    if ty == "REAL" {
        return ("FLOAT".to_string(), is_nullable);
    }
    (
        if ty.is_empty() {
            "UNKNOWN".to_string()
        } else {
            ty
        },
        is_nullable,
    )
}

/// Splits `DB.SCHEMA.TABLE` into `(schema, table)` if it belongs to `database`
/// (`readSnowflakeObjectName`).
pub fn read_snowflake_object_name(
    object_name: Option<&Value>,
    database: &str,
) -> Option<WrittenTableRef> {
    let raw = stringify_json(object_name, 1000);
    let parts: Vec<String> = raw
        .split('.')
        .map(|p| p.trim_matches('"').to_string())
        .collect();
    if parts.len() != 3
        || parts.iter().any(String::is_empty)
        || !parts[0].eq_ignore_ascii_case(database)
    {
        return None;
    }
    Some(WrittenTableRef {
        schema: parts[1].clone(),
        table: parts[2].clone(),
    })
}

/// Splits `DB.SCHEMA.TABLE` into `(other_database_or_empty, schema, table)`
/// (`readSnowflakeObjectParts`).
pub fn read_snowflake_object_parts(
    value: Option<&Value>,
    store_database: &str,
) -> Option<(String, String, String)> {
    let raw = stringify_json(value, 1000);
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let db = if parts[0].eq_ignore_ascii_case(store_database) {
        String::new()
    } else {
        parts[0].to_string()
    };
    Some((db, parts[1].to_string(), parts[2].to_string()))
}

/// Parses a spend query row shared by Snowflake and BigQuery (`readSpendRow`).
pub fn read_spend_row(
    row: &Map<String, Value>,
    written: Vec<WrittenTableRef>,
) -> Option<CollectedJobSpend> {
    let job_key = stringify_json(row.get("job_key"), 200);
    if job_key.is_empty() {
        return None;
    }
    let query_tag = {
        let s = stringify_json(row.get("query_tag"), 2_000);
        (!s.is_empty()).then_some(s)
    };
    let explicit_tag = {
        let s = stringify_json(row.get("tag"), 2_000);
        (!s.is_empty()).then_some(s)
    };
    let user = {
        let s = stringify_json(row.get("user_name"), MAX_SEEN_BY_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let query_type = {
        let s = stringify_json(row.get("query_type"), MAX_IDENTIFIER_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let first_written = written.first().map(|w| format!("{}.{}", w.schema, w.table));
    let warehouse = {
        let s = stringify_json(row.get("warehouse_name"), MAX_IDENTIFIER_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let team = {
        let s = stringify_json(row.get("team"), MAX_IDENTIFIER_LENGTH);
        if !s.is_empty() {
            Some(s)
        } else {
            read_team_of_tag(query_tag.as_deref())
        }
    };
    Some(CollectedJobSpend {
        job_key,
        name: name_job(
            explicit_tag.as_deref().or(query_tag.as_deref()),
            query_type.as_deref(),
            first_written.as_deref(),
            user.as_deref(),
        ),
        user,
        warehouse,
        team,
        runs: read_count_json(row.get("runs")).unwrap_or(0),
        failed_runs: read_count_json(row.get("failed_runs")).unwrap_or(0),
        credits: read_f64_json(row.get("credits")),
        bytes_billed: read_count_json(row.get("bytes_billed")),
        written_tables: written
            .into_iter()
            .take(MAX_WRITTEN_TABLES_PER_JOB)
            .collect(),
        seconds_since_last_run: read_count_json(row.get("seconds_since_last_run")),
    })
}

pub fn build_snowflake_spend_query(with_attribution: bool) -> String {
    let attr_cte = if with_attribution {
        format!(
            ", a AS (
      SELECT query_id, credits_attributed_compute AS credits
      FROM SNOWFLAKE.ACCOUNT_USAGE.QUERY_ATTRIBUTION_HISTORY
      WHERE start_time > DATEADD('hour', -{}, CURRENT_TIMESTAMP())
    )",
            SPEND_WINDOW_IN_HOURS + 6
        )
    } else {
        String::new()
    };
    let credits_expr = if with_attribution {
        "SUM(a.credits)"
    } else {
        "NULL"
    };
    let join_clause = if with_attribution {
        " LEFT JOIN a ON a.query_id = q.query_id"
    } else {
        ""
    };
    format!(
        "WITH q AS (
      SELECT query_id, query_parameterized_hash AS job_key, query_tag, query_type, user_name,
        warehouse_name, execution_status, end_time
      FROM SNOWFLAKE.ACCOUNT_USAGE.QUERY_HISTORY
      WHERE end_time > DATEADD('hour', -{SPEND_WINDOW_IN_HOURS}, CURRENT_TIMESTAMP())
        AND warehouse_name IS NOT NULL
        AND query_parameterized_hash IS NOT NULL
        AND UPPER(database_name) = UPPER(?)
    ){attr_cte}
    SELECT q.job_key, ANY_VALUE(q.query_tag) AS query_tag, ANY_VALUE(q.query_type) AS query_type,
      ANY_VALUE(q.user_name) AS user_name, ANY_VALUE(q.warehouse_name) AS warehouse_name,
      COUNT(*) AS runs, COUNT_IF(q.execution_status = 'FAIL') AS failed_runs,
      {credits_expr} AS credits,
      DATEDIFF('second', MAX(q.end_time), CURRENT_TIMESTAMP()) AS seconds_since_last_run
    FROM q{join_clause}
    GROUP BY q.job_key
    ORDER BY credits DESC NULLS LAST, runs DESC
    LIMIT {MAX_SPEND_JOBS}"
    )
}

fn snowflake_view_lineage_query() -> String {
    format!(
        "SELECT d.referenced_database AS upstream_database,
    d.referenced_schema AS upstream_schema, d.referenced_object_name AS upstream_table,
    d.referencing_schema AS downstream_schema, d.referencing_object_name AS downstream_table
  FROM SNOWFLAKE.ACCOUNT_USAGE.OBJECT_DEPENDENCIES d
  WHERE UPPER(d.referencing_database) = UPPER(?)
    AND d.referencing_object_domain IN ('VIEW', 'MATERIALIZED VIEW')
    AND d.referenced_object_domain IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
  LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
    )
}

fn build_snowflake_query_lineage_query(lookback_in_seconds: u64) -> String {
    format!(
        "SELECT base.value:\"objectName\"::string AS upstream_object,
    written.value:\"objectName\"::string AS downstream_object,
    DATEDIFF('second', MAX(h.query_start_time), CURRENT_TIMESTAMP()) AS seconds_since_seen,
    MAX(h.user_name) AS seen_by
  FROM SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY h,
    LATERAL FLATTEN(input => h.base_objects_accessed) base,
    LATERAL FLATTEN(input => h.objects_modified) written
  WHERE h.query_start_time > DATEADD('second', -{lookback_in_seconds}, CURRENT_TIMESTAMP())
    AND base.value:\"objectDomain\"::string IN ('Table', 'Materialized view')
    AND written.value:\"objectDomain\"::string = 'Table'
    AND STARTSWITH(UPPER(written.value:\"objectName\"::string), UPPER(?) || '.')
  GROUP BY 1, 2
  LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
    )
}

fn build_snowflake_column_lineage_query(lookback_in_seconds: u64) -> String {
    format!(
        "SELECT source.value:\"objectName\"::string AS upstream_object,
    source.value:\"columnName\"::string AS upstream_column,
    written.value:\"objectName\"::string AS downstream_object,
    col.value:\"columnName\"::string AS downstream_column
  FROM SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY h,
    LATERAL FLATTEN(input => h.objects_modified) written,
    LATERAL FLATTEN(input => written.value:\"columns\") col,
    LATERAL FLATTEN(input => col.value:\"baseSources\") source
  WHERE h.query_start_time > DATEADD('second', -{lookback_in_seconds}, CURRENT_TIMESTAMP())
    AND written.value:\"objectDomain\"::string = 'Table'
    AND STARTSWITH(UPPER(written.value:\"objectName\"::string), UPPER(?) || '.')
  GROUP BY 1, 2, 3, 4
  LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
    )
}

fn snowflake_written_tables_query() -> String {
    format!(
        "SELECT q.query_parameterized_hash AS job_key,
    f.value:\"objectName\"::string AS object_name
  FROM SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY h,
    LATERAL FLATTEN(input => h.objects_modified) f,
    SNOWFLAKE.ACCOUNT_USAGE.QUERY_HISTORY q
  WHERE q.query_id = h.query_id
    AND h.query_start_time > DATEADD('hour', -{SPEND_WINDOW_IN_HOURS}, CURRENT_TIMESTAMP())
    AND q.end_time > DATEADD('hour', -{SPEND_WINDOW_IN_HOURS}, CURRENT_TIMESTAMP())
    AND f.value:\"objectDomain\"::string = 'Table'
    AND UPPER(q.database_name) = UPPER(?)
  GROUP BY 1, 2
  LIMIT 5000"
    )
}

/// Snowflake catalog session (`SnowflakeCatalog`).
pub struct SnowflakeCatalog {
    api: SnowflakeSqlApi,
    database: String,
}

impl SnowflakeCatalog {
    pub async fn open(
        connection_string: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection =
            read_snowflake_connection(connection_string).map_err(EngineError::plain)?;
        let database = connection.database.clone();
        let mut session = Self {
            api: SnowflakeSqlApi::new(connection, transport),
            database: database.clone(),
        };
        session
            .api
            .query(
                &format!(
                    "SHOW SCHEMAS IN DATABASE {} LIMIT 1",
                    snowflake_identifier(&database)
                ),
                &[],
                false,
                Some("checking the connection (SHOW SCHEMAS)"),
            )
            .await?;
        Ok(session)
    }
}

#[async_trait]
impl CatalogSession for SnowflakeCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let db_ident = snowflake_identifier(&self.database);
        let limit = options.max_tables.min(10_000);
        let mut tables = Vec::new();

        for row_map in self
            .api
            .query(
                &format!("SHOW TABLES IN DATABASE {db_ident} LIMIT {limit}"),
                &[],
                false,
                Some("listing the tables (SHOW TABLES)"),
            )
            .await?
        {
            let Some(kind) = read_snowflake_table_kind(&row_map) else {
                continue;
            };
            let row = json_map_to_row(&row_map);
            let schema = read_text_cell(row.get("schema_name"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("name"), MAX_IDENTIFIER_LENGTH);
            if name.is_empty() || schema == "INFORMATION_SCHEMA" {
                continue;
            }
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: read_count_cell(row.get("rows")),
                size_in_bytes: read_count_cell(row.get("bytes")),
                write_count: None,
                seconds_since_change: None,
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        match self
            .api
            .query(
                &format!("SHOW VIEWS IN DATABASE {db_ident} LIMIT {limit}"),
                &[],
                false,
                Some("listing the views (SHOW VIEWS)"),
            )
            .await
        {
            Ok(view_rows) => {
                for row_map in view_rows {
                    let row = json_map_to_row(&row_map);
                    let schema = read_text_cell(row.get("schema_name"), MAX_IDENTIFIER_LENGTH);
                    let name = read_text_cell(row.get("name"), MAX_IDENTIFIER_LENGTH);
                    if name.is_empty() || schema == "INFORMATION_SCHEMA" {
                        continue;
                    }
                    let is_mat = stringify_json(row_map.get("is_materialized"), 10) == "true";
                    tables.push(RawTable {
                        schema,
                        name,
                        kind: if is_mat { "Materialized View" } else { "View" }.to_string(),
                        estimated_rows: None,
                        size_in_bytes: None,
                        write_count: None,
                        seconds_since_change: None,
                        read_count: None,
                        seconds_since_read: None,
                        columns_are_inferred: false,
                        is_change_time_from_data: false,
                        columns_not_read: false,
                        entity_set_name: None,
                    });
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "Views were left out: {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }

        let mut columns = Vec::new();
        let schemas: BTreeSet<String> = tables.iter().map(|t| t.schema.clone()).collect();
        for schema in schemas {
            if columns.len() >= options.max_columns {
                break;
            }
            let op = format!(
                "reading the columns of {} (SHOW COLUMNS)",
                clamp_utf16(&schema, 60)
            );
            match self
                .api
                .query(
                    &format!(
                        "SHOW COLUMNS IN SCHEMA {db_ident}.{}",
                        snowflake_identifier(&schema)
                    ),
                    &[],
                    false,
                    Some(&op),
                )
                .await
            {
                Ok(col_rows) => {
                    let mut positions: HashMap<String, usize> = HashMap::new();
                    for row_map in col_rows {
                        let row = json_map_to_row(&row_map);
                        let table = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
                        let name = read_text_cell(row.get("column_name"), MAX_IDENTIFIER_LENGTH);
                        if table.is_empty()
                            || name.is_empty()
                            || columns.len() >= options.max_columns
                        {
                            continue;
                        }
                        let pos = positions.entry(table.clone()).or_insert(0);
                        *pos += 1;
                        let (data_type, is_nullable) =
                            read_snowflake_column_type(row_map.get("data_type"));
                        columns.push(RawColumn {
                            schema: schema.clone(),
                            table,
                            column: DataAssetColumn {
                                name,
                                data_type,
                                is_nullable,
                                position: *pos as u64,
                            },
                        });
                    }
                }
                Err(error) => {
                    warnings.push(format!(
                        "The columns of {schema} were left out: {}",
                        clamp_utf16(&error.message, 200)
                    ));
                }
            }
        }

        tables.sort_by_key(|a| data_table_key(&a.schema, &a.name));
        tables.truncate(options.max_tables);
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
        if lookback == 0 {
            return Ok(LineageRead::default());
        }
        let window = lookback.max(SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS);
        let mut warnings = Vec::new();
        let mut edges = Vec::new();
        let mut is_view_lineage_complete = false;
        let db_bindings = vec![self.database.clone()];

        match self
            .api
            .query(
                &snowflake_view_lineage_query(),
                &db_bindings,
                true,
                Some("reading view lineage (OBJECT_DEPENDENCIES)"),
            )
            .await
        {
            Ok(rows) => {
                let row_count = rows.len();
                for mut row_map in rows {
                    let is_here =
                        stringify_json(row_map.get("upstream_database"), MAX_IDENTIFIER_LENGTH)
                            .eq_ignore_ascii_case(&self.database);
                    if is_here {
                        row_map.insert(
                            "upstream_database".to_string(),
                            Value::String(String::new()),
                        );
                    }
                    if let Some(edge) =
                        read_lineage_row(&json_map_to_row(&row_map), "View Definition")
                    {
                        edges.push(edge);
                    }
                }
                is_view_lineage_complete = row_count < MAX_LINEAGE_EDGES_PER_COLLECTION;
            }
            Err(error) => {
                warnings.push(format!(
                    "View lineage was left out (SNOWFLAKE.ACCOUNT_USAGE needs IMPORTED PRIVILEGES): {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }

        match self
            .api
            .query(
                &build_snowflake_query_lineage_query(window),
                &db_bindings,
                true,
                Some("reading query lineage (ACCESS_HISTORY)"),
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
                        read_snowflake_object_parts(row_map.get("upstream_object"), &self.database)
                    else {
                        continue;
                    };
                    let Some((down_db, down_schema, down_table)) = read_snowflake_object_parts(
                        row_map.get("downstream_object"),
                        &self.database,
                    ) else {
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
                    if let Some(edge) = read_lineage_row(&json_map_to_row(&m), "Query History") {
                        let key = format!("{up_raw}\0{down_raw}").to_ascii_uppercase();
                        if let Some(&idx) = edge_index.get(&key) {
                            query_edges[idx].1 = edge;
                        } else {
                            edge_index.insert(key.clone(), query_edges.len());
                            query_edges.push((key, edge));
                        }
                    }
                }

                match self
                    .api
                    .query(
                        &build_snowflake_column_lineage_query(window),
                        &db_bindings,
                        true,
                        Some("reading column lineage (ACCESS_HISTORY)"),
                    )
                    .await
                {
                    Ok(col_rows) => {
                        for row_map in col_rows {
                            let up_raw = stringify_json(row_map.get("upstream_object"), 1000);
                            let down_raw = stringify_json(row_map.get("downstream_object"), 1000);
                            let key = format!("{up_raw}\0{down_raw}").to_ascii_uppercase();
                            let up_col = stringify_json(
                                row_map.get("upstream_column"),
                                MAX_COLUMN_NAME_LENGTH,
                            );
                            let down_col = stringify_json(
                                row_map.get("downstream_column"),
                                MAX_COLUMN_NAME_LENGTH,
                            );
                            if !up_col.is_empty() && !down_col.is_empty() {
                                if let Some(&idx) = edge_index.get(&key) {
                                    query_edges[idx].1.column_mappings.push(ColumnMapping {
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
                            clamp_utf16(&error.message, 200)
                        ));
                    }
                }
                edges.extend(query_edges.into_iter().map(|(_, e)| e));
            }
            Err(error) => {
                warnings.push(format!(
                    "Query lineage was left out (ACCESS_HISTORY is Snowflake Enterprise's): {}",
                    clamp_utf16(&error.message, 200)
                ));
            }
        }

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
        let mut warnings = Vec::new();
        let db_bindings = vec![self.database.clone()];
        let rows = match self
            .api
            .query(
                &build_snowflake_spend_query(true),
                &db_bindings,
                true,
                Some("reading credits per job (QUERY_ATTRIBUTION_HISTORY)"),
            )
            .await
        {
            Ok(rows) => rows,
            Err(attr_err) => match self
                .api
                .query(
                    &build_snowflake_spend_query(false),
                    &db_bindings,
                    true,
                    Some("reading warehouse spend (QUERY_HISTORY)"),
                )
                .await
            {
                Ok(rows) => {
                    warnings.push(format!(
                        "Credits per job were left out (QUERY_ATTRIBUTION_HISTORY could not be read): {}",
                        clamp_utf16(&attr_err.message, 200)
                    ));
                    rows
                }
                Err(error) => {
                    return Ok(SpendRead {
                        jobs: Vec::new(),
                        warnings: vec![format!(
                            "Warehouse spend was left out (SNOWFLAKE.ACCOUNT_USAGE needs IMPORTED PRIVILEGES on the SNOWFLAKE database): {}",
                            clamp_utf16(&error.message, 200)
                        )],
                        is_read: false,
                    });
                }
            },
        };

        let mut written: HashMap<String, Vec<WrittenTableRef>> = HashMap::new();
        if let Ok(w_rows) = self
            .api
            .query(
                &snowflake_written_tables_query(),
                &db_bindings,
                true,
                Some("reading the tables jobs wrote (ACCESS_HISTORY)"),
            )
            .await
        {
            for row_map in w_rows {
                let job_key = stringify_json(row_map.get("job_key"), 200);
                if let (false, Some(table)) = (
                    job_key.is_empty(),
                    read_snowflake_object_name(row_map.get("object_name"), &self.database),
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
        Ok(SpendRead {
            jobs,
            warnings,
            is_read: true,
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let rows = self
            .api
            .query(sql, params, true, Some("running a check"))
            .await?;
        Ok(rows.iter().map(json_map_to_row).collect())
    }

    async fn close(self: Box<Self>) {}
}

impl std::fmt::Debug for SnowflakeSqlApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnowflakeSqlApi")
            .field("account", &self.connection.account)
            .field("database", &self.connection.database)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SnowflakeCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnowflakeCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::rsa::KeySize;
    use ou_security_connectors::testing::{answer, timed_out, FakeApi};
    use std::collections::BTreeMap;

    fn test_pem() -> Result<String, &'static str> {
        let key_pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa gen")?;
        let pkcs8 = key_pair.as_der().map_err(|_| "pkcs8")?;
        let b64 = STANDARD.encode(pkcs8.as_ref());
        Ok(normalize_pem(&format!(
            "-----BEGIN PRIVATE KEY----- {b64} -----END PRIVATE KEY-----"
        )))
    }

    #[test]
    fn builds_valid_snowflake_jwt_and_fingerprint() -> Result<(), Box<dyn std::error::Error>> {
        let pem = test_pem()?;
        let conn = read_snowflake_connection(
            &json!({
                "account": "xy12345.us-east-1.snowflakecomputing.com",
                "user": "reader",
                "privateKey": pem,
                "database": "ANALYTICS",
                "warehouse": "COMPUTE_WH",
            })
            .to_string(),
        )?;
        assert_eq!(conn.account, "xy12345.us-east-1");
        assert_eq!(get_token_account(&conn.account), "XY12345");
        let fp = get_public_key_fingerprint(&conn.private_key)?;
        assert!(fp.starts_with("SHA256:"));
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.to_utc();
        let jwt = build_snowflake_token(&conn, now)?;
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1])?;
        let payload: Value = serde_json::from_slice(&payload_bytes)?;
        assert_eq!(payload["sub"], "XY12345.READER");
        assert_eq!(payload["iss"], format!("XY12345.READER.{fp}"));
        Ok(())
    }

    #[test]
    fn parses_snowflake_column_types_and_identifiers() {
        assert_eq!(
            read_snowflake_column_type(Some(&json!(
                r#"{"type":"FIXED","precision":18,"scale":2,"nullable":false}"#
            ))),
            ("NUMBER(18,2)".to_string(), false)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(
                r#"{"type":"TEXT","length":255,"nullable":true}"#
            ))),
            ("VARCHAR(255)".to_string(), true)
        );
        assert_eq!(snowflake_identifier("ORDERS"), "ORDERS");
        assert_eq!(snowflake_identifier("my orders"), "\"my orders\"");
    }

    #[test]
    fn debug_redacts_private_key() {
        let conn = SnowflakeConnection {
            account: "xy12345.us-east-1".to_string(),
            user: "reader".to_string(),
            private_key: "SUPER_SECRET_PEM_KEY_SENTINEL".to_string(),
            database: "ANALYTICS".to_string(),
            warehouse: Some("COMPUTE_WH".to_string()),
            role: Some("READER".to_string()),
        };
        let rendered = format!("{conn:?}");
        assert!(rendered.contains("xy12345.us-east-1"));
        assert!(!rendered.contains("SUPER_SECRET_PEM_KEY_SENTINEL"));
    }

    #[tokio::test]
    async fn covers_snowflake_url_parsing_polling_partitions_errors_and_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pem = test_pem()?;
        let pem_b64 = STANDARD.encode(pem.as_bytes());
        let url_str = format!(
            "snowflake://reader@myorg-acct/ANALYTICS?warehouse=WH1&role=RO&private_key={}",
            url::form_urlencoded::byte_serialize(pem_b64.as_bytes()).collect::<String>()
        );
        let from_u = read_snowflake_connection(&url_str)?;
        assert_eq!(from_u.account, "myorg-acct");
        assert_eq!(from_u.warehouse.as_deref(), Some("WH1"));
        assert_eq!(from_u.role.as_deref(), Some("RO"));

        // Validation & PEM normalization edge cases.
        assert_eq!(normalize_pem("not a pem"), "not a pem");
        assert_eq!(normalize_pem("-----BEGIN bad-----"), "-----BEGIN bad-----");
        assert_eq!(
            normalize_pem("-----BEGIN PRIVATE KEY-----no-end"),
            "-----BEGIN PRIVATE KEY-----no-end"
        );
        assert!(read_snowflake_connection("plain").is_err());
        assert!(read_snowflake_connection(r#"{"account":"https://a.snowflakecomputing.com","user":"","database":"D","privateKey":"PRIVATE KEY"}"#).is_err());
        assert!(read_snowflake_connection(
            r#"{"account":"http://acct","user":"u","database":"D","privateKey":"none"}"#
        )
        .is_err());
        assert!(parse_rsa_key("invalid pem").is_err());

        // Classify, describe, table kind, column types, object parts, spend query without attribution.
        assert!(classify_snowflake_answer(&HttpResponse::new(429, "", BTreeMap::new())).is_some());
        assert!(classify_snowflake_answer(&HttpResponse::new(503, "", BTreeMap::new())).is_some());
        assert!(classify_snowflake_answer(&HttpResponse::new(502, "", BTreeMap::new())).is_some());
        assert!(classify_snowflake_answer(&HttpResponse::new(200, "", BTreeMap::new())).is_none());
        assert_eq!(
            describe_snowflake_statement("SHOW TABLES IN DB"),
            "running SHOW TABLES"
        );
        assert_eq!(describe_snowflake_statement("SELECT 1"), "running a query");
        assert_eq!(
            read_snowflake_table_kind(&serde_json::from_value(json!({"kind":"TEMPORARY"}))?),
            None
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"REAL"}"#))),
            ("FLOAT".to_string(), true)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"TEXT"}"#))),
            ("VARCHAR".to_string(), true)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!("{}"))),
            ("UNKNOWN".to_string(), true)
        );
        assert_eq!(
            read_snowflake_object_name(Some(&json!("OTHER.S.T")), "DB"),
            None
        );
        assert_eq!(
            read_snowflake_object_parts(Some(&json!("OTHER.S.T")), "DB"),
            Some(("OTHER".to_string(), "S".to_string(), "T".to_string()))
        );
        assert_eq!(read_snowflake_object_parts(Some(&json!("bad")), "DB"), None);
        assert!(build_snowflake_spend_query(false).contains("NULL AS credits"));
        assert!(read_spend_row(&Map::new(), Vec::new()).is_none());

        // SnowflakeSqlApi: 202 polling -> 200 with 2 partitions, 400 error with Query ID,
        // missing warehouse refusal, and transport error!
        let sf_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("partition=1") {
                return Ok(answer(200, &json!({"data": [["row2"]]})));
            }
            if req.url.contains("/api/v2/statements/h-poll") {
                return Ok(answer(
                    200,
                    &json!({
                        "statementHandle": "h-poll",
                        "resultSetMetaData": {
                            "rowType": [{"name": "c"}],
                            "partitionInfo": [{}, {}]
                        },
                        "data": [["row1"]]
                    }),
                ));
            }
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("ASYNC_POLL") {
                Ok(answer(202, &json!({"statementHandle": "h-poll"})))
            } else if body.contains("NO_HANDLE") {
                Ok(answer(202, &json!({})))
            } else if body.contains("ERR_SQL") {
                Ok(answer(
                    422,
                    &json!({"code": "001003", "message": "syntax err", "statementHandle": "01ab-cd"}),
                ))
            } else {
                Err(timed_out())
            }
        });
        let mut api = SnowflakeSqlApi::new(from_u.clone(), sf_mock);
        api.skip_poll_sleep = true;
        api.retry = api.retry.without_sleep();
        assert!(format!("{api:?}").contains("myorg-acct"));
        let rows = api
            .query("SELECT ASYNC_POLL", &["p".into()], true, None)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(rows.len(), 2);
        assert!(api
            .query("SELECT NO_HANDLE", &[], false, None)
            .await
            .is_err());
        assert!(api.query("SELECT ERR_SQL", &[], false, None).await.is_err());
        assert!(api.query("SELECT TIMEOUT", &[], false, None).await.is_err());

        // No warehouse errors when use_warehouse = true.
        let mut no_wh = SnowflakeConnection {
            warehouse: None,
            ..from_u
        };
        no_wh.role = None;
        let mut api_no_wh =
            SnowflakeSqlApi::new(no_wh, FakeApi::new(|_, _| Ok(answer(200, &json!({})))));
        assert!(api_no_wh.query("SELECT 1", &[], true, None).await.is_err());
        Ok(())
    }

    fn sf_rows(cols: &[&str], rows: Vec<Vec<&str>>) -> HttpResponse {
        answer(
            200,
            &json!({
                "statementHandle": "h-1",
                "resultSetMetaData": {
                    "rowType": cols.iter().map(|c| json!({"name": c})).collect::<Vec<_>>()
                },
                "data": rows
            }),
        )
    }

    #[tokio::test]
    async fn snowflake_catalog_read_lineage_spend_aggregate_and_fallbacks_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pem = test_pem()?;
        let conn_json = json!({
            "account": "xy12345.us-east-1",
            "user": "reader",
            "database": "ANALYTICS",
            "warehouse": "WH1",
            "privateKey": pem,
        })
        .to_string();

        // Pure helper edge cases: read_spend_row, read_snowflake_object_name, column defaults.
        let mut spend_map = Map::new();
        spend_map.insert("job_key".into(), json!("jk-1"));
        spend_map.insert("query_tag".into(), json!("team:data-eng"));
        spend_map.insert("user_name".into(), json!("dbt_bot"));
        spend_map.insert("query_type".into(), json!("MERGE"));
        spend_map.insert("warehouse_name".into(), json!("WH1"));
        spend_map.insert("runs".into(), json!("12"));
        spend_map.insert("failed_runs".into(), json!("1"));
        spend_map.insert("credits".into(), json!("4.5"));
        spend_map.insert("bytes_billed".into(), json!("1024"));
        spend_map.insert("seconds_since_last_run".into(), json!("60"));
        let spend_item = read_spend_row(
            &spend_map,
            vec![WrittenTableRef {
                schema: "PUBLIC".into(),
                table: "ORDERS".into(),
            }],
        )
        .ok_or("expected spend row")?;
        assert_eq!(spend_item.job_key, "jk-1");
        assert_eq!(spend_item.runs, 12);
        assert_eq!(
            read_snowflake_object_name(Some(&json!("ANALYTICS.PUBLIC.ORDERS")), "ANALYTICS"),
            Some(WrittenTableRef {
                schema: "PUBLIC".into(),
                table: "ORDERS".into(),
            })
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"FIXED"}"#))),
            ("NUMBER(38,0)".to_string(), true)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"BOOLEAN"}"#))),
            ("BOOLEAN".to_string(), true)
        );
        assert_eq!(
            read_snowflake_table_kind(&serde_json::from_value(json!({"kind": "TABLE"}))?),
            Some("Table")
        );

        // Full happy-path catalog session covering read, read_lineage, read_spend, read_aggregate, close.
        let mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("SHOW SCHEMAS") {
                Ok(sf_rows(&["name"], vec![vec!["PUBLIC"]]))
            } else if body.contains("SHOW TABLES") {
                Ok(sf_rows(
                    &["schema_name", "name", "kind", "rows", "bytes"],
                    vec![
                        vec!["PUBLIC", "ORDERS", "TABLE", "100", "4096"],
                        vec!["INFORMATION_SCHEMA", "SKIP", "TABLE", "1", "1"],
                    ],
                ))
            } else if body.contains("SHOW VIEWS") {
                Ok(sf_rows(
                    &["schema_name", "name", "is_materialized"],
                    vec![
                        vec!["PUBLIC", "ORDERS_V", "false"],
                        vec!["PUBLIC", "ORDERS_MV", "true"],
                    ],
                ))
            } else if body.contains("SHOW COLUMNS") {
                Ok(sf_rows(
                    &["table_name", "column_name", "data_type"],
                    vec![vec!["ORDERS", "ID", r#"{"type":"FIXED","nullable":false}"#]],
                ))
            } else if body.contains("OBJECT_DEPENDENCIES") {
                Ok(sf_rows(
                    &[
                        "upstream_database",
                        "upstream_schema",
                        "upstream_table",
                        "downstream_schema",
                        "downstream_table",
                    ],
                    vec![vec!["ANALYTICS", "PUBLIC", "ORDERS", "PUBLIC", "ORDERS_V"]],
                ))
            } else if body.contains("baseSources") {
                Ok(sf_rows(
                    &[
                        "upstream_object",
                        "upstream_column",
                        "downstream_object",
                        "downstream_column",
                    ],
                    vec![vec![
                        "ANALYTICS.PUBLIC.ORDERS",
                        "ID",
                        "ANALYTICS.PUBLIC.SUMMARY",
                        "ORDER_ID",
                    ]],
                ))
            } else if body.contains("ACCESS_HISTORY") && body.contains("QUERY_HISTORY") {
                Ok(sf_rows(
                    &["job_key", "object_name"],
                    vec![vec!["jk-1", "ANALYTICS.PUBLIC.SUMMARY"]],
                ))
            } else if body.contains("ACCESS_HISTORY") {
                Ok(sf_rows(
                    &[
                        "upstream_object",
                        "downstream_object",
                        "seconds_since_seen",
                        "seen_by",
                    ],
                    vec![vec![
                        "ANALYTICS.PUBLIC.ORDERS",
                        "ANALYTICS.PUBLIC.SUMMARY",
                        "30",
                        "dbt",
                    ]],
                ))
            } else if body.contains("QUERY_ATTRIBUTION_HISTORY") {
                Ok(sf_rows(
                    &[
                        "job_key",
                        "query_tag",
                        "query_type",
                        "user_name",
                        "warehouse_name",
                        "runs",
                        "failed_runs",
                        "credits",
                        "seconds_since_last_run",
                    ],
                    vec![vec![
                        "jk-1", "etl", "INSERT", "dbt", "WH1", "5", "0", "1.25", "40",
                    ]],
                ))
            } else {
                Ok(sf_rows(&["cnt"], vec![vec!["7"]]))
            }
        });

        let mut catalog = SnowflakeCatalog::open(&conn_json, mock)
            .await
            .map_err(EngineError::into_message)?;
        let opts = TableHealthCollectOptions {
            query_history_lookback_in_seconds: 3600,
            ..TableHealthCollectOptions::new()
        };
        let cat_read = catalog
            .read(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(cat_read.tables.len(), 3);
        assert_eq!(cat_read.columns.len(), 1);
        let lin = catalog
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(lin.edges.len(), 2);
        let spend = catalog
            .read_spend(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(spend.is_read);
        assert_eq!(spend.jobs.len(), 1);
        let agg = catalog
            .read_aggregate("SELECT COUNT(*) AS cnt FROM PUBLIC.ORDERS", &[], None)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(agg.len(), 1);

        // Zero lookback early returns & non-JSON error warnings path.
        let zero_opts = TableHealthCollectOptions {
            query_history_lookback_in_seconds: 0,
            ..TableHealthCollectOptions::new()
        };
        assert!(catalog
            .read_lineage(&zero_opts)
            .await
            .map_err(EngineError::into_message)?
            .edges
            .is_empty());
        assert!(catalog
            .read_spend(&zero_opts)
            .await
            .map_err(EngineError::into_message)?
            .jobs
            .is_empty());
        Box::new(catalog).close().await;

        // Error-warning paths: SHOW VIEWS fails, SHOW COLUMNS fails, attribution fails -> falls back to QUERY_HISTORY.
        let warn_mock: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            let body = match &req.body {
                Some(ou_security_connectors::transport::HttpBody::Text(s)) => s.as_str(),
                _ => "",
            };
            if body.contains("SHOW SCHEMAS") {
                Ok(sf_rows(&["name"], vec![vec!["PUBLIC"]]))
            } else if body.contains("SHOW TABLES") {
                Ok(sf_rows(
                    &["schema_name", "name", "kind"],
                    vec![vec!["PUBLIC", "T1", "TABLE"]],
                ))
            } else if body.contains("QUERY_ATTRIBUTION_HISTORY") {
                Ok(HttpResponse::new(
                    500,
                    "plain text failure",
                    BTreeMap::new(),
                ))
            } else if body.contains("QUERY_HISTORY") && !body.contains("ACCESS_HISTORY") {
                Ok(sf_rows(&["job_key", "runs"], vec![vec!["jk-2", "2"]]))
            } else {
                Ok(HttpResponse::new(403, "denied", BTreeMap::new()))
            }
        });
        let mut warn_cat = SnowflakeCatalog::open(&conn_json, warn_mock)
            .await
            .map_err(EngineError::into_message)?;
        warn_cat.api.retry = warn_cat.api.retry.without_sleep();
        let warn_read = warn_cat
            .read(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(warn_read.warnings.len() >= 2);
        let warn_lin = warn_cat
            .read_lineage(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(warn_lin.warnings.len() >= 2);
        let warn_spend = warn_cat
            .read_spend(&opts)
            .await
            .map_err(EngineError::into_message)?;
        assert!(!warn_spend.warnings.is_empty());
        Ok(())
    }
}
