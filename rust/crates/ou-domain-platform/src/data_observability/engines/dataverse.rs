//! Microsoft Dataverse Web API and read-only TDS SQL endpoint collector (Node's
//! `DataverseApi.ts` and `DataverseCatalog` in `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Each collection reads:
//! - table definitions (`EntityDefinitions`), with server-error fallback to 20-at-a-time groups
//!   and custom tables;
//! - daily snapshot row counts (`RetrieveTotalRecordCount`, 50 tables/call, isolated by
//!   error-named table or halving);
//! - newest row timestamp (`modifiedon`, else `createdon`, 4-way concurrency);
//! - hourly column definitions (`EntityDefinitions?$expand=Attributes`, 20 tables/call, isolated
//!   by error-named table or one-by-one);
//! - data checks lazily over the read-only TDS SQL endpoint (port 1433, falling back to 5558)
//!   with Entra ID bearer token authentication and inlined `N'...'` parameters.

use crate::data_observability::asset_facts::{asset_kind, data_table_key, DataAssetColumn};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::dataverse_tables::{
    read_watched_dataverse_tables, MAX_WATCHED_DATAVERSE_TABLES,
};
use crate::data_observability::engines::http::{
    as_sentence, describe_failed_answer, first_line_of, read_body_text, redact_answer,
    retry_after_seconds, with_attempts, DataSourceHttpRetry, EngineError, EngineErrorInner,
    FailedAnswer, HttpRetryVerdict, MAX_PROVIDER_MESSAGE_LENGTH,
};
use crate::data_observability::engines::sql_server::{tiberius_row, DATAVERSE_SQL_TIMEOUT};
use crate::data_observability::engines::{
    read_lookback, seconds_since, CatalogRead, CatalogSession, RawColumn, RawTable, UnwatchedTable,
    APPLICATION_NAME, CONNECT_TIMEOUT, MAX_COLUMN_NAME_LENGTH, MAX_COLUMN_TYPE_LENGTH,
};
use crate::data_observability::js::{clamp_utf16, is_js_white_space, js_trim};
use crate::data_observability::skipped_tables::{
    fingerprint_of, SkippedTable, SkippedTableMemory, SkippedTableRead,
};
use crate::data_observability::table_health::{
    is_excluded, read_exclusions, TableHealthCollectOptions,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use http::Method;
use ou_database_agent::js::{is_js_uuid, js_number};
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tiberius::{AuthMethod, Client as TdsClient, Config as TdsConfig, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

/// Schema name used for Dataverse tables (`dbo`).
pub const DATAVERSE_SCHEMA: &str = "dbo";
const WEB_API_PATH: &str = "/api/data/v9.2";
pub const DATAVERSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
pub const DATAVERSE_SQL_PORTS: [u16; 2] = [1433, 5558];
pub const DATAVERSE_TABLES_PER_COUNT: usize = 50;
pub const DATAVERSE_TABLES_PER_COLUMN_READ: usize = 20;
pub const DATAVERSE_TABLES_PER_DEFINITION_READ: usize = 20;
const DATAVERSE_PARALLEL_READS: usize = 4;
const MAX_TABLES_FAILED_IN_A_ROW: usize = 3;
const MAX_LIST_PAGES: usize = 100;
const MAX_NAME_IN_ERROR_LENGTH: usize = 60;
const MAX_TABLES_NAMED_IN_WARNING: usize = 5;
const MAX_DATAVERSE_REASON_LENGTH: usize = 240;
const MAX_DATAVERSE_OUTAGES_IN_A_ROW: usize = 3;

const DEFINITION_PROPERTIES: &str =
    "LogicalName,EntitySetName,TableType,IsCustomEntity,IsIntersect,IsPrivate,IsLogicalEntity,IsActivityParty,IsBPFEntity";
const COLUMN_EXPANSION: &str =
    "Attributes($select=LogicalName,AttributeType,AttributeTypeName,AttributeOf,IsValidForRead,RequiredLevel,ColumnNumber)";

/// Core Dataverse / Dynamics 365 business tables watched by default (`DATAVERSE_CORE_TABLES`).
pub const DATAVERSE_CORE_TABLES: [&str; 14] = [
    "account",
    "contact",
    "lead",
    "opportunity",
    "quote",
    "salesorder",
    "invoice",
    "product",
    "incident",
    "email",
    "phonecall",
    "appointment",
    "task",
    "annotation",
];

const RETRYABLE_STATUS_CODES: [u16; 6] = [408, 429, 500, 502, 503, 504];

/// `encodeURIComponent` ASCII set.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Parsed Dataverse connection (`DataverseConnection`).
#[derive(Clone)]
pub struct DataverseConnection {
    pub host: String,
    pub tenant_id: Option<String>,
    pub client_id: String,
    pub client_secret: String,
    pub tables: Vec<String>,
    pub sql_port: Option<u16>,
}

impl std::fmt::Debug for DataverseConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseConnection")
            .field("host", &self.host)
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .field("tables", &self.tables)
            .field("sql_port", &self.sql_port)
            .finish_non_exhaustive()
    }
}

/// One watched Dataverse table (`DataverseTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataverseTable {
    pub logical_name: String,
    pub entity_set_name: String,
    pub table_type: String,
}

/// Result of selecting watched Dataverse tables (`DataverseTableSelection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataverseTableSelection {
    pub tables: Vec<DataverseTable>,
    pub unknown_names: Vec<String>,
    pub unwatched_names: Vec<String>,
}

/// Tables a read skipped and Dataverse's answer (`DataverseSkippedTables`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataverseSkippedTables {
    pub logical_names: Vec<String>,
    pub reason: String,
}

/// Outcome of a grouped Dataverse read (`DataverseTablesRead`).
#[derive(Debug, Clone)]
pub struct DataverseTablesRead<T> {
    pub result: T,
    pub skipped: Vec<DataverseSkippedTables>,
    pub throttle: Option<EngineError>,
}

fn is_logical_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 128
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_organization_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    let is_end = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    bytes.len() <= 63
        && is_end(bytes.first())
        && is_end(bytes.last())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_tenant(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

/// Returns the Entra ID authority host for a Dataverse environment host (`getDataverseAuthority`).
pub fn get_dataverse_authority(host: &str) -> Option<&'static str> {
    let lower = host.to_lowercase();
    if let Some(before) = lower.strip_suffix(".dynamics.com") {
        let (org, region) = before.rsplit_once('.')?;
        let digits = region.strip_prefix("crm")?;
        if digits.len() <= 3
            && digits.bytes().all(|b| b.is_ascii_digit())
            && is_organization_label(org)
        {
            return Some("login.microsoftonline.com");
        }
        return None;
    }
    if let Some(org) = lower.strip_suffix(".crm.microsoftdynamics.us") {
        return is_organization_label(org).then_some("login.microsoftonline.us");
    }
    if let Some(org) = lower.strip_suffix(".crm.appsplatform.us") {
        return is_organization_label(org).then_some("login.microsoftonline.us");
    }
    if let Some(org) = lower.strip_suffix(".crm.dynamics.cn") {
        return is_organization_label(org).then_some("login.chinacloudapi.cn");
    }
    None
}

/// Returns the organization name from a Dataverse host (`getDataverseOrganization`).
pub fn get_dataverse_organization(host: &str) -> &str {
    host.split('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(host)
}

fn read_host(value: &str) -> String {
    let text = js_trim(value);
    let lower = text.to_ascii_lowercase();
    let without_scheme = if lower.starts_with("https://") {
        &text[8..]
    } else if lower.starts_with("http://") {
        &text[7..]
    } else {
        text
    };
    let host = without_scheme
        .find(['/', '?', '#'])
        .map_or(without_scheme, |end| &without_scheme[..end]);
    let host = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    host.to_lowercase()
}

fn connection_string_pairs(value: &str) -> Map<String, Value> {
    let mut pairs = Map::new();
    let mut rest = value;
    while let Some(equals) = rest.find('=') {
        let key = js_trim(&rest[..equals]).to_lowercase();
        let after = rest[equals + 1..].trim_start_matches(' ');
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
        let item;
        if let Some(quote) = quote {
            let inner = &after[1..];
            let close = inner.find(quote).unwrap_or(inner.len());
            item = inner[..close].to_string();
            rest = inner[close..]
                .find(';')
                .map_or("", |semicolon| &inner[close + semicolon + 1..]);
        } else {
            let semicolon = after.find(';').unwrap_or(after.len());
            item = js_trim(&after[..semicolon]).to_string();
            rest = after.get(semicolon + 1..).unwrap_or_default();
        }
        if !key.is_empty() {
            pairs.insert(key, Value::String(item));
        }
    }
    pairs
}

fn first_of<'a>(raw: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|k| raw.get(*k))
        .find(|v| !v.is_null() && v.as_str() != Some(""))
}

fn read_text_bounded(value: Option<&Value>, max: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| clamp_utf16(js_trim(s), max).into_owned())
        .unwrap_or_default()
}

fn read_tables_list(value: Option<&Value>) -> Result<Vec<String>, EngineError> {
    let names: Vec<&str> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text
            .split(|c: char| is_js_white_space(c) || c == ',')
            .collect(),
        _ => Vec::new(),
    };
    let mut tables = Vec::new();
    for name in names {
        let table = clamp_utf16(js_trim(name), 200).to_lowercase();
        if table.is_empty() {
            continue;
        }
        if !is_logical_name(&table) {
            return Err(EngineError::plain(format!(
                "\"{}\" is not a table's logical name. Name tables to watch by their logical names, such as msdyn_workorder.",
                clamp_utf16(&table, 60)
            )));
        }
        if !tables.contains(&table) {
            tables.push(table);
        }
    }
    if tables.len() > MAX_WATCHED_DATAVERSE_TABLES {
        return Err(EngineError::plain(format!(
            "The connection names {} tables: name at most {MAX_WATCHED_DATAVERSE_TABLES}.",
            tables.len()
        )));
    }
    Ok(tables)
}

/// Parses a Dataverse JSON or `AuthType=ClientSecret;...` connection string
/// (`readDataverseConnection`).
pub fn read_dataverse_connection(value: &str) -> Result<DataverseConnection, EngineError> {
    let text = js_trim(value);
    let mut raw = Map::new();
    if text.starts_with('{') {
        if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(text) {
            raw = parsed;
        }
    } else if text.contains('=') {
        let pairs = connection_string_pairs(text);
        let auth_type = read_text_bounded(pairs.get("authtype"), 2_000).to_lowercase();
        if !auth_type.is_empty() && auth_type != "clientsecret" {
            return Err(EngineError::plain(format!(
                "OneUptime signs in to Dataverse as an application: use AuthType=ClientSecret, not {}.",
                clamp_utf16(&auth_type, 40)
            )));
        }
        for (name, keys) in [
            ("environmentUrl", &["url", "serviceuri", "server"][..]),
            ("tenantId", &["tenantid", "tenant"]),
            ("clientId", &["clientid", "appid", "applicationid"]),
            ("clientSecret", &["clientsecret", "secret"]),
            ("tables", &["tables"]),
            ("sqlPort", &["sqlport"]),
        ] {
            if let Some(found) = first_of(&pairs, keys) {
                raw.insert(name.to_string(), found.clone());
            }
        }
    }

    let host = read_host(&read_text_bounded(
        first_of(
            &raw,
            &[
                "environmentUrl",
                "url",
                "environment",
                "organizationUrl",
                "resource",
                "host",
            ],
        ),
        2_000,
    ));
    if host.is_empty() || get_dataverse_authority(&host).is_none() {
        return Err(EngineError::plain(
            "The Dataverse connection needs the environment's URL, such as https://contoso.crm.dynamics.com.",
        ));
    }

    let tenant_id = read_text_bounded(first_of(&raw, &["tenantId", "tenant"]), 200);
    if !tenant_id.is_empty() && !is_tenant(&tenant_id) {
        return Err(EngineError::plain(
            "The Dataverse connection's tenantId must be the tenant's ID or domain, such as contoso.onmicrosoft.com.",
        ));
    }

    let client_id = read_text_bounded(
        first_of(&raw, &["clientId", "client_id", "appId", "applicationId"]),
        200,
    );
    let client_secret = read_text_bounded(
        first_of(&raw, &["clientSecret", "client_secret", "secret"]),
        2_000,
    );
    if !is_js_uuid(&client_id) || client_secret.is_empty() {
        return Err(EngineError::plain(
            "The Dataverse connection needs the app's client ID and client secret, from its app registration in Microsoft Entra ID.",
        ));
    }

    let sql_port = match first_of(&raw, &["sqlPort", "tdsPort"]) {
        None => None,
        Some(port_val) => {
            let num = js_number(Some(port_val));
            if num == 1433.0 {
                Some(1433u16)
            } else if num == 5558.0 {
                Some(5558u16)
            } else {
                return Err(EngineError::plain(
                    "Dataverse's SQL endpoint listens on port 1433 or 5558: leave sqlPort out to try both.",
                ));
            }
        }
    };

    let tables = read_tables_list(raw.get("tables"))?;
    Ok(DataverseConnection {
        host,
        tenant_id: (!tenant_id.is_empty()).then_some(tenant_id),
        client_id: client_id.to_lowercase(),
        client_secret,
        tables,
        sql_port,
    })
}

/// Whether `name` starts with a publisher customization prefix (`^[a-z][a-z0-9]{1,7}_`).
fn has_customization_prefix(name: &str) -> bool {
    let Some(pos) = name.find('_') else {
        return false;
    };
    if !(2..=8).contains(&pos) {
        return false;
    }
    let prefix = &name.as_bytes()[..pos];
    prefix[0].is_ascii_lowercase()
        && prefix[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Whether `name` starts with a Microsoft app prefix (`^(?:ms[a-z0-9]*|adx)_`).
fn has_microsoft_table_prefix(name: &str) -> bool {
    let Some(pos) = name.find('_') else {
        return false;
    };
    let prefix = &name[..pos];
    prefix == "adx"
        || (prefix.starts_with("ms")
            && prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// Whether a custom table belongs to the environment's own publisher (`isOwnCustomDataverseTable`).
pub fn is_own_custom_dataverse_table(definition: &Value) -> bool {
    let logical_name = read_text_bounded(definition.get("LogicalName"), 200).to_lowercase();
    definition.get("IsCustomEntity").and_then(Value::as_bool) == Some(true)
        && has_customization_prefix(&logical_name)
        && !has_microsoft_table_prefix(&logical_name)
}

/// Selects watched, unknown, and unwatched Dataverse tables (`selectDataverseTables`).
pub fn select_dataverse_tables(definitions: &[Value], named: &[String]) -> DataverseTableSelection {
    let wanted: HashSet<&str> = named.iter().map(String::as_str).collect();
    let core: HashSet<&str> = DATAVERSE_CORE_TABLES.iter().copied().collect();
    let mut found: HashSet<String> = HashSet::new();
    let mut tables: Vec<DataverseTable> = Vec::new();
    let mut unwatched: HashSet<String> = HashSet::new();

    for def in definitions {
        let logical_name = read_text_bounded(def.get("LogicalName"), 200).to_lowercase();
        let entity_set_name = read_text_bounded(def.get("EntitySetName"), 200);
        if !is_logical_name(&logical_name)
            || entity_set_name.is_empty()
            || def.get("IsPrivate").and_then(Value::as_bool) == Some(true)
            || def.get("IsLogicalEntity").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let table_type = {
            let t = read_text_bounded(def.get("TableType"), 40);
            if t.is_empty() {
                "Standard".to_string()
            } else {
                t
            }
        };
        let is_named = wanted.contains(logical_name.as_str());
        let is_default = (core.contains(logical_name.as_str())
            || is_own_custom_dataverse_table(def))
            && def.get("IsIntersect").and_then(Value::as_bool) != Some(true)
            && def.get("IsActivityParty").and_then(Value::as_bool) != Some(true)
            && def.get("IsBPFEntity").and_then(Value::as_bool) != Some(true)
            && !table_type.eq_ignore_ascii_case("virtual");

        if !is_named && !is_default {
            unwatched.insert(logical_name);
            continue;
        }
        if !found.insert(logical_name.clone()) {
            continue;
        }
        tables.push(DataverseTable {
            logical_name,
            entity_set_name,
            table_type,
        });
    }

    tables.sort_by(|a, b| a.logical_name.cmp(&b.logical_name));
    let unknown_names = named
        .iter()
        .filter(|name| !found.contains(name.as_str()))
        .cloned()
        .collect();
    let mut unwatched_names: Vec<String> = unwatched
        .into_iter()
        .filter(|name| !found.contains(name))
        .collect();
    unwatched_names.sort();

    DataverseTableSelection {
        tables,
        unknown_names,
        unwatched_names,
    }
}

/// Whether Dataverse tracks a row count snapshot for this table (`isCountedDataverseTable`).
pub fn is_counted_dataverse_table(table: &DataverseTable) -> bool {
    matches!(
        table.table_type.to_lowercase().as_str(),
        "standard" | "activity"
    )
}

fn is_sql_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '#' | '$')
}

/// Inlines `@p0`, `@p1`, ... placeholders as `N'...'` strings outside quoted identifiers, strings,
/// and SQL comments (`inlineDataverseSqlParameters`).
pub fn inline_dataverse_sql_parameters(
    sql: &str,
    params: &[String],
) -> Result<String, EngineError> {
    if params.is_empty() {
        return Ok(sql.to_string());
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;

    let span_end = |start: usize, close: u8| -> usize {
        let mut cursor = start + 1;
        while cursor < bytes.len() {
            if bytes[cursor] == close {
                if bytes.get(cursor + 1) == Some(&close) {
                    cursor += 2;
                    continue;
                }
                return cursor + 1;
            }
            cursor += 1;
        }
        bytes.len()
    };

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'[' {
            let end = span_end(i, b']');
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if b == b'\'' || b == b'"' {
            let end = span_end(i, b);
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            let end = sql[i..].find('\n').map_or(bytes.len(), |n| i + n);
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = sql[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |n| i + 2 + n + 2);
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }

        let before = sql[..i].chars().next_back();
        if b == b'@' && bytes.get(i + 1) == Some(&b'p') && !before.is_some_and(is_sql_name_char) {
            let mut cursor = i + 2;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            let digits = &sql[i + 2..cursor];
            let after = sql[cursor..].chars().next();
            if !digits.is_empty() && !after.is_some_and(is_sql_name_char) {
                let idx = digits.parse::<usize>().ok();
                let Some(val) = idx.and_then(|n| params.get(n)) else {
                    return Err(EngineError::plain(format!(
                        "The check has no value for @p{digits}."
                    )));
                };
                out.push_str("N'");
                out.push_str(&val.replace('\'', "''"));
                out.push('\'');
                i = cursor;
                continue;
            }
        }

        if let Some(ch) = sql[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    Ok(out)
}

/// Whether an error is table-level (not 401 and has an HTTP status code).
pub fn is_table_level_dataverse_error(err: &EngineError) -> bool {
    err.status_code.is_some_and(|s| s != 401) && !err.is_throttled()
}

/// Whether an error is server-side (`>= 500 || == 408`).
pub fn is_server_side_dataverse_error(err: &EngineError) -> bool {
    err.status_code.is_some_and(|s| s >= 500 || s == 408) && !err.is_throttled()
}

/// Finds the single logical table name referenced as a whole word in `error.reason`
/// (`getTableNamedByDataverseError`).
pub fn get_table_named_by_dataverse_error<'a>(
    error: &EngineError,
    names: &'a [String],
) -> Option<&'a str> {
    let lowered = error.reason_or_message().to_lowercase();
    let words: HashSet<&str> = lowered
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut matched: Option<&str> = None;
    for name in names {
        if words.contains(name.as_str()) {
            if matched.is_some() {
                return None;
            }
            matched = Some(name.as_str());
        }
    }
    matched
}

/// Classifies a Dataverse HTTP response for retry (`classifyDataverseAnswer`).
pub fn classify_dataverse_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status == 429 {
        return Some(HttpRetryVerdict::throttled());
    }
    if RETRYABLE_STATUS_CODES.contains(&response.status) {
        return Some(HttpRetryVerdict::unavailable());
    }
    None
}

fn dataverse_message_of(response: &HttpResponse) -> String {
    let parsed: Option<Value> = serde_json::from_str(&response.body_text).ok();
    let body = parsed.as_ref().and_then(Value::as_object);
    let err_obj = body.and_then(|b| b.get("error")).and_then(Value::as_object);
    let raw = err_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| {
            body.and_then(|b| b.get("error_description"))
                .and_then(Value::as_str)
        })
        .or_else(|| body.and_then(|b| b.get("message")).and_then(Value::as_str))
        .or_else(|| body.and_then(|b| b.get("error")).and_then(Value::as_str))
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
    first_line_of(&raw)
}

fn dataverse_error_code_of(response: &HttpResponse) -> Option<String> {
    let parsed: Value = serde_json::from_str(&response.body_text).ok()?;
    let code = parsed
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)?;
    if code.is_empty() || code.len() > 40 {
        return None;
    }
    let valid_chars = code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if !valid_chars {
        return None;
    }
    let stripped = code
        .strip_prefix("0x")
        .or_else(|| code.strip_prefix("0X"))
        .unwrap_or(code);
    if !stripped.is_empty() && stripped.bytes().all(|b| b == b'0') {
        return None;
    }
    Some(code.to_string())
}

fn extract_guid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for i in 0..=bytes.len() - 36 {
        let candidate = &text[i..i + 36];
        if is_js_uuid(candidate) {
            return Some(candidate.to_lowercase());
        }
    }
    None
}

fn dataverse_request_id_of(response: &HttpResponse) -> Option<String> {
    for name in [
        "x-ms-service-request-id",
        "req_id",
        "x-ms-request-id",
        "request-id",
    ] {
        if let Some(val) = response.header(name) {
            if let Some(guid) = extract_guid(val) {
                return Some(guid);
            }
        }
    }
    None
}

fn extract_tenant_from_challenge(challenge: &str) -> Option<String> {
    let lower = challenge.to_ascii_lowercase();
    let idx = lower.find("authorization_uri=")?;
    let rest = &challenge[idx + "authorization_uri=".len()..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let after_https = rest
        .strip_prefix("https://")
        .or_else(|| rest.strip_prefix("HTTPS://"))?;
    let slash = after_https.find('/')?;
    let after_host = &after_https[slash + 1..];
    let candidate = after_host.get(..36)?;
    is_js_uuid(candidate).then(|| candidate.to_lowercase())
}

fn odata_query(options: &[(&str, &str)]) -> String {
    options
        .iter()
        .map(|(k, v)| format!("{k}={}", utf8_percent_encode(v, URI_COMPONENT)))
        .collect::<Vec<_>>()
        .join("&")
}

fn logical_name_filter(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("LogicalName eq '{n}'"))
        .collect::<Vec<_>>()
        .join(" or ")
}

#[derive(Clone)]
struct CachedToken {
    value: String,
    expires_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsolateMode {
    OneByOne,
    InHalves,
}

/// Dataverse Web API client (`DataverseApi`).
pub struct DataverseApi {
    connection: DataverseConnection,
    retry: DataSourceHttpRetry,
    tenant_id: Option<String>,
    access_token: Option<CachedToken>,
}

impl DataverseApi {
    pub fn new(connection: DataverseConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        let tenant_id = connection.tenant_id.clone();
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_dataverse_answer, "Dataverse"),
            tenant_id,
            access_token: None,
        }
    }

    pub fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    pub fn host(&self) -> &str {
        &self.connection.host
    }

    pub fn named_tables(&self) -> &[String] {
        &self.connection.tables
    }

    pub fn client_id(&self) -> &str {
        &self.connection.client_id
    }

    pub fn sql_ports(&self) -> Vec<u16> {
        match self.connection.sql_port {
            Some(port) => vec![port],
            None => DATAVERSE_SQL_PORTS.to_vec(),
        }
    }

    fn environment_url(&self) -> String {
        format!("https://{}", self.connection.host)
    }

    fn secrets(&self) -> Vec<String> {
        let mut s = vec![self.connection.client_secret.clone()];
        if let Some(tok) = &self.access_token {
            s.push(tok.value.clone());
        }
        s
    }

    fn failure(&self, response: &HttpResponse, operation: &str, attempts: usize) -> EngineError {
        let status_code = response.status;
        let error_code = dataverse_error_code_of(response);
        let request_id = dataverse_request_id_of(response);
        let msg = dataverse_message_of(response);
        let secrets = self.secrets();
        let (message, reason) = describe_failed_answer(&FailedAnswer {
            provider: "Dataverse",
            status_code,
            error_code: error_code.as_deref(),
            operation,
            message: &msg,
            attempts,
            request_id: request_id.as_deref(),
            request_id_label: None,
            refused_who: Some("the app"),
            refused_advice: Some(
                "Add it to the environment as an application user, with a security role that may read the tables.",
            ),
            is_refusal: matches!(status_code, 401 | 403),
            secrets: &secrets,
            busy: None,
        });
        EngineError::new(EngineErrorInner {
            message,
            reason: Some(reason),
            status_code: Some(status_code),
            error_code,
            request_id,
            attempts,
            busy: None,
            throttled_retry_after_seconds: None,
            is_network: false,
            is_login_refused: false,
        })
    }

    /// Discovers or returns the Entra ID tenant ID (`getTenantId`).
    pub async fn get_tenant_id(&mut self) -> Result<String, EngineError> {
        if let Some(tid) = &self.tenant_id {
            return Ok(tid.clone());
        }
        let url = format!("{}{WEB_API_PATH}/", self.environment_url());
        let exchange = self
            .retry
            .exchange(true, false, |_| {
                let url = url.clone();
                async move {
                    let req = HttpRequest::new(Method::GET, url, DATAVERSE_REQUEST_TIMEOUT)
                        .header("Accept", "application/json");
                    Ok(req)
                }
            })
            .await?;

        let challenge = exchange
            .response
            .header("www-authenticate")
            .unwrap_or_default();
        if let Some(tenant) = extract_tenant_from_challenge(challenge) {
            self.tenant_id = Some(tenant.clone());
            return Ok(tenant);
        }
        if RETRYABLE_STATUS_CODES.contains(&exchange.response.status) {
            return Err(self.failure(
                &exchange.response,
                "asking which tenant the environment is in",
                exchange.attempts,
            ));
        }
        Err(EngineError::plain(
            "Dataverse did not say which Microsoft Entra ID tenant the environment is in: add tenantId to the connection.",
        ))
    }

    /// Obtains and caches an Entra ID OAuth2 bearer token (`getAccessToken`).
    pub async fn get_access_token(&mut self) -> Result<String, EngineError> {
        let now_ms = Utc::now().timestamp_millis();
        if let Some(tok) = &self.access_token {
            if tok.expires_at_ms - 60_000 > now_ms {
                return Ok(tok.value.clone());
            }
        }
        let authority = get_dataverse_authority(&self.connection.host).ok_or_else(|| {
            EngineError::plain("The Dataverse connection needs a valid Dataverse environment URL.")
        })?;
        let tenant_id = self.get_tenant_id().await?;
        let token_url = format!(
            "https://{authority}/{}/oauth2/v2.0/token",
            utf8_percent_encode(&tenant_id, URI_COMPONENT)
        );
        let client_id = self.connection.client_id.clone();
        let client_secret = self.connection.client_secret.clone();
        let scope = format!("{}/.default", self.environment_url());

        let exchange = self
            .retry
            .exchange(true, false, |_| {
                let token_url = token_url.clone();
                let client_id = client_id.clone();
                let client_secret = client_secret.clone();
                let scope = scope.clone();
                async move {
                    let mut req =
                        HttpRequest::new(Method::POST, token_url, DATAVERSE_REQUEST_TIMEOUT)
                            .header("Accept", "application/json");
                    req.body = Some(HttpBody::Form(vec![
                        ("grant_type".to_string(), "client_credentials".to_string()),
                        ("client_id".to_string(), client_id),
                        ("client_secret".to_string(), client_secret),
                        ("scope".to_string(), scope),
                    ]));
                    Ok(req)
                }
            })
            .await?;

        let parsed: Value =
            serde_json::from_str(&exchange.response.body_text).unwrap_or(Value::Null);
        let token = read_text_bounded(parsed.get("access_token"), 20_000);
        if exchange.response.status >= 400 || token.is_empty() {
            let raw_msg = dataverse_message_of(&exchange.response);
            let fallback = if raw_msg.is_empty() {
                "no token was given".to_string()
            } else {
                raw_msg
            };
            let redacted = redact_answer(&fallback, &self.secrets());
            let clamped = clamp_utf16(&redacted, MAX_PROVIDER_MESSAGE_LENGTH);
            let is_outage = RETRYABLE_STATUS_CODES.contains(&exchange.response.status);
            let verb = if is_outage {
                "could not sign the app in"
            } else {
                "refused the app"
            };
            return Err(EngineError::plain(with_attempts(
                &format!(
                    "Microsoft Entra ID {verb} ({}): {}",
                    exchange.response.status,
                    as_sentence(&clamped)
                ),
                exchange.attempts,
            )));
        }
        let lifetime = parsed
            .get("expires_in")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .filter(|&n| n > 0)
            .unwrap_or(3600);
        self.access_token = Some(CachedToken {
            value: token.clone(),
            expires_at_ms: Utc::now().timestamp_millis() + lifetime * 1000,
        });
        Ok(token)
    }

    fn is_own_page(&self, link: &str) -> bool {
        let Ok(url) = url::Url::parse(link) else {
            return false;
        };
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(&self.connection.host))
            && url.path().starts_with(&format!("{WEB_API_PATH}/"))
    }

    async fn read_json(
        &mut self,
        target: &str,
        operation: &str,
    ) -> Result<(Value, HttpResponse), EngineError> {
        let url = if target.starts_with("https://") {
            target.to_string()
        } else {
            format!("{}{WEB_API_PATH}{target}", self.environment_url())
        };
        let token = self.get_access_token().await?;
        let exchange = self
            .retry
            .exchange(true, true, |_| {
                let url = url.clone();
                let token = token.clone();
                async move {
                    let req = HttpRequest::new(Method::GET, url, DATAVERSE_REQUEST_TIMEOUT)
                        .header("Authorization", format!("Bearer {token}"))
                        .header("Accept", "application/json")
                        .header("OData-MaxVersion", "4.0")
                        .header("OData-Version", "4.0")
                        .header("If-None-Match", "null");
                    Ok(req)
                }
            })
            .await?;

        let response = exchange.response;
        if response.status == 429 {
            return Err(EngineError::throttled(retry_after_seconds(
                &response,
                Utc::now().timestamp_millis(),
            )));
        }
        if !(200..300).contains(&response.status) {
            return Err(self.failure(&response, operation, exchange.attempts));
        }
        let body: Value =
            serde_json::from_str(&response.body_text).unwrap_or(Value::Object(Map::new()));
        Ok((body, response))
    }

    async fn read_list(&mut self, path: &str, operation: &str) -> Result<Vec<Value>, EngineError> {
        let mut rows = Vec::new();
        let mut target = path.to_string();
        for page in 1..=MAX_LIST_PAGES {
            let (body, response) = self.read_json(&target, operation).await?;
            let Some(values) = body.get("value").and_then(Value::as_array) else {
                let raw_body = read_body_text(&response.body_text);
                let snippet = clamp_utf16(&raw_body, 80);
                let tail = if snippet.is_empty() {
                    "an empty body.".to_string()
                } else {
                    as_sentence(&snippet)
                };
                return Err(EngineError::new(EngineErrorInner {
                    message: format!(
                        "Dataverse answered {} while {operation}, but with no list of results: {tail}",
                        response.status
                    ),
                    reason: Some(format!(
                        "Dataverse answered {}, but with no list of results.",
                        response.status
                    )),
                    status_code: Some(response.status),
                    error_code: None,
                    request_id: dataverse_request_id_of(&response),
                    attempts: 1,
                    busy: None,
                    throttled_retry_after_seconds: None,
                    is_network: false,
                    is_login_refused: false,
                }));
            };
            for item in values {
                if item.is_object() {
                    rows.push(item.clone());
                } else {
                    rows.push(Value::Object(Map::new()));
                }
            }
            let next = read_text_bounded(body.get("@odata.nextLink"), 8_000);
            if next.is_empty() {
                return Ok(rows);
            }
            if page >= MAX_LIST_PAGES || !self.is_own_page(&next) {
                return Err(EngineError::new(EngineErrorInner {
                    message: format!(
                        "Dataverse named a next page OneUptime does not follow while {operation}: the list was not read whole."
                    ),
                    reason: Some(
                        "Dataverse named a next page OneUptime does not follow.".to_string(),
                    ),
                    status_code: Some(response.status),
                    error_code: None,
                    request_id: dataverse_request_id_of(&response),
                    attempts: 1,
                    busy: None,
                    throttled_retry_after_seconds: None,
                    is_network: false,
                    is_login_refused: false,
                }));
            }
            target = next;
        }
        Ok(rows)
    }

    async fn read_in_groups<T, F>(
        &mut self,
        names: Vec<String>,
        group_size: usize,
        isolate: IsolateMode,
        mut read_fn: F,
        mut merge: impl FnMut(T),
    ) -> Result<(Vec<DataverseSkippedTables>, Option<EngineError>), EngineError>
    where
        F: for<'a> FnMut(
            &'a mut Self,
            Vec<String>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, EngineError>> + Send + 'a>,
        >,
    {
        let mut skipped: Vec<DataverseSkippedTables> = Vec::new();
        let mut queue: Vec<Vec<String>> = names
            .chunks(group_size.max(1))
            .map(|c| c.to_vec())
            .collect();
        queue.reverse();

        while let Some(part) = queue.pop() {
            if part.is_empty() {
                continue;
            }
            let first_err = match read_fn(self, part.clone()).await {
                Ok(val) => {
                    merge(val);
                    continue;
                }
                Err(err) if err.is_throttled() => return Ok((skipped, Some(err))),
                Err(err) if is_table_level_dataverse_error(&err) => err,
                Err(err) => return Err(err),
            };

            let mut rest = part;
            let mut err = first_err;
            loop {
                let named = get_table_named_by_dataverse_error(&err, &rest).map(str::to_string);
                let Some(bad_table) = named else {
                    break;
                };
                skipped.push(DataverseSkippedTables {
                    logical_names: vec![bad_table.clone()],
                    reason: err.reason_or_message().to_string(),
                });
                rest.retain(|n| n != &bad_table);
                if rest.is_empty() {
                    break;
                }
                match read_fn(self, rest.clone()).await {
                    Ok(val) => {
                        merge(val);
                        rest.clear();
                        break;
                    }
                    Err(e) if e.is_throttled() => return Ok((skipped, Some(e))),
                    Err(e) if is_table_level_dataverse_error(&e) => err = e,
                    Err(e) => return Err(e),
                }
            }

            if rest.is_empty() {
                continue;
            }
            if rest.len() == 1 {
                skipped.push(DataverseSkippedTables {
                    logical_names: rest,
                    reason: err.reason_or_message().to_string(),
                });
                continue;
            }

            match isolate {
                IsolateMode::InHalves => {
                    let mut halve_stack: Vec<Vec<String>> = vec![rest];
                    while let Some(chunk) = halve_stack.pop() {
                        let mid = chunk.len().div_ceil(2);
                        let left = chunk[..mid].to_vec();
                        let right = chunk[mid..].to_vec();

                        let left_err = match read_fn(self, left.clone()).await {
                            Ok(val) => {
                                merge(val);
                                None
                            }
                            Err(e) if e.is_throttled() => return Ok((skipped, Some(e))),
                            Err(e) if is_table_level_dataverse_error(&e) => Some(e),
                            Err(e) => return Err(e),
                        };
                        let right_err = match read_fn(self, right.clone()).await {
                            Ok(val) => {
                                merge(val);
                                None
                            }
                            Err(e) if e.is_throttled() => return Ok((skipped, Some(e))),
                            Err(e) if is_table_level_dataverse_error(&e) => Some(e),
                            Err(e) => return Err(e),
                        };

                        if let (Some(le), Some(re)) = (&left_err, &right_err) {
                            if get_table_named_by_dataverse_error(le, &left).is_none()
                                && get_table_named_by_dataverse_error(re, &right).is_none()
                            {
                                skipped.push(DataverseSkippedTables {
                                    logical_names: chunk,
                                    reason: le.reason_or_message().to_string(),
                                });
                                continue;
                            }
                        }

                        for (sub, sub_err) in [(right, right_err), (left, left_err)] {
                            let Some(mut cur_err) = sub_err else {
                                continue;
                            };
                            let mut sub_rest: Vec<String> = sub;
                            loop {
                                let named = get_table_named_by_dataverse_error(&cur_err, &sub_rest)
                                    .map(str::to_string);
                                let Some(bad) = named else {
                                    break;
                                };
                                skipped.push(DataverseSkippedTables {
                                    logical_names: vec![bad.clone()],
                                    reason: cur_err.reason_or_message().to_string(),
                                });
                                sub_rest.retain(|n| n != &bad);
                                if sub_rest.is_empty() {
                                    break;
                                }
                                match read_fn(self, sub_rest.clone()).await {
                                    Ok(val) => {
                                        merge(val);
                                        sub_rest.clear();
                                        break;
                                    }
                                    Err(e) if e.is_throttled() => return Ok((skipped, Some(e))),
                                    Err(e) if is_table_level_dataverse_error(&e) => cur_err = e,
                                    Err(e) => return Err(e),
                                }
                            }
                            if sub_rest.len() == 1 {
                                skipped.push(DataverseSkippedTables {
                                    logical_names: sub_rest,
                                    reason: cur_err.reason_or_message().to_string(),
                                });
                            } else if sub_rest.len() > 1 {
                                halve_stack.push(sub_rest);
                            }
                        }
                    }
                }
                IsolateMode::OneByOne => {
                    let mut failed_in_a_row = 0usize;
                    for (idx, name) in rest.iter().enumerate() {
                        match read_fn(self, vec![name.clone()]).await {
                            Ok(val) => {
                                merge(val);
                                failed_in_a_row = 0;
                            }
                            Err(e) if e.is_throttled() => return Ok((skipped, Some(e))),
                            Err(e) if is_table_level_dataverse_error(&e) => {
                                skipped.push(DataverseSkippedTables {
                                    logical_names: vec![name.clone()],
                                    reason: e.reason_or_message().to_string(),
                                });
                                failed_in_a_row += 1;
                                if failed_in_a_row >= MAX_TABLES_FAILED_IN_A_ROW {
                                    let tail = rest[idx + 1..].to_vec();
                                    if !tail.is_empty() {
                                        skipped.push(DataverseSkippedTables {
                                            logical_names: tail,
                                            reason: err.reason_or_message().to_string(),
                                        });
                                    }
                                    break;
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                }
            }
        }

        Ok((skipped, None))
    }

    pub async fn list_tables(&mut self) -> Result<Vec<Value>, EngineError> {
        let query = odata_query(&[("$select", DEFINITION_PROPERTIES)]);
        self.read_list(
            &format!("/EntityDefinitions?{query}"),
            "listing the tables (EntityDefinitions)",
        )
        .await
    }

    pub async fn read_table_definitions(
        &mut self,
        logical_names: &[String],
    ) -> Result<DataverseTablesRead<Vec<Value>>, EngineError> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for name in logical_names {
            if is_logical_name(name) && seen.insert(name.clone()) {
                unique.push(name.clone());
            }
        }
        let mut definitions = Vec::new();
        let (skipped, throttle) = self
            .read_in_groups(
                unique,
                DATAVERSE_TABLES_PER_DEFINITION_READ,
                IsolateMode::OneByOne,
                |api, names_owned| {
                    Box::pin(async move {
                        let filter = logical_name_filter(&names_owned);
                        let query = odata_query(&[
                            ("$select", DEFINITION_PROPERTIES),
                            ("$filter", &filter),
                        ]);
                        let op = if names_owned.len() == 1 {
                            format!(
                                "reading the definition of {} (EntityDefinitions)",
                                names_owned[0]
                            )
                        } else {
                            "reading table definitions (EntityDefinitions)".to_string()
                        };
                        api.read_list(&format!("/EntityDefinitions?{query}"), &op)
                            .await
                    })
                },
                |batch| definitions.extend(batch),
            )
            .await?;
        Ok(DataverseTablesRead {
            result: definitions,
            skipped,
            throttle,
        })
    }

    pub async fn list_custom_tables(&mut self) -> Result<Vec<Value>, EngineError> {
        let query = odata_query(&[
            ("$select", DEFINITION_PROPERTIES),
            ("$filter", "IsCustomEntity eq true"),
        ]);
        self.read_list(
            &format!("/EntityDefinitions?{query}"),
            "listing the custom tables (EntityDefinitions)",
        )
        .await
    }

    pub async fn count_rows(
        &mut self,
        logical_names: &[String],
    ) -> Result<DataverseTablesRead<HashMap<String, u64>>, EngineError> {
        let valid: Vec<String> = logical_names
            .iter()
            .filter(|n| is_logical_name(n))
            .cloned()
            .collect();
        let mut counts = HashMap::new();
        let (skipped, throttle) = self
            .read_in_groups(
                valid,
                DATAVERSE_TABLES_PER_COUNT,
                IsolateMode::InHalves,
                |api, names_owned| {
                    Box::pin(async move {
                        let json_names = serde_json::to_string(&names_owned).unwrap_or_default();
                        let query = odata_query(&[("@p1", &json_names)]);
                        let op = if names_owned.len() == 1 {
                            format!(
                                "counting the rows of {} (RetrieveTotalRecordCount)",
                                names_owned[0]
                            )
                        } else {
                            "counting rows (RetrieveTotalRecordCount)".to_string()
                        };
                        let (body, _) = api
                            .read_json(
                                &format!("/RetrieveTotalRecordCount(EntityNames=@p1)?{query}"),
                                &op,
                            )
                            .await?;
                        let mut batch = Vec::new();
                        if let Some(col) = body.get("EntityRecordCountCollection") {
                            let keys = col
                                .get("Keys")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]);
                            let values = col
                                .get("Values")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[]);
                            for (idx, key) in keys.iter().enumerate() {
                                let name = read_text_bounded(Some(key), 200).to_lowercase();
                                let count = values.get(idx).and_then(|v| {
                                    v.as_u64()
                                        .or_else(|| {
                                            v.as_f64()
                                                .filter(|f| f.is_finite() && *f >= 0.0)
                                                .map(|f| f.floor() as u64)
                                        })
                                        .or_else(|| {
                                            v.as_str()
                                                .and_then(|s| s.trim().parse::<f64>().ok())
                                                .filter(|f| f.is_finite() && *f >= 0.0)
                                                .map(|f| f.floor() as u64)
                                        })
                                });
                                if !name.is_empty() {
                                    if let Some(c) = count {
                                        batch.push((name, c));
                                    }
                                }
                            }
                        }
                        Ok(batch)
                    })
                },
                |batch| {
                    for (k, v) in batch {
                        counts.insert(k, v);
                    }
                },
            )
            .await?;
        Ok(DataverseTablesRead {
            result: counts,
            skipped,
            throttle,
        })
    }

    pub async fn read_newest_change(
        &mut self,
        entity_set_name: &str,
    ) -> Result<Option<DateTime<Utc>>, EngineError> {
        let op = format!(
            "reading the newest row of {}",
            clamp_utf16(entity_set_name, MAX_NAME_IN_ERROR_LENGTH)
        );
        for column in ["modifiedon", "createdon"] {
            let orderby = format!("{column} desc");
            let query = odata_query(&[("$select", column), ("$orderby", &orderby), ("$top", "1")]);
            let path = format!(
                "/{}?{query}",
                utf8_percent_encode(entity_set_name, URI_COMPONENT)
            );
            let body = match self.read_json(&path, &op).await {
                Ok((b, _)) => b,
                Err(err)
                    if err.status_code == Some(400)
                        && err
                            .reason_or_message()
                            .to_lowercase()
                            .contains("could not find a property named") =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            };
            let row = body
                .get("value")
                .and_then(Value::as_array)
                .and_then(|a| a.first());
            let ts = read_text_bounded(row.and_then(|r| r.get(column)), 100);
            if !ts.is_empty() {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&ts) {
                    return Ok(Some(dt.with_timezone(&Utc)));
                }
            }
            return Ok(None);
        }
        Ok(None)
    }

    pub async fn list_columns(
        &mut self,
        logical_names: &[String],
    ) -> Result<DataverseTablesRead<HashMap<String, Vec<Value>>>, EngineError> {
        let valid: Vec<String> = logical_names
            .iter()
            .filter(|n| is_logical_name(n))
            .cloned()
            .collect();
        let mut columns = HashMap::new();
        let (skipped, throttle) = self
            .read_in_groups(
                valid,
                DATAVERSE_TABLES_PER_COLUMN_READ,
                IsolateMode::OneByOne,
                |api, names_owned| {
                    Box::pin(async move {
                        let filter = logical_name_filter(&names_owned);
                        let query = odata_query(&[
                            ("$select", "LogicalName"),
                            ("$filter", &filter),
                            ("$expand", COLUMN_EXPANSION),
                        ]);
                        let op = if names_owned.len() == 1 {
                            format!(
                                "reading the columns of {} (EntityDefinitions)",
                                names_owned[0]
                            )
                        } else {
                            "reading columns (EntityDefinitions)".to_string()
                        };
                        api.read_list(&format!("/EntityDefinitions?{query}"), &op)
                            .await
                    })
                },
                |defs| {
                    for def in defs {
                        let name = read_text_bounded(def.get("LogicalName"), 200).to_lowercase();
                        if !name.is_empty() {
                            let attrs = def
                                .get("Attributes")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            columns.insert(name, attrs);
                        }
                    }
                },
            )
            .await?;
        Ok(DataverseTablesRead {
            result: columns,
            skipped,
            throttle,
        })
    }
}

/// Normalizes a Dataverse attribute's type (`readDataverseColumnType`).
pub fn read_dataverse_column_type(attribute: &Value) -> String {
    let named = attribute
        .get("AttributeTypeName")
        .and_then(|v| v.get("Value"))
        .and_then(Value::as_str)
        .map(|s| clamp_utf16(s.trim(), MAX_COLUMN_TYPE_LENGTH).into_owned())
        .unwrap_or_default();
    let raw = if !named.is_empty() {
        named.strip_suffix("Type").unwrap_or(&named).to_string()
    } else {
        read_text_bounded(attribute.get("AttributeType"), MAX_COLUMN_TYPE_LENGTH)
    };
    if raw.is_empty() {
        "unknown".to_string()
    } else {
        raw.to_lowercase()
    }
}

/// Converts Dataverse attribute definitions into [`RawColumn`]s (`readDataverseColumns`).
pub fn read_dataverse_columns(table: &str, attributes: &[Value]) -> Vec<RawColumn> {
    let mut columns = Vec::new();
    for (index, attr) in attributes.iter().enumerate() {
        let name =
            read_text_bounded(attr.get("LogicalName"), MAX_COLUMN_NAME_LENGTH).to_lowercase();
        let attribute_of = attr
            .get("AttributeOf")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty()
            || attr.get("IsValidForRead").and_then(Value::as_bool) == Some(false)
            || !attribute_of.is_empty()
        {
            continue;
        }
        let required = attr
            .get("RequiredLevel")
            .and_then(|v| v.get("Value").or(Some(v)))
            .and_then(Value::as_str)
            .map(|s| clamp_utf16(s.trim(), 40).into_owned())
            .unwrap_or_default();
        let col_num = attr
            .get("ColumnNumber")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0);
        columns.push(RawColumn {
            schema: DATAVERSE_SCHEMA.to_string(),
            table: table.to_string(),
            column: DataAssetColumn {
                name,
                data_type: read_dataverse_column_type(attr),
                is_nullable: required != "SystemRequired",
                position: col_num.map_or((index + 1) as u64, |n| n as u64),
            },
        });
    }
    columns
}

/// Formats a Dataverse TDS SQL connection error (`describeDataverseSqlError`).
pub fn describe_dataverse_sql_error(is_login_refused: bool, message: &str) -> String {
    let short = as_sentence(&clamp_utf16(message.trim(), 80));
    if is_login_refused {
        format!(
            "Dataverse's SQL endpoint refused the app: {short} Checks run on the TDS endpoint: turn it on, and where user level access control is on, give the app's role the Allow user to access TDS endpoint privilege."
        )
    } else {
        format!(
            "Dataverse's SQL endpoint could not be reached: {short} Checks run on the TDS endpoint, on port 1433 or 5558; table health does not need it."
        )
    }
}

fn dataverse_reason_of(err: &EngineError) -> String {
    clamp_utf16(err.reason_or_message(), MAX_DATAVERSE_REASON_LENGTH).into_owned()
}

fn count_dataverse_tables(count: usize) -> String {
    if count == 1 {
        "1 table".to_string()
    } else {
        format!("{count} tables")
    }
}

fn name_dataverse_tables(names: &[String]) -> String {
    let head = names
        .iter()
        .take(MAX_TABLES_NAMED_IN_WARNING)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > MAX_TABLES_NAMED_IN_WARNING {
        format!("{head}, ...")
    } else {
        head
    }
}

/// Formats a warning for skipped Dataverse tables (`describeSkippedDataverseTables`).
pub fn describe_skipped_dataverse_tables(
    what: &str,
    skipped: &[DataverseSkippedTables],
) -> Option<String> {
    let names: Vec<String> = skipped
        .iter()
        .flat_map(|s| s.logical_names.iter().cloned())
        .collect();
    if names.is_empty() {
        return None;
    }
    let reason = clamp_utf16(&skipped[0].reason, MAX_DATAVERSE_REASON_LENGTH);
    Some(format!(
        "{what} of {} could not be read ({}): {reason}",
        count_dataverse_tables(names.len()),
        name_dataverse_tables(&names)
    ))
}

/// Formats a warning for previously refused tables skipped until next retry
/// (`describeWaitingDataverseTables`).
pub fn describe_waiting_dataverse_tables(waiting: &[SkippedTable]) -> Option<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for entry in waiting {
        if seen.insert(entry.table.clone()) {
            names.push(entry.table.clone());
        }
    }
    if names.is_empty() {
        return None;
    }
    if names.len() == 1 {
        Some(format!(
            "1 table Dataverse refused before is skipped until its next try ({}). Collect Now asks it again at once.",
            name_dataverse_tables(&names)
        ))
    } else {
        Some(format!(
            "{} tables Dataverse refused before are skipped until their next try ({}). Collect Now asks them again at once.",
            names.len(),
            name_dataverse_tables(&names)
        ))
    }
}

fn remember_refusals(
    memory: &mut SkippedTableMemory,
    read: SkippedTableRead,
    skipped: &[DataverseSkippedTables],
    has_answered: bool,
) {
    if !has_answered {
        return;
    }
    for entry in skipped {
        if entry.logical_names.len() == 1 {
            memory.refused(&entry.logical_names[0], read, &entry.reason);
        }
    }
}

struct DataverseDefinitionList {
    definitions: Vec<Value>,
    is_partial: bool,
    unread: HashSet<String>,
}

/// Microsoft Dataverse catalog session (`DataverseCatalog`).
pub struct DataverseCatalog {
    api: DataverseApi,
    approved: ApprovedHosts,
    transport: Arc<dyn ConnectorTransport>,
    tds_client: Option<TdsClient<Compat<TcpStream>>>,
    is_throttled: bool,
}

impl DataverseCatalog {
    pub async fn open(
        connection_string: &str,
        approved: ApprovedHosts,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection = read_dataverse_connection(connection_string)?;
        Ok(Self {
            api: DataverseApi::new(connection, Arc::clone(&transport)),
            approved,
            transport,
            tds_client: None,
            is_throttled: false,
        })
    }

    #[cfg(test)]
    pub fn from_api(
        api: DataverseApi,
        approved: ApprovedHosts,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Self {
        Self {
            api,
            approved,
            transport,
            tds_client: None,
            is_throttled: false,
        }
    }

    fn note_throttled(&mut self, error: Option<&EngineError>, warnings: &mut Vec<String>) -> bool {
        let Some(err) = error else {
            return false;
        };
        if !err.is_throttled() {
            return false;
        }
        if !self.is_throttled {
            self.is_throttled = true;
            warnings.push(format!(
                "{} What was not read this time is read at the next collection.",
                err.message
            ));
        }
        true
    }

    async fn list_definitions(
        &mut self,
        warnings: &mut Vec<String>,
        named_tables: &[String],
    ) -> Result<DataverseDefinitionList, EngineError> {
        match self.api.list_tables().await {
            Ok(definitions) => Ok(DataverseDefinitionList {
                definitions,
                is_partial: false,
                unread: HashSet::new(),
            }),
            Err(err) => {
                if !is_server_side_dataverse_error(&err) {
                    return Err(err);
                }
                let mut wanted: Vec<String> = DATAVERSE_CORE_TABLES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect();
                wanted.extend(named_tables.iter().cloned());
                let named_read = self.api.read_table_definitions(&wanted).await?;
                let mut definitions = named_read.result;
                let mut unread = HashSet::new();
                let mut custom_error: Option<EngineError> = None;

                for entry in &named_read.skipped {
                    for name in &entry.logical_names {
                        unread.insert(name.clone());
                    }
                }

                if let Some(throttle) = named_read.throttle {
                    self.note_throttled(Some(&throttle), warnings);
                    let found: HashSet<String> = definitions
                        .iter()
                        .map(|d| read_text_bounded(d.get("LogicalName"), 200).to_lowercase())
                        .collect();
                    for name in &wanted {
                        if !found.contains(name) {
                            unread.insert(name.clone());
                        }
                    }
                } else {
                    match self.api.list_custom_tables().await {
                        Ok(custom) => definitions.extend(custom),
                        Err(list_err) => {
                            if !self.note_throttled(Some(&list_err), warnings) {
                                custom_error = Some(list_err);
                            }
                        }
                    }
                }

                if definitions.is_empty() {
                    return Err(err);
                }

                warnings.push(format!(
                    "Listing every table failed, so tables were read in smaller requests and none is marked dropped: {}",
                    dataverse_reason_of(&err)
                ));
                if let Some(skipped_warn) =
                    describe_skipped_dataverse_tables("The definitions", &named_read.skipped)
                {
                    warnings.push(skipped_warn);
                }
                if let Some(cerr) = custom_error {
                    warnings.push(format!(
                        "The environment's own custom tables could not be listed: {}",
                        dataverse_reason_of(&cerr)
                    ));
                }

                Ok(DataverseDefinitionList {
                    definitions,
                    is_partial: true,
                    unread,
                })
            }
        }
    }

    fn compute_fingerprint(&self, definitions: &[Value], named: &[String]) -> String {
        let mut parts = vec![
            self.api.host().to_string(),
            self.api.client_id().to_string(),
        ];
        let mut sorted_named = named.to_vec();
        sorted_named.sort();
        parts.extend(sorted_named);
        let mut def_keys: Vec<String> = definitions
            .iter()
            .map(|d| {
                format!(
                    "{}:{}",
                    read_text_bounded(d.get("LogicalName"), 200).to_lowercase(),
                    read_text_bounded(d.get("EntitySetName"), 200)
                )
            })
            .collect();
        def_keys.sort();
        parts.extend(def_keys);
        fingerprint_of(&parts)
    }

    async fn read_rows(
        &mut self,
        watched: &[DataverseTable],
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> HashMap<String, u64> {
        let read = SkippedTableRead::RowCount;
        let counted: Vec<String> = watched
            .iter()
            .filter(|t| is_counted_dataverse_table(t))
            .map(|t| t.logical_name.clone())
            .collect();
        memory.keep_only(read, &counted);
        if counted.is_empty() || self.is_throttled {
            return HashMap::new();
        }
        let mut counts = HashMap::new();
        let mut skipped = Vec::new();
        let mut answered = Vec::new();

        let fresh: Vec<String> = counted
            .iter()
            .filter(|name| !memory.is_remembered(name, read))
            .cloned()
            .collect();
        match self.api.count_rows(&fresh).await {
            Ok(grouped) => {
                counts.extend(grouped.result);
                skipped.extend(grouped.skipped);
                self.note_throttled(grouped.throttle.as_ref(), warnings);

                let due: Vec<String> = counted
                    .iter()
                    .filter(|name| memory.is_due(name, read))
                    .cloned()
                    .collect();
                for name in due {
                    if self.is_throttled {
                        break;
                    }
                    match self.api.count_rows(std::slice::from_ref(&name)).await {
                        Ok(alone) => {
                            counts.extend(alone.result);
                            let alone_skipped_empty = alone.skipped.is_empty();
                            skipped.extend(alone.skipped);
                            if self.note_throttled(alone.throttle.as_ref(), warnings) {
                                break;
                            }
                            if alone_skipped_empty {
                                answered.push(name);
                            }
                        }
                        Err(err) => {
                            if !self.note_throttled(Some(&err), warnings) {
                                warnings.push(format!(
                                    "Row counts were left out: {}",
                                    dataverse_reason_of(&err)
                                ));
                            }
                            return counts;
                        }
                    }
                }
            }
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "Row counts were left out: {}",
                        dataverse_reason_of(&err)
                    ));
                }
                return counts;
            }
        }

        for name in &answered {
            memory.answered(name, read);
        }
        remember_refusals(
            memory,
            read,
            &skipped,
            !counts.is_empty() || !answered.is_empty(),
        );
        if let Some(warning) = describe_skipped_dataverse_tables("The row counts", &skipped) {
            warnings.push(warning);
        }
        counts
    }

    async fn read_changes(
        &mut self,
        watched: &[DataverseTable],
        now: DateTime<Utc>,
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> HashMap<String, Option<u64>> {
        let read = SkippedTableRead::LastChange;
        let all_names: Vec<String> = watched.iter().map(|t| t.logical_name.clone()).collect();
        memory.keep_only(read, &all_names);

        let asked: Vec<DataverseTable> = watched
            .iter()
            .filter(|t| !memory.is_waiting(&t.logical_name, read))
            .cloned()
            .collect();
        if asked.is_empty() || self.is_throttled {
            return HashMap::new();
        }

        // Prime token once before spawning parallel workers so they all reuse the same token.
        let cached_token = match self.api.get_access_token().await {
            Ok(_) => self.api.access_token.clone(),
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "When {} last changed could not be read ({}): {}",
                        count_dataverse_tables(asked.len()),
                        name_dataverse_tables(
                            &asked
                                .iter()
                                .map(|t| t.logical_name.clone())
                                .collect::<Vec<_>>()
                        ),
                        as_sentence(&dataverse_reason_of(&err))
                    ));
                }
                return HashMap::new();
            }
        };

        struct SharedState {
            next: usize,
            is_throttled: bool,
            throttle_err: Option<EngineError>,
            outages_in_a_row: usize,
            ages: HashMap<String, Option<u64>>,
            answered: Vec<String>,
            failed: Vec<String>,
            refused: Vec<DataverseSkippedTables>,
            first_error: String,
        }

        let shared = Arc::new(Mutex::new(SharedState {
            next: 0,
            is_throttled: self.is_throttled,
            throttle_err: None,
            outages_in_a_row: 0,
            ages: HashMap::new(),
            answered: Vec::new(),
            failed: Vec::new(),
            refused: Vec::new(),
            first_error: String::new(),
        }));

        let workers = DATAVERSE_PARALLEL_READS.min(asked.len());
        let connection = self.api.connection.clone();
        let tenant_id = self.api.tenant_id.clone();
        let transport = Arc::clone(&self.transport);
        let no_sleep = self.api.retry.is_in_outage(); // preserved below via worker helper

        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let shared = Arc::clone(&shared);
            let asked = asked.clone();
            let mut worker_api = DataverseApi::new(connection.clone(), Arc::clone(&transport));
            worker_api.tenant_id = tenant_id.clone();
            worker_api.access_token = cached_token.clone();
            if no_sleep {
                worker_api = worker_api.without_sleep();
            }
            handles.push(async move {
                loop {
                    let table = {
                        let mut guard = shared.lock().await;
                        if guard.is_throttled
                            || guard.outages_in_a_row >= MAX_DATAVERSE_OUTAGES_IN_A_ROW
                            || guard.next >= asked.len()
                        {
                            break;
                        }
                        let t = asked[guard.next].clone();
                        guard.next += 1;
                        t
                    };

                    match worker_api.read_newest_change(&table.entity_set_name).await {
                        Ok(changed_at) => {
                            let mut guard = shared.lock().await;
                            guard.outages_in_a_row = 0;
                            guard.answered.push(table.logical_name.clone());
                            guard.ages.insert(
                                table.logical_name,
                                changed_at.map(|dt| seconds_since(dt, now)),
                            );
                        }
                        Err(err) if err.is_throttled() => {
                            let mut guard = shared.lock().await;
                            guard.is_throttled = true;
                            if guard.throttle_err.is_none() {
                                guard.throttle_err = Some(err);
                            }
                            break;
                        }
                        Err(err) => {
                            let mut guard = shared.lock().await;
                            let reason = dataverse_reason_of(&err);
                            guard.failed.push(table.logical_name.clone());
                            if guard.first_error.is_empty() {
                                guard.first_error = reason.clone();
                            }
                            if is_table_level_dataverse_error(&err) {
                                guard.outages_in_a_row = 0;
                                guard.refused.push(DataverseSkippedTables {
                                    logical_names: vec![table.logical_name],
                                    reason,
                                });
                            } else {
                                guard.outages_in_a_row += 1;
                            }
                        }
                    }
                }
            });
        }
        futures::future::join_all(handles).await;

        let state = shared.lock().await;
        if let Some(throttle) = &state.throttle_err {
            self.note_throttled(Some(throttle), warnings);
        }
        for name in &state.answered {
            memory.answered(name, read);
        }
        remember_refusals(memory, read, &state.refused, !state.ages.is_empty());

        if !state.failed.is_empty() {
            let unasked = if self.is_throttled {
                0
            } else {
                asked.len().saturating_sub(state.next)
            };
            let unasked_tail = if unasked == 1 {
                " 1 more table was not asked this time.".to_string()
            } else if unasked > 1 {
                format!(" {unasked} more tables were not asked this time.")
            } else {
                String::new()
            };
            warnings.push(format!(
                "When {} last changed could not be read ({}): {}{unasked_tail}",
                count_dataverse_tables(state.failed.len()),
                name_dataverse_tables(&state.failed),
                as_sentence(&state.first_error)
            ));
        }

        state.ages.clone()
    }

    async fn read_columns(
        &mut self,
        watched: &[DataverseTable],
        max_columns: usize,
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> Option<(Vec<RawColumn>, HashSet<String>)> {
        let read = SkippedTableRead::Columns;
        let names: Vec<String> = watched.iter().map(|t| t.logical_name.clone()).collect();
        memory.keep_only(read, &names);
        if self.is_throttled || watched.is_empty() {
            return None;
        }
        let mut definitions: HashMap<String, Vec<Value>> = HashMap::new();
        let mut skipped = Vec::new();
        let mut answered = Vec::new();

        let fresh: Vec<String> = names
            .iter()
            .filter(|name| !memory.is_remembered(name, read))
            .cloned()
            .collect();
        match self.api.list_columns(&fresh).await {
            Ok(grouped) => {
                definitions.extend(grouped.result);
                skipped.extend(grouped.skipped);
                self.note_throttled(grouped.throttle.as_ref(), warnings);

                let due: Vec<String> = names
                    .iter()
                    .filter(|name| memory.is_due(name, read))
                    .cloned()
                    .collect();
                for name in due {
                    if self.is_throttled {
                        break;
                    }
                    match self.api.list_columns(std::slice::from_ref(&name)).await {
                        Ok(alone) => {
                            definitions.extend(alone.result);
                            let alone_skipped_empty = alone.skipped.is_empty();
                            skipped.extend(alone.skipped);
                            if self.note_throttled(alone.throttle.as_ref(), warnings) {
                                break;
                            }
                            if alone_skipped_empty {
                                answered.push(name);
                            }
                        }
                        Err(err) => {
                            if !self.note_throttled(Some(&err), warnings) {
                                warnings.push(format!(
                                    "Columns were not read this time: {}",
                                    dataverse_reason_of(&err)
                                ));
                            }
                            return None;
                        }
                    }
                }
            }
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "Columns were not read this time: {}",
                        dataverse_reason_of(&err)
                    ));
                }
                return None;
            }
        }

        for name in &answered {
            memory.answered(name, read);
        }
        remember_refusals(memory, read, &skipped, !definitions.is_empty());
        if let Some(warning) = describe_skipped_dataverse_tables("The columns", &skipped) {
            warnings.push(warning);
        }

        let mut columns = Vec::new();
        let mut tables = HashSet::new();
        for table in watched {
            let Some(attrs) = definitions.get(&table.logical_name) else {
                continue;
            };
            tables.insert(table.logical_name.clone());
            for col in read_dataverse_columns(&table.logical_name, attrs) {
                if columns.len() < max_columns {
                    columns.push(col);
                }
            }
        }
        Some((columns, tables))
    }

    fn waiting_of(
        memory: &SkippedTableMemory,
        watched: &[DataverseTable],
        is_column_read: bool,
    ) -> Vec<SkippedTable> {
        let names: HashSet<&str> = watched.iter().map(|t| t.logical_name.as_str()).collect();
        memory
            .waiting(None)
            .into_iter()
            .filter(|entry| {
                names.contains(entry.table.as_str())
                    && (entry.read != SkippedTableRead::Columns || is_column_read)
            })
            .collect()
    }

    async fn open_sql(&mut self) -> Result<&mut TdsClient<Compat<TcpStream>>, EngineError> {
        if self.tds_client.is_none() {
            let token = self.api.get_access_token().await?;
            let host = self.api.host().to_string();
            let connect_addr = self
                .approved
                .addresses_of(&host)
                .and_then(|a| a.first().copied());
            let mut last_error: Option<(bool, String)> = None;
            let mut opened: Option<TdsClient<Compat<TcpStream>>> = None;

            for port in self.api.sql_ports() {
                let mut config = TdsConfig::new();
                config.host(&host);
                config.port(port);
                config.application_name(APPLICATION_NAME);
                config.authentication(AuthMethod::aad_token(&token));
                config.encryption(EncryptionLevel::Required);

                let connect_fut = async {
                    let tcp = match connect_addr {
                        Some(ip) => TcpStream::connect((ip, port)).await,
                        None => TcpStream::connect((host.as_str(), port)).await,
                    }
                    .map_err(|e| (true, false, e.to_string()))?;
                    let _ = tcp.set_nodelay(true);
                    TdsClient::connect(config, tcp.compat_write())
                        .await
                        .map_err(|e| {
                            let msg = e.to_string();
                            let is_login = matches!(&e, tiberius::error::Error::Server(s) if s.code() == 18456)
                                || msg.to_lowercase().contains("login failed");
                            let is_net = matches!(&e, tiberius::error::Error::Io { .. });
                            (is_net, is_login, msg)
                        })
                };

                match tokio::time::timeout(CONNECT_TIMEOUT, connect_fut).await {
                    Ok(Ok(client)) => {
                        opened = Some(client);
                        break;
                    }
                    Ok(Err((is_net, is_login, msg))) => {
                        last_error = Some((is_login, msg));
                        if !is_net {
                            break;
                        }
                    }
                    Err(_) => {
                        last_error = Some((false, "Connecting timed out.".to_string()));
                    }
                }
            }

            let Some(client) = opened else {
                let (is_login, msg) =
                    last_error.unwrap_or((false, "Connection failed.".to_string()));
                return Err(EngineError::plain(describe_dataverse_sql_error(
                    is_login, &msg,
                )));
            };
            self.tds_client = Some(client);
        }

        self.tds_client
            .as_mut()
            .ok_or_else(|| EngineError::plain("Dataverse SQL client was not initialized."))
    }
}

#[async_trait]
impl CatalogSession for DataverseCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let now = Utc::now();
        let mut warnings = Vec::new();
        let excluded = read_exclusions(&options.exclusions);
        let mut named: Vec<String> = self.api.named_tables().to_vec();
        for name in &options.watched_tables {
            if !named.contains(name) {
                named.push(name.clone());
            }
        }
        // Also support raw JSON/list normalization when called directly.
        if !options.watched_tables.is_empty() {
            let normalized = read_watched_dataverse_tables(Some(&Value::Array(
                options
                    .watched_tables
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            )));
            for name in normalized {
                if !named.contains(&name) {
                    named.push(name);
                }
            }
        }

        let listed = self.list_definitions(&mut warnings, &named).await?;
        let fingerprint = if listed.is_partial {
            None
        } else {
            Some(self.compute_fingerprint(&listed.definitions, &named))
        };
        let mut memory = SkippedTableMemory::new(options.skipped_tables.as_ref(), fingerprint, now);

        let selection = select_dataverse_tables(&listed.definitions, &named);
        let unknown_names: Vec<String> = selection
            .unknown_names
            .iter()
            .filter(|name| !listed.unread.contains(name.as_str()))
            .cloned()
            .collect();
        if !unknown_names.is_empty() {
            let head = unknown_names
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let ellipsis = if unknown_names.len() > 20 {
                ", ..."
            } else {
                ""
            };
            warnings.push(format!(
                "Tables named to watch that this environment does not have, or that cannot be watched: {head}{ellipsis}."
            ));
        }

        let watched: Vec<DataverseTable> = selection
            .tables
            .into_iter()
            .filter(|t| !is_excluded(DATAVERSE_SCHEMA, &t.logical_name, &excluded))
            .take(options.max_tables)
            .collect();

        let is_column_read = read_lookback(options) > 0;
        let waiting = Self::waiting_of(&memory, &watched, is_column_read);
        let rows = self.read_rows(&watched, &mut warnings, &mut memory).await;
        let changes = if self.is_throttled {
            HashMap::new()
        } else {
            self.read_changes(&watched, now, &mut warnings, &mut memory)
                .await
        };
        let column_read = if is_column_read {
            self.read_columns(&watched, options.max_columns, &mut warnings, &mut memory)
                .await
        } else {
            None
        };

        if let Some(waiting_warn) = describe_waiting_dataverse_tables(&waiting) {
            warnings.push(waiting_warn);
        }

        let mut columns_unknown = HashSet::new();
        let tables: Vec<RawTable> = watched
            .iter()
            .map(|table| {
                let is_columns_read = column_read
                    .as_ref()
                    .is_some_and(|(_, read_tables)| read_tables.contains(&table.logical_name));
                if !is_columns_read {
                    columns_unknown.insert(data_table_key(DATAVERSE_SCHEMA, &table.logical_name));
                }
                RawTable {
                    schema: DATAVERSE_SCHEMA.to_string(),
                    name: table.logical_name.clone(),
                    kind: asset_kind::TABLE.to_string(),
                    estimated_rows: rows.get(&table.logical_name).copied(),
                    size_in_bytes: None,
                    write_count: None,
                    seconds_since_change: changes.get(&table.logical_name).copied().flatten(),
                    read_count: None,
                    seconds_since_read: None,
                    columns_are_inferred: false,
                    is_change_time_from_data: true,
                    columns_not_read: !is_columns_read,
                    entity_set_name: Some(table.entity_set_name.clone()),
                }
            })
            .collect();

        let unwatched_tables = if listed.is_partial {
            None
        } else {
            Some(
                selection
                    .unwatched_names
                    .into_iter()
                    .map(|name| UnwatchedTable {
                        schema: DATAVERSE_SCHEMA.to_string(),
                        name,
                    })
                    .collect(),
            )
        };

        Ok(CatalogRead {
            tables,
            columns: column_read.map(|(cols, _)| cols).unwrap_or_default(),
            warnings,
            seconds_since_stats_reset: None,
            columns_unknown,
            is_table_list_partial: listed.is_partial,
            skipped_tables: Some(memory.to_skipped_tables()),
            unwatched_tables,
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let statement = inline_dataverse_sql_parameters(sql, params)?;
        let client = self.open_sql().await?;
        let fut = async {
            let rows = client
                .simple_query(statement)
                .await?
                .into_first_result()
                .await?;
            Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
        };
        match tokio::time::timeout(DATAVERSE_SQL_TIMEOUT, fut).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => Err(EngineError::plain(err.to_string())),
            Err(_) => Err(EngineError::plain("Dataverse SQL statement timed out.")),
        }
    }

    async fn close(mut self: Box<Self>) {
        if let Some(client) = self.tds_client.take() {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }
}

impl std::fmt::Debug for DataverseApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseApi")
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DataverseCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, FakeApi};
    use serde_json::json;

    #[test]
    fn parses_dataverse_json_and_connection_string() {
        let conn = read_dataverse_connection(
            "AuthType=ClientSecret;Url=https://contoso.crm4.dynamics.com;ClientId=11111111-2222-3333-4444-555555555555;ClientSecret=s3cr3t;Tables=msdyn_workorder,cr123_item",
        );
        assert!(conn.is_ok());
        if let Ok(c) = conn {
            assert_eq!(c.host, "contoso.crm4.dynamics.com");
            assert_eq!(c.tables, vec!["msdyn_workorder", "cr123_item"]);
            assert_eq!(
                get_dataverse_authority(&c.host),
                Some("login.microsoftonline.com")
            );
        }
        assert!(read_dataverse_connection(
            "AuthType=OAuth;Url=https://contoso.crm.dynamics.com;ClientId=11111111-2222-3333-4444-555555555555;ClientSecret=s3cr3t"
        )
        .is_err());
    }

    #[test]
    fn selects_core_own_custom_and_named_tables_only() {
        let defs = vec![
            json!({"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}),
            json!({"LogicalName": "cr8a3_order", "EntitySetName": "cr8a3_orders", "TableType": "Standard", "IsCustomEntity": true}),
            json!({"LogicalName": "msdyn_workorder", "EntitySetName": "msdyn_workorders", "TableType": "Standard", "IsCustomEntity": true}),
            json!({"LogicalName": "aiinsightcard", "EntitySetName": "aiinsightcards", "TableType": "Standard", "IsCustomEntity": true}),
        ];
        let sel = select_dataverse_tables(&defs, &["msdyn_workorder".to_string()]);
        let watched: Vec<&str> = sel.tables.iter().map(|t| t.logical_name.as_str()).collect();
        assert_eq!(watched, vec!["account", "cr8a3_order", "msdyn_workorder"]);
        assert_eq!(sel.unwatched_names, vec!["aiinsightcard"]);
        assert!(sel.unknown_names.is_empty());
    }

    #[test]
    fn inlines_dataverse_sql_parameters_safely() {
        let sql = "SELECT [@p0], '@p0', -- @p0\n /* @p0 */ col FROM dbo.account WHERE status = @p0 AND note = @p1";
        let inlined =
            inline_dataverse_sql_parameters(sql, &["o'clock".to_string(), "ok".to_string()]);
        assert!(inlined.is_ok());
        if let Ok(text) = inlined {
            assert!(text.contains("[@p0]"));
            assert!(text.contains("'@p0'"));
            assert!(text.contains("status = N'o''clock'"));
            assert!(text.contains("note = N'ok'"));
        }
    }

    #[tokio::test]
    async fn dataverse_count_rows_isolates_named_bad_table() {
        let mock = FakeApi::new(|req, before| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(answer(
                    200,
                    &json!({ "access_token": "tok-1", "expires_in": 3600 }),
                ));
            }
            if before == 0 {
                Ok(answer(
                    400,
                    &json!({ "error": { "code": "0x80040216", "message": "Entity aiinsightcard is not valid for read." } }),
                ))
            } else {
                Ok(answer(
                    200,
                    &json!({
                        "EntityRecordCountCollection": {
                            "Keys": ["account"],
                            "Values": [42]
                        }
                    }),
                ))
            }
        });

        let conn = read_dataverse_connection(
            r#"{"environmentUrl":"https://contoso.crm.dynamics.com","tenantId":"contoso.onmicrosoft.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s3cr3t"}"#,
        );
        assert!(conn.is_ok());
        if let Ok(conn) = conn {
            let mut api = DataverseApi::new(conn, mock).without_sleep();
            let read = api
                .count_rows(&["account".to_string(), "aiinsightcard".to_string()])
                .await;
            assert!(read.is_ok());
            if let Ok(res) = read {
                assert_eq!(res.result.get("account"), Some(&42));
                assert_eq!(res.skipped.len(), 1);
                assert_eq!(res.skipped[0].logical_names, vec!["aiinsightcard"]);
            }
        }
    }
}
