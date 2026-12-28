//! A Microsoft Dataverse environment, read through its Web API and its read-only SQL endpoint
//! (Node's `DataverseApi.ts`, `DataverseWatchedTables.ts`, and `DataverseCatalog` in
//! `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Each collection reads, of the tables that are watched (the core business tables, the
//! environment's own custom ones, and those somebody named):
//! - table definitions (`EntityDefinitions`), with server-error fallback to 20-at-a-time groups
//!   and custom tables;
//! - daily snapshot row counts (`RetrieveTotalRecordCount`, 50 tables/call, isolated by
//!   error-named table or halving);
//! - newest row timestamp (`modifiedon`, else `createdon`, 4-way concurrency);
//! - hourly column definitions (`EntityDefinitions?$expand=Attributes`, 20 tables/call, isolated
//!   by error-named table or one-by-one);
//! - data checks lazily over the read-only TDS SQL endpoint (port 1433, falling back to 5558)
//!   with Entra ID bearer token authentication and inlined `N'...'` parameters.

use crate::entra::{EntraCredential, EntraToken, PUBLIC_AUTHORITY};
use crate::http::{
    as_sentence, classify_answer, describe_failed_answer, message_of, read_body_text,
    retry_after_seconds, DataSourceHttpRetry, EngineError, EngineErrorInner, FailedAnswer,
    MAY_PASS,
};
use chrono::{DateTime, Utc};
use http::Method;
use ou_config::js;
use ou_database_agent::js::{is_js_uuid, js_number};
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

mod reader;
pub use reader::{DataverseRead, DataverseReadOptions, DataverseReader, DataverseTableRead};

/// Schema name used for Dataverse tables (`dbo`).
pub const DATAVERSE_SCHEMA: &str = "dbo";
/// The most tables one environment names to watch, on its page or in its connection string.
pub const MAX_WATCHED_DATAVERSE_TABLES: usize = 500;
/// The longest name an answer says back.
const MAX_WRITTEN_NAME_LENGTH: usize = 60;
const WEB_API_PATH: &str = "/api/data/v9.2";
const DATAVERSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The SQL endpoint's ports: 1433, and 5558 where 1433 is closed.
const DATAVERSE_SQL_PORTS: [u16; 2] = [1433, 5558];
/// How long one of a check's queries may take there (`DATAVERSE_SQL_TIMEOUT_IN_MS`).
const DATAVERSE_SQL_TIMEOUT: Duration = Duration::from_secs(120);
const DATAVERSE_TABLES_PER_COUNT: usize = 50;
const DATAVERSE_TABLES_PER_COLUMN_READ: usize = 20;
const DATAVERSE_TABLES_PER_DEFINITION_READ: usize = 20;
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
const DATAVERSE_CORE_TABLES: [&str; 14] = [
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

/// An environment, and the app that reads it (`DataverseConnection`).
#[derive(Clone)]
pub struct DataverseConnection {
    /// The environment's host, such as `contoso.crm.dynamics.com`.
    pub host: String,
    /// The Entra ID tenant, by ID or domain; asked of Dataverse where it is not named.
    pub tenant_id: Option<String>,
    /// The app registration's client ID.
    pub client_id: String,
    /// The app registration's client secret.
    pub client_secret: String,
    /// The tables the connection names to watch.
    pub tables: Vec<String>,
    /// The SQL endpoint's port, where the connection names one.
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
struct DataverseTable {
    logical_name: String,
    entity_set_name: String,
    table_type: String,
}

/// Result of selecting watched Dataverse tables (`DataverseTableSelection`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct DataverseTableSelection {
    tables: Vec<DataverseTable>,
    unknown_names: Vec<String>,
    unwatched_names: Vec<String>,
}

/// Tables a read skipped and Dataverse's answer (`DataverseSkippedTables`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct DataverseSkippedTables {
    logical_names: Vec<String>,
    reason: String,
}

/// Outcome of a grouped Dataverse read (`DataverseTablesRead`).
#[derive(Debug, Clone)]
struct DataverseTablesRead<T> {
    result: T,
    skipped: Vec<DataverseSkippedTables>,
    throttle: Option<EngineError>,
}

/// Whether `name` is a table's logical name: lower-case letters, digits and underscores,
/// starting with a letter.
fn is_logical_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 128
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// What was written on a database's page, read: the logical names, each once, in the order written,
/// and what is no logical name, as written (`parseWatchedDataverseTables`).
pub fn parse_watched_tables(value: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let items: Vec<&str> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split(['\r', '\n', ',', ';']).collect(),
        _ => Vec::new(),
    };
    let mut tables: Vec<String> = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    for item in items {
        let written = js::trim(item);
        if written.is_empty() {
            continue;
        }
        let name = written.to_lowercase();
        if !is_logical_name(&name) {
            let said = js::substring(written, MAX_WRITTEN_NAME_LENGTH);
            if !invalid.contains(&said) {
                invalid.push(said);
            }
        } else if !tables.contains(&name) {
            tables.push(name);
        }
    }
    (tables, invalid)
}

/// The names a store's `watchedTables` holds (`readWatchedDataverseTables`).
pub fn read_watched_dataverse_tables(value: Option<&Value>) -> Vec<String> {
    let mut tables = parse_watched_tables(value).0;
    tables.truncate(MAX_WATCHED_DATAVERSE_TABLES);
    tables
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
fn get_dataverse_authority(host: &str) -> Option<&'static str> {
    let lower = host.to_lowercase();
    if let Some(before) = lower.strip_suffix(".dynamics.com") {
        let (org, region) = before.rsplit_once('.')?;
        let digits = region.strip_prefix("crm")?;
        if digits.len() <= 3
            && digits.bytes().all(|b| b.is_ascii_digit())
            && is_organization_label(org)
        {
            return Some(PUBLIC_AUTHORITY);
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
    let text = js::trim(value);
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
        let key = js::trim(&rest[..equals]).to_lowercase();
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
            item = js::trim(&after[..semicolon]).to_string();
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
        .map(|text| js::substring(js::trim(text), max))
        .unwrap_or_default()
}

fn read_tables_list(value: Option<&Value>) -> Result<Vec<String>, EngineError> {
    let names: Vec<&str> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text
            .split(|c: char| js::is_whitespace(c) || c == ',')
            .collect(),
        _ => Vec::new(),
    };
    let mut tables = Vec::new();
    for name in names {
        let table = js::substring(js::trim(name), 200).to_lowercase();
        if table.is_empty() {
            continue;
        }
        if !is_logical_name(&table) {
            return Err(EngineError::plain(format!(
                "\"{}\" is not a table's logical name. Name tables to watch by their logical names, such as msdyn_workorder.",
                js::substring(&table, MAX_WRITTEN_NAME_LENGTH)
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
    let text = js::trim(value);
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
                js::substring(&auth_type, 40)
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
fn is_own_custom_dataverse_table(definition: &Value) -> bool {
    let logical_name = read_text_bounded(definition.get("LogicalName"), 200).to_lowercase();
    definition.get("IsCustomEntity").and_then(Value::as_bool) == Some(true)
        && has_customization_prefix(&logical_name)
        && !has_microsoft_table_prefix(&logical_name)
}

/// Selects watched, unknown, and unwatched Dataverse tables (`selectDataverseTables`).
fn select_dataverse_tables(definitions: &[Value], named: &[String]) -> DataverseTableSelection {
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
fn is_counted_dataverse_table(table: &DataverseTable) -> bool {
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
fn inline_dataverse_sql_parameters(sql: &str, params: &[String]) -> Result<String, EngineError> {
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
fn is_table_level_dataverse_error(err: &EngineError) -> bool {
    err.status_code.is_some_and(|s| s != 401) && !err.is_throttled()
}

/// Whether an error is server-side (`>= 500 || == 408`).
fn is_server_side_dataverse_error(err: &EngineError) -> bool {
    err.status_code.is_some_and(|s| s >= 500 || s == 408) && !err.is_throttled()
}

/// Finds the single logical table name referenced as a whole word in `error.reason`
/// (`getTableNamedByDataverseError`).
fn get_table_named_by_dataverse_error<'a>(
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
    (0..text.len())
        .filter_map(|at| text.get(at..at + 36))
        .find(|candidate| is_js_uuid(candidate))
        .map(str::to_lowercase)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsolateMode {
    OneByOne,
    InHalves,
}

/// Dataverse Web API client (`DataverseApi`).
struct DataverseApi {
    connection: DataverseConnection,
    retry: DataSourceHttpRetry,
    tenant_id: Option<String>,
    access_token: Option<EntraToken>,
}

impl DataverseApi {
    fn new(connection: DataverseConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        let tenant_id = connection.tenant_id.clone();
        Self {
            connection,
            retry: DataSourceHttpRetry::new(transport, classify_answer, "Dataverse"),
            tenant_id,
            access_token: None,
        }
    }

    fn without_sleep(mut self) -> Self {
        self.retry = self.retry.without_sleep();
        self
    }

    fn host(&self) -> &str {
        &self.connection.host
    }

    fn named_tables(&self) -> &[String] {
        &self.connection.tables
    }

    fn client_id(&self) -> &str {
        &self.connection.client_id
    }

    fn sql_ports(&self) -> Vec<u16> {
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
        let msg = message_of(response);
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
    async fn get_tenant_id(&mut self) -> Result<String, EngineError> {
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
        if MAY_PASS.contains(&exchange.response.status) {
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
    async fn get_access_token(&mut self) -> Result<String, EngineError> {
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
        let credential = EntraCredential::app(
            &tenant_id,
            &self.connection.client_id,
            &self.connection.client_secret,
        );
        let scope = format!("{}/.default", self.environment_url());
        let token = credential
            .token_through(&mut self.retry, authority, &scope)
            .await?;
        self.access_token = Some(token.clone());
        Ok(token.value)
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
                let snippet = js::substring(&raw_body, 80);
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

    async fn list_tables(&mut self) -> Result<Vec<Value>, EngineError> {
        let query = odata_query(&[("$select", DEFINITION_PROPERTIES)]);
        self.read_list(
            &format!("/EntityDefinitions?{query}"),
            "listing the tables (EntityDefinitions)",
        )
        .await
    }

    async fn read_table_definitions(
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

    async fn list_custom_tables(&mut self) -> Result<Vec<Value>, EngineError> {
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

    async fn count_rows(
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

    async fn read_newest_change(
        &mut self,
        entity_set_name: &str,
    ) -> Result<Option<DateTime<Utc>>, EngineError> {
        let op = format!(
            "reading the newest row of {}",
            js::substring(entity_set_name, MAX_NAME_IN_ERROR_LENGTH)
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

    async fn list_columns(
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

impl std::fmt::Debug for DataverseApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseApi")
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::reader::{
        describe_dataverse_sql_error, describe_skipped_dataverse_tables,
        describe_waiting_dataverse_tables, read_dataverse_column_type,
    };
    use super::*;
    use crate::skipped_tables::{SkippedTable, SkippedTableRead, SkippedTables};
    use ou_security_connectors::testing::{answer, with_header, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr};

    /// A collection that names no table and reads no columns.
    fn options<'a>() -> DataverseReadOptions<'a> {
        DataverseReadOptions {
            max_tables: 5_000,
            max_columns: 50_000,
            exclusions: &[],
            watched_tables: &[],
            skipped_tables: None,
            reads_columns: false,
        }
    }

    #[test]
    fn a_request_id_is_found_in_whatever_text_holds_it() {
        let id = "11111111-2222-3333-4444-555555555ABC";
        for text in [
            id.to_string(),
            format!("Überprüfung {id}"),
            format!("参照{id}。"),
        ] {
            assert_eq!(extract_guid(&text), Some(id.to_lowercase()), "{text}");
        }
        for text in ["", "Überprüfung", "参照参照参照参照参照参照参照"] {
            assert_eq!(extract_guid(text), None, "{text}");
        }
    }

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

    #[test]
    fn covers_dataverse_connection_authorities_parsing_and_helpers() {
        assert_eq!(
            get_dataverse_authority("org.crm.microsoftdynamics.us"),
            Some("login.microsoftonline.us")
        );
        assert_eq!(
            get_dataverse_authority("org.crm.appsplatform.us"),
            Some("login.microsoftonline.us")
        );
        assert_eq!(
            get_dataverse_authority("org.crm.dynamics.cn"),
            Some("login.chinacloudapi.cn")
        );
        assert_eq!(get_dataverse_authority("org.crm9999.dynamics.com"), None);
        assert_eq!(get_dataverse_authority("example.com"), None);
        assert_eq!(
            get_dataverse_organization("contoso.crm.dynamics.com"),
            "contoso"
        );

        // Quoted values, http:// scheme, port stripping, sqlPort 1433 & 5558, invalid sqlPort, bad tenant/tables.
        let conn = read_dataverse_connection(
            "Url='http://contoso.crm.dynamics.com:443/path';ClientId='11111111-2222-3333-4444-555555555555';ClientSecret=\"s3;cr3t\";SqlPort=5558;Tables='account, ,contact'",
        );
        assert!(conn.is_ok());
        if let Ok(c) = conn {
            assert_eq!(c.sql_port, Some(5558));
            assert_eq!(c.tables, vec!["account", "contact"]);
            assert!(format!("{c:?}").contains("contoso.crm.dynamics.com"));
            assert!(!format!("{c:?}").contains("s3;cr3t"));
        }
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s","sqlPort":1433,"tables":["account"]}"#).is_ok());
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s","sqlPort":9999}"#).is_err());
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://bad.example.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s"}"#).is_err());
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://contoso.crm.dynamics.com","tenantId":"bad tenant!","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s"}"#).is_err());
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"not-a-uuid","clientSecret":"s"}"#).is_err());
        assert!(read_dataverse_connection(r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s","tables":["BAD-NAME"]}"#).is_err());

        // Too many tables rejected.
        let too_many: Vec<String> = (0..=MAX_WATCHED_DATAVERSE_TABLES)
            .map(|i| format!("t_{i}"))
            .collect();
        assert!(read_tables_list(Some(&json!(too_many))).is_err());

        // inline_dataverse_sql_parameters edge cases: empty params, missing @pN, doubled quotes.
        assert_eq!(
            inline_dataverse_sql_parameters("SELECT 1", &[])
                .ok()
                .as_deref(),
            Some("SELECT 1")
        );
        assert!(inline_dataverse_sql_parameters("SELECT @p2", &["a".to_string()]).is_err());
        assert_eq!(
            inline_dataverse_sql_parameters("SELECT 'it''s @p0', @p0", &["v".to_string()])
                .ok()
                .as_deref(),
            Some("SELECT 'it''s @p0', N'v'")
        );

        // Error codes, request IDs, challenge tenant extraction, column types, warning formatters.
        assert_eq!(
            dataverse_error_code_of(&answer(400, &json!({"error":{"code":"0x00000000"}}))),
            None
        );
        assert_eq!(
            dataverse_error_code_of(&answer(400, &json!({"error":{"code":"bad code!"}}))),
            None
        );
        let guid = "11111111-2222-3333-4444-555555555555";
        let resp_hdr = with_header(
            answer(500, &json!({})),
            "x-ms-request-id",
            &format!("req={guid}"),
        );
        assert_eq!(dataverse_request_id_of(&resp_hdr).as_deref(), Some(guid));
        assert_eq!(
            extract_tenant_from_challenge(&format!("Bearer authorization_uri=\"https://login.microsoftonline.com/{guid}/oauth2/authorize\"")).as_deref(),
            Some(guid)
        );
        assert!(classify_answer(&answer(429, &json!({}))).is_some());
        assert!(classify_answer(&answer(503, &json!({}))).is_some());

        assert_eq!(
            read_dataverse_column_type(&json!({"AttributeTypeName":{"Value":"StringType"}})),
            "string"
        );
        assert_eq!(read_dataverse_column_type(&json!({})), "unknown");
        assert!(describe_dataverse_sql_error(true, "Login failed").contains("refused the app"));
        assert!(describe_dataverse_sql_error(false, "timeout").contains("could not be reached"));
        let many_skipped = vec![DataverseSkippedTables {
            logical_names: vec![
                "a".into(),
                "b".into(),
                "c".into(),
                "d".into(),
                "e".into(),
                "f".into(),
            ],
            reason: "denied".into(),
        }];
        assert!(describe_skipped_dataverse_tables("The rows", &many_skipped)
            .is_some_and(|s| s.contains("6 tables") && s.contains("...")));
        let wait_many = vec![
            SkippedTable {
                table: "a".into(),
                read: SkippedTableRead::RowCount,
                reason: "r".into(),
                since: "2026-01-01T00:00:00Z".into(),
                next_try_at: "2026-01-02T00:00:00Z".into(),
                refusals: 1,
            },
            SkippedTable {
                table: "b".into(),
                read: SkippedTableRead::RowCount,
                reason: "r".into(),
                since: "2026-01-01T00:00:00Z".into(),
                next_try_at: "2026-01-02T00:00:00Z".into(),
                refusals: 1,
            },
        ];
        assert!(
            describe_waiting_dataverse_tables(&wait_many).is_some_and(|s| s.contains("2 tables"))
        );
    }

    #[tokio::test]
    async fn dataverse_api_handles_tenant_discovery_pagination_halving_one_by_one_and_throttle() {
        let tid = "22222222-3333-4444-5555-666666666666";
        let conn = read_dataverse_connection(
            r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s3cr3t"}"#,
        );
        assert!(conn.is_ok());
        let Ok(conn) = conn else { return };

        // 1. Tenant discovery from WWW-Authenticate + token error + missing challenge + outage.
        let bad_challenge = FakeApi::new(|_, _| Ok(HttpResponse::new(401, "", BTreeMap::new())));
        let mut api_no_tid = DataverseApi::new(conn.clone(), bad_challenge).without_sleep();
        assert!(api_no_tid.get_tenant_id().await.is_err());

        let tid_503 = FakeApi::new(|_, _| Ok(HttpResponse::new(503, "down", BTreeMap::new())));
        let mut api_503 = DataverseApi::new(conn.clone(), tid_503).without_sleep();
        assert!(api_503.get_tenant_id().await.is_err());

        let tok_refused = FakeApi::new(move |req, _| {
            if req.url.ends_with("/api/data/v9.2/") {
                Ok(with_header(
                    HttpResponse::new(401, "", BTreeMap::new()),
                    "WWW-Authenticate",
                    &format!(
                        "Bearer authorization_uri=https://login.microsoftonline.com/{tid}/oauth2"
                    ),
                ))
            } else {
                Ok(answer(401, &json!({"error_description": "bad s3cr3t"})))
            }
        });
        let mut api_refused = DataverseApi::new(conn.clone(), tok_refused).without_sleep();
        let err = api_refused.get_access_token().await;
        assert!(err.is_err());
        if let Err(e) = err {
            assert!(!e.message.contains("s3cr3t"));
        }

        // 2. Pagination (nextLink valid + untrusted nextLink rejected) + no-value body error.
        let pag_api = FakeApi::new(move |req, _| {
            if req.url.ends_with("/api/data/v9.2/") {
                Ok(with_header(
                    HttpResponse::new(401, "", BTreeMap::new()),
                    "WWW-Authenticate",
                    &format!(
                        "Bearer authorization_uri=https://login.microsoftonline.com/{tid}/oauth2"
                    ),
                ))
            } else if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok-pag", "expires_in": "3600"}),
                ))
            } else if req.url.contains("page=2") {
                Ok(answer(
                    200,
                    &json!({
                        "value": [{"LogicalName": "contact", "EntitySetName": "contacts"}],
                        "@odata.nextLink": "https://evil.example.com/api/data/v9.2/EntityDefinitions"
                    }),
                ))
            } else {
                Ok(answer(
                    200,
                    &json!({
                        "value": [{"LogicalName": "account", "EntitySetName": "accounts"}, "ignored"],
                        "@odata.nextLink": "https://contoso.crm.dynamics.com/api/data/v9.2/EntityDefinitions?page=2"
                    }),
                ))
            }
        });
        let mut api_pag = DataverseApi::new(conn.clone(), pag_api).without_sleep();
        assert!(format!("{api_pag:?}").contains("contoso.crm.dynamics.com"));
        assert!(api_pag.list_tables().await.is_err());

        // 3. InHalves isolation when error doesn't name a table + 429 throttle + OneByOne isolation
        //    (stopping after MAX_TABLES_FAILED_IN_A_ROW consecutive failures) + read_newest_change fallback.
        let iso_api = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "tok-iso", "expires_in": 3600}),
                ));
            }
            if req.url.contains("RetrieveTotalRecordCount") {
                if req.url.contains("bad_t") {
                    return Ok(answer(
                        400,
                        &json!({"error": {"code": "0x80040216", "message": "generic failure"}}),
                    ));
                }
                return Ok(answer(
                    200,
                    &json!({"EntityRecordCountCollection": {"Keys": ["good_a", "good_b"], "Values": ["10", 20.0]}}),
                ));
            }
            if req.url.contains("EntityDefinitions") {
                // Fail every multi-table and individual request to exercise OneByOne 3-in-a-row breaker.
                return Ok(answer(403, &json!({"error": {"message": "forbidden"}})));
            }
            if req.url.contains("accounts") && req.url.contains("modifiedon") {
                return Ok(answer(
                    400,
                    &json!({"error": {"message": "Could not find a property named 'modifiedon'"}}),
                ));
            }
            if req.url.contains("accounts") && req.url.contains("createdon") {
                return Ok(answer(
                    200,
                    &json!({"value": [{"createdon": "2026-06-01T10:00:00Z"}]}),
                ));
            }
            Ok(answer(200, &json!({"value": []})))
        });
        let conn_tid = read_dataverse_connection(
            r#"{"environmentUrl":"https://contoso.crm.dynamics.com","tenantId":"contoso.onmicrosoft.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s3cr3t"}"#,
        );
        if let Ok(c) = conn_tid {
            let mut api = DataverseApi::new(c.clone(), iso_api).without_sleep();
            let counted = api
                .count_rows(&["good_a".into(), "bad_t".into(), "good_b".into()])
                .await;
            assert!(counted.is_ok());
            if let Ok(r) = counted {
                assert_eq!(r.result.get("good_a"), Some(&10));
                assert_eq!(r.skipped.len(), 1);
                assert_eq!(r.skipped[0].logical_names, vec!["bad_t"]);
            }
            // OneByOne with 5 tables hits MAX_TABLES_FAILED_IN_A_ROW = 3 and skips tail.
            let cols = api
                .list_columns(&["a".into(), "b".into(), "c".into(), "d".into(), "e".into()])
                .await;
            assert!(cols.is_ok());
            if let Ok(r) = cols {
                assert!(!r.skipped.is_empty());
            }
            // read_newest_change falls back from modifiedon to createdon.
            let newest = api.read_newest_change("accounts").await;
            assert!(newest.is_ok());
            assert!(newest.ok().flatten().is_some());

            // 4. A full read: 500 fallback to read_table_definitions + list_custom_tables,
            //    skipped table memory due retry, read_changes parallel failure & throttle, read_columns!
            let cat_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    return Ok(answer(
                        200,
                        &json!({"access_token": "tok-cat", "expires_in": 3600}),
                    ));
                }
                if req.url.contains("EntityDefinitions") && !req.url.contains("$filter") {
                    return Ok(answer(500, &json!({"error": {"message": "too large"}})));
                }
                if req.url.contains("$filter=IsCustomEntity") {
                    return Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "cr1_order", "EntitySetName": "cr1_orders", "TableType": "Standard", "IsCustomEntity": true}
                        ]}),
                    ));
                }
                if req.url.contains("$expand") {
                    return Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "Attributes": [
                                {"LogicalName": "accountid", "AttributeType": "Uniqueidentifier", "RequiredLevel": {"Value": "SystemRequired"}, "ColumnNumber": 1},
                                {"LogicalName": "hidden", "IsValidForRead": false}
                            ]}
                        ]}),
                    ));
                }
                if req.url.contains("EntityDefinitions") {
                    return Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}
                        ]}),
                    ));
                }
                if req.url.contains("RetrieveTotalRecordCount") {
                    if req.url.contains("cr1_order") {
                        return Ok(answer(
                            400,
                            &json!({"error": {"message": "Entity cr1_order refused"}}),
                        ));
                    }
                    return Ok(answer(
                        200,
                        &json!({"EntityRecordCountCollection": {"Keys": ["account"], "Values": [5]}}),
                    ));
                }
                if req.url.contains("cr1_orders") {
                    return Ok(answer(
                        403,
                        &json!({"error": {"message": "no read on cr1_orders"}}),
                    ));
                }
                Ok(answer(
                    200,
                    &json!({"value": [{"modifiedon": "2026-06-01T11:00:00Z"}]}),
                ))
            });
            let api_cat = DataverseApi::new(c.clone(), Arc::clone(&cat_transport)).without_sleep();
            let mut reader = DataverseReader::of(api_cat, cat_transport);
            assert!(format!("{reader:?}").contains("contoso.crm.dynamics.com"));
            assert_eq!(reader.host(), "contoso.crm.dynamics.com");
            let named = ["nonexistent_tbl".to_string()];
            let refused = SkippedTables {
                fingerprint: String::new(),
                tables: vec![SkippedTable {
                    table: "cr1_order".to_string(),
                    read: SkippedTableRead::RowCount,
                    reason: "old".to_string(),
                    since: "2020-01-01T00:00:00Z".to_string(),
                    next_try_at: "2020-01-02T00:00:00Z".to_string(),
                    refusals: 1,
                }],
            };
            let read = reader
                .read(&DataverseReadOptions {
                    watched_tables: &named,
                    skipped_tables: Some(&refused),
                    reads_columns: true,
                    ..options()
                })
                .await;
            assert!(read.is_ok());
            if let Ok(r) = read {
                assert!(r.is_partial);
                assert_eq!(r.unwatched_tables, None);
                let names: Vec<&str> = r.tables.iter().map(|t| t.name.as_str()).collect();
                assert_eq!(names, vec!["account", "cr1_order"]);
                assert_eq!(r.tables[0].entity_set_name, "accounts");
                assert_eq!(r.tables[0].columns.as_ref().map(Vec::len), Some(1));
                assert_eq!(r.tables[1].columns, None);
                assert!(r.warnings.iter().any(|w| w.contains("smaller requests")));
                assert!(r.warnings.iter().any(|w| w.contains("nonexistent_tbl")));
            }
            // Closing without a connection to the SQL endpoint does nothing.
            reader.close().await;

            // 5. Further answers of the API:
            //    - non-array value response, token 500 outage, 401 list_tables non-server error,
            //    - 429 throttling in list_definitions + read_changes, custom tables 403 warning,
            //    - read_rows 500 error & due retry, read_columns 500 error & due retry,
            //    - read_changes consecutive outages (unasked_tail) + token failure.
            let bad_body_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    Ok(answer(
                        200,
                        &json!({"access_token": "tok-bb", "expires_in": 3600}),
                    ))
                } else {
                    Ok(answer(200, &json!({"not_value": 1})))
                }
            });
            let mut api_bb = DataverseApi::new(c.clone(), bad_body_transport).without_sleep();
            assert!(api_bb.list_tables().await.is_err());
            // Second call hits cached token branch (expires_at_ms - 60_000 > now_ms).
            assert!(api_bb.list_tables().await.is_err());

            let outage_tok_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|_, _| {
                Ok(answer(
                    503,
                    &json!({"error_description": "entra unavailable"}),
                ))
            });
            let mut api_outage = DataverseApi::new(c.clone(), outage_tok_transport).without_sleep();
            let err_outage = api_outage.get_access_token().await;
            assert!(err_outage
                .err()
                .is_some_and(|e| e.message.contains("could not sign the app in")));

            // 401 on list_tables is NOT server-side: the read fails at once.
            let unauth_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    Ok(answer(
                        200,
                        &json!({"access_token": "tok-401", "expires_in": 3600}),
                    ))
                } else {
                    Ok(answer(401, &json!({"error": {"message": "unauthorized"}})))
                }
            });
            let mut cat_401 = DataverseReader::of(
                DataverseApi::new(c.clone(), Arc::clone(&unauth_transport)).without_sleep(),
                unauth_transport,
            );
            assert!(cat_401.read(&options()).await.is_err());

            // 429 throttle during read_table_definitions fallback marks unread & skips rows/changes/columns.
            let throttled_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    Ok(answer(
                        200,
                        &json!({"access_token": "tok-429", "expires_in": 3600}),
                    ))
                } else if req.url.contains("EntityDefinitions") && !req.url.contains("$filter") {
                    Ok(answer(500, &json!({"error": {"message": "too big"}})))
                } else if req.url.contains("account") {
                    Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}
                        ]}),
                    ))
                } else {
                    Ok(with_header(
                        answer(429, &json!({"error": {"message": "throttled"}})),
                        "Retry-After",
                        "120",
                    ))
                }
            });
            let mut cat_429 = DataverseReader::of(
                DataverseApi::new(c.clone(), Arc::clone(&throttled_transport)).without_sleep(),
                throttled_transport,
            );
            if let Ok(r) = cat_429.read(&options()).await {
                assert!(r.is_partial);
                assert!(r.warnings.iter().any(|w| w.contains("next collection")));
            }

            // list_custom_tables 403 warning + read_rows 401 error + read_changes 429 throttle + read_columns due retry & error.
            let partial_err_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    Ok(answer(
                        200,
                        &json!({"access_token": "tok-pe", "expires_in": 3600}),
                    ))
                } else if req.url.contains("EntityDefinitions") && !req.url.contains("$filter") {
                    Ok(answer(500, &json!({"error": {"message": "too large"}})))
                } else if req.url.contains("$filter=IsCustomEntity") {
                    Ok(answer(
                        403,
                        &json!({"error": {"message": "no custom list"}}),
                    ))
                } else if req.url.contains("$expand") {
                    Ok(answer(
                        401,
                        &json!({"error": {"message": "columns auth denied"}}),
                    ))
                } else if req.url.contains("EntityDefinitions") {
                    Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "contact", "EntitySetName": "contacts", "TableType": "Standard", "IsCustomEntity": false}
                        ]}),
                    ))
                } else if req.url.contains("RetrieveTotalRecordCount") {
                    Ok(answer(
                        401,
                        &json!({"error": {"message": "rows auth denied"}}),
                    ))
                } else if req.url.contains("contacts") {
                    Ok(with_header(
                        answer(429, &json!({"error": {"message": "rate limit"}})),
                        "Retry-After",
                        "90",
                    ))
                } else {
                    Ok(answer(
                        503,
                        &json!({"error": {"message": "transient outage"}}),
                    ))
                }
            });
            let mut cat_pe = DataverseReader::of(
                DataverseApi::new(c.clone(), Arc::clone(&partial_err_transport)).without_sleep(),
                partial_err_transport,
            );
            let refused_pe = SkippedTables {
                fingerprint: String::new(),
                tables: vec![SkippedTable {
                    table: "account".to_string(),
                    read: SkippedTableRead::Columns,
                    reason: "prev".to_string(),
                    since: "2020-01-01T00:00:00Z".to_string(),
                    next_try_at: "2020-01-02T00:00:00Z".to_string(),
                    refusals: 1,
                }],
            };
            let read_pe = cat_pe
                .read(&DataverseReadOptions {
                    skipped_tables: Some(&refused_pe),
                    ..options()
                })
                .await;
            if let Ok(r) = read_pe {
                assert!(r
                    .warnings
                    .iter()
                    .any(|w| w.contains("custom tables could not be listed")));
                assert!(r
                    .warnings
                    .iter()
                    .any(|w| w.contains("Row counts were left out")));
                assert!(r
                    .warnings
                    .iter()
                    .any(|w| w.contains("last changed could not be read")));
            }

            // 6. Due retries for RowCount & Columns succeeding + read_changes outages stopping early (unasked_tail).
            let due_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    Ok(answer(
                        200,
                        &json!({"access_token": "tok-due", "expires_in": 3600}),
                    ))
                } else if req.url.contains("$expand") {
                    Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "Attributes": [
                                {"LogicalName": "accountid", "AttributeType": "Uniqueidentifier", "ColumnNumber": 1}
                            ]},
                            {"LogicalName": "contact", "Attributes": [
                                {"LogicalName": "contactid", "AttributeType": "Uniqueidentifier", "ColumnNumber": 1}
                            ]}
                        ]}),
                    ))
                } else if req.url.contains("EntityDefinitions") {
                    Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "contact", "EntitySetName": "contacts", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "lead", "EntitySetName": "leads", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "opportunity", "EntitySetName": "opportunities", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "incident", "EntitySetName": "incidents", "TableType": "Standard", "IsCustomEntity": false},
                            {"LogicalName": "task", "EntitySetName": "tasks", "TableType": "Standard", "IsCustomEntity": false}
                        ]}),
                    ))
                } else if req.url.contains("RetrieveTotalRecordCount") {
                    Ok(answer(
                        200,
                        &json!({"EntityRecordCountCollection": {"Keys": ["account", "contact"], "Values": [5, 7]}}),
                    ))
                } else {
                    // Network/401 error increments outages_in_a_row -> stops early leaving unasked_tail!
                    Ok(answer(
                        401,
                        &json!({"error": {"message": "change auth denied"}}),
                    ))
                }
            });
            let mut cat_due = DataverseReader::of(
                DataverseApi::new(c.clone(), Arc::clone(&due_transport)).without_sleep(),
                due_transport,
            );
            let fp_defs = vec![
                json!({"LogicalName": "account", "EntitySetName": "accounts"}),
                json!({"LogicalName": "contact", "EntitySetName": "contacts"}),
                json!({"LogicalName": "lead", "EntitySetName": "leads"}),
                json!({"LogicalName": "opportunity", "EntitySetName": "opportunities"}),
                json!({"LogicalName": "incident", "EntitySetName": "incidents"}),
                json!({"LogicalName": "task", "EntitySetName": "tasks"}),
            ];
            let fp = cat_due.compute_fingerprint(&fp_defs, &[]);
            let refused_due = SkippedTables {
                fingerprint: fp,
                tables: vec![
                    SkippedTable {
                        table: "account".to_string(),
                        read: SkippedTableRead::RowCount,
                        reason: "old".to_string(),
                        since: "2020-01-01T00:00:00Z".to_string(),
                        next_try_at: "2020-01-02T00:00:00Z".to_string(),
                        refusals: 1,
                    },
                    SkippedTable {
                        table: "account".to_string(),
                        read: SkippedTableRead::Columns,
                        reason: "old".to_string(),
                        since: "2020-01-01T00:00:00Z".to_string(),
                        next_try_at: "2020-01-02T00:00:00Z".to_string(),
                        refusals: 1,
                    },
                ],
            };
            let read_due = cat_due
                .read(&DataverseReadOptions {
                    skipped_tables: Some(&refused_due),
                    ..options()
                })
                .await;
            if let Ok(r) = read_due {
                assert!(r
                    .tables
                    .iter()
                    .any(|t| t.name == "account" && t.estimated_rows == Some(5)));
                assert!(r.warnings.iter().any(|w| w.contains("not asked this time")));
            }
        }
    }

    /// The clocks of the environment and of the reader differ a little.
    #[tokio::test]
    async fn a_row_ahead_of_the_clock_changed_just_now() -> Result<(), Box<dyn std::error::Error>> {
        let transport = FakeApi::new(|req, _| {
            let body = if req.url.contains("/oauth2/v2.0/token") {
                json!({"access_token": "tok", "expires_in": 3600})
            } else if req.url.contains("EntityDefinitions") {
                json!({"value": [
                    {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false},
                    {"LogicalName": "contact", "EntitySetName": "contacts", "TableType": "Standard", "IsCustomEntity": false}
                ]})
            } else if req.url.contains("RetrieveTotalRecordCount") {
                json!({"EntityRecordCountCollection": {"Keys": ["account"], "Values": [3]}})
            } else if req.url.contains("/accounts?") {
                json!({"value": [{"modifiedon": (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339()}]})
            } else {
                json!({"value": []})
            };
            Ok(answer(200, &body))
        });
        let connection = read_dataverse_connection(
            r#"{"url":"https://org.crm.dynamics.com","tenantId":"11111111-1111-1111-1111-111111111111","clientId":"22222222-2222-2222-2222-222222222222","clientSecret":"test-secret"}"#,
        )
        .map_err(EngineError::into_message)?;
        let read = DataverseReader::new(connection, transport)
            .read(&options())
            .await
            .map_err(EngineError::into_message)?;
        let ages: Vec<(&str, Option<u64>)> = read
            .tables
            .iter()
            .map(|table| (table.name.as_str(), table.seconds_since_change))
            .collect();
        assert_eq!(ages, [("account", Some(0)), ("contact", None)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_read_covers_the_fallback_throttles_due_errors_and_sql_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let conn_json = json!({
            "url": "https://org.crm.dynamics.com",
            "tenantId": "11111111-1111-1111-1111-111111111111",
            "clientId": "22222222-2222-2222-2222-222222222222",
            "clientSecret": "test-secret",
        })
        .to_string();

        // 1. A single waiting table, more unknown names than a warning lists, and no columns asked for.
        let open_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else if req.url.contains("EntityDefinitions") {
                Ok(answer(
                    200,
                    &json!({"value": [
                        {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}
                    ]}),
                ))
            } else if req.url.contains("RetrieveTotalRecordCount") {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "row count forbidden"}}),
                ))
            } else {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "change forbidden"}}),
                ))
            }
        });
        let base_conn = read_dataverse_connection(&conn_json).map_err(EngineError::into_message)?;
        let mut cat = DataverseReader::new(base_conn.clone(), Arc::clone(&open_transport));
        let missing: Vec<String> = (1..=22).map(|i| format!("missing_tbl_{i}")).collect();
        let fp = cat.compute_fingerprint(
            &[json!({"LogicalName": "account", "EntitySetName": "accounts"})],
            &missing,
        );
        let refused_many = SkippedTables {
            fingerprint: fp,
            tables: vec![SkippedTable {
                table: "account".to_string(),
                read: SkippedTableRead::RowCount,
                reason: "prev".to_string(),
                since: "2020-01-01T00:00:00Z".to_string(),
                next_try_at: "2099-01-01T00:00:00Z".to_string(),
                refusals: 1,
            }],
        };
        let r = cat
            .read(&DataverseReadOptions {
                watched_tables: &missing,
                skipped_tables: Some(&refused_many),
                ..options()
            })
            .await
            .map_err(EngineError::into_message)?;
        assert!(r.tables.iter().all(|t| t.columns.is_none()));
        assert!(r.warnings.iter().any(|w| w.contains(", ...")));
        assert!(r
            .warnings
            .iter()
            .any(|w| w.contains("1 table Dataverse refused before")));

        // 2. list_definitions server-side 500 -> read_table_definitions throttled (429) & empty definitions error.
        let empty_500_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else if req.url.contains("$filter=") {
                Ok(answer(200, &json!({"value": []})))
            } else {
                Ok(answer(
                    500,
                    &json!({"error": {"message": "server exploded"}}),
                ))
            }
        });
        let mut cat_empty = DataverseReader::of(
            DataverseApi::new(base_conn.clone(), Arc::clone(&empty_500_transport)).without_sleep(),
            empty_500_transport,
        );
        assert!(cat_empty.read(&options()).await.is_err());

        // 3. list_definitions server-side 500 -> partial named definitions with 429 throttle + column due-retry error.
        let filter_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let filter_calls_ref = Arc::clone(&filter_calls);
        let throttle_500_transport: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else if req.url.contains("$filter=") {
                let n = filter_calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    Ok(answer(
                        200,
                        &json!({"value": [
                            {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}
                        ]}),
                    ))
                } else {
                    Ok(with_header(
                        answer(429, &json!({"error": {"message": "too many requests"}})),
                        "retry-after",
                        "1",
                    ))
                }
            } else if req.url.contains("EntityDefinitions") {
                Ok(answer(
                    500,
                    &json!({"error": {"message": "list all failed"}}),
                ))
            } else {
                Ok(answer(200, &json!({"value": []})))
            }
        });
        let mut cat_th = DataverseReader::of(
            DataverseApi::new(base_conn.clone(), Arc::clone(&throttle_500_transport))
                .without_sleep(),
            throttle_500_transport,
        );
        let th_read = cat_th
            .read(&options())
            .await
            .map_err(EngineError::into_message)?;
        assert!(th_read.is_partial);

        // 4. Column read error on due retry & batch error.
        let col_err_transport: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else if req.url.contains("$expand") {
                if req.url.contains("account") {
                    Ok(answer(
                        401,
                        &json!({"error": {"message": "col due unauthorized"}}),
                    ))
                } else {
                    Ok(answer(200, &json!({"value": []})))
                }
            } else if req.url.contains("EntityDefinitions") {
                Ok(answer(
                    200,
                    &json!({"value": [
                        {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false},
                        {"LogicalName": "contact", "EntitySetName": "contacts", "TableType": "Standard", "IsCustomEntity": false}
                    ]}),
                ))
            } else if req.url.contains("RetrieveTotalRecordCount") {
                Ok(answer(
                    200,
                    &json!({"EntityRecordCountCollection": {"Keys": ["account"], "Values": [1]}}),
                ))
            } else {
                Ok(answer(200, &json!({"value": []})))
            }
        });
        let mut cat_col_err = DataverseReader::of(
            DataverseApi::new(base_conn, Arc::clone(&col_err_transport)).without_sleep(),
            col_err_transport,
        );
        let fp2 = cat_col_err.compute_fingerprint(
            &[
                json!({"LogicalName": "account", "EntitySetName": "accounts"}),
                json!({"LogicalName": "contact", "EntitySetName": "contacts"}),
            ],
            &[],
        );
        let refused_col = SkippedTables {
            fingerprint: fp2,
            tables: vec![SkippedTable {
                table: "account".to_string(),
                read: SkippedTableRead::Columns,
                reason: "prev".to_string(),
                since: "2020-01-01T00:00:00Z".to_string(),
                next_try_at: "2020-01-02T00:00:00Z".to_string(),
                refusals: 1,
            }],
        };
        let r_col = cat_col_err
            .read(&DataverseReadOptions {
                skipped_tables: Some(&refused_col),
                reads_columns: true,
                ..options()
            })
            .await
            .map_err(EngineError::into_message)?;
        assert!(r_col
            .warnings
            .iter()
            .any(|w| w.contains("Columns were not read")));

        // 5. A query opens the SQL endpoint only at an address the caller may reach.
        let mut sql = DataverseReader::new(
            read_dataverse_connection(&conn_json).map_err(EngineError::into_message)?,
            open_transport,
        );
        let unknown = sql.query("SELECT 1", &[], &[]).await.err();
        assert!(unknown.is_some_and(|e| e.message.contains("No address")));
        let closed = [IpAddr::V4(Ipv4Addr::LOCALHOST)];
        assert!(sql.query("SELECT 1", &[], &closed).await.is_err());
        sql.close().await;

        Ok(())
    }

    #[tokio::test]
    async fn read_in_groups_halving_isolation_and_due_column_retry_recovery(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let conn = read_dataverse_connection(
            r#"{"url":"https://org.crm.dynamics.com","tenantId":"11111111-1111-1111-1111-111111111111","clientId":"22222222-2222-2222-2222-222222222222","clientSecret":"test-secret"}"#,
        )
        .map_err(EngineError::into_message)?;

        // 1. InHalves where both halves fail without naming a table skips the whole chunk.
        let both_fail: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "Principal is missing prvRead privilege"}}),
                ))
            }
        });
        let mut api_both = DataverseApi::new(conn.clone(), both_fail).without_sleep();
        let res_both = api_both
            .count_rows(&[
                "alpha".to_string(),
                "beta".to_string(),
                "gamma".to_string(),
                "delta".to_string(),
            ])
            .await
            .map_err(EngineError::into_message)?;
        assert!(res_both.result.is_empty());
        assert_eq!(res_both.skipped.len(), 1);
        assert_eq!(res_both.skipped[0].logical_names.len(), 4);

        // 2. InHalves where left names a bad table and retry succeeds, while right names one and
        //    leaves one failing single table.
        let split_named: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ));
            }
            let has_a = req.url.contains("alpha");
            let has_b = req.url.contains("beta");
            let has_g = req.url.contains("gamma");
            let has_d = req.url.contains("delta");
            if has_a && has_b && has_g && has_d {
                Ok(answer(
                    400,
                    &json!({"error": {"message": "Generic batch failure"}}),
                ))
            } else if has_a && has_b {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "The table 'beta' cannot be read."}}),
                ))
            } else if has_a && !has_b {
                Ok(answer(
                    200,
                    &json!({"EntityRecordCountCollection": {"Keys": ["alpha"], "Values": [42]}}),
                ))
            } else if has_g && has_d {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "The table 'gamma' cannot be read."}}),
                ))
            } else {
                Ok(answer(
                    403,
                    &json!({"error": {"message": "Table access denied"}}),
                ))
            }
        });
        let mut api_split = DataverseApi::new(conn.clone(), split_named).without_sleep();
        let res_split = api_split
            .count_rows(&[
                "alpha".to_string(),
                "beta".to_string(),
                "gamma".to_string(),
                "delta".to_string(),
            ])
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(res_split.result.get("alpha"), Some(&42));
        let skipped_names: Vec<&str> = res_split
            .skipped
            .iter()
            .flat_map(|s| s.logical_names.iter().map(String::as_str))
            .collect();
        assert!(skipped_names.contains(&"beta"));
        assert!(skipped_names.contains(&"gamma"));
        assert!(skipped_names.contains(&"delta"));

        // 3. Due column retry succeeds and forgets the table's earlier refusal.
        let due_col_ok: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({"access_token": "tok", "expires_in": 3600}),
                ))
            } else if req.url.contains("$expand") {
                Ok(answer(
                    200,
                    &json!({"value": [{
                        "LogicalName": "account",
                        "Attributes": [{
                            "LogicalName": "name",
                            "AttributeTypeName": {"Value": "StringType"},
                            "RequiredLevel": {"Value": "ApplicationRequired"}
                        }]
                    }]}),
                ))
            } else if req.url.contains("EntityDefinitions") {
                Ok(answer(
                    200,
                    &json!({"value": [
                        {"LogicalName": "account", "EntitySetName": "accounts", "TableType": "Standard", "IsCustomEntity": false}
                    ]}),
                ))
            } else if req.url.contains("RetrieveTotalRecordCount") {
                Ok(answer(
                    200,
                    &json!({"EntityRecordCountCollection": {"Keys": ["account"], "Values": [7]}}),
                ))
            } else {
                Ok(answer(200, &json!({"value": []})))
            }
        });
        let mut reader = DataverseReader::of(
            DataverseApi::new(conn, Arc::clone(&due_col_ok)).without_sleep(),
            due_col_ok,
        );
        let fp = reader.compute_fingerprint(
            &[json!({"LogicalName": "account", "EntitySetName": "accounts"})],
            &[],
        );
        let due_refused = SkippedTables {
            fingerprint: fp,
            tables: vec![SkippedTable {
                table: "account".to_string(),
                read: SkippedTableRead::Columns,
                reason: "prev".to_string(),
                since: "2020-01-01T00:00:00Z".to_string(),
                next_try_at: "2020-01-02T00:00:00Z".to_string(),
                refusals: 1,
            }],
        };
        let read = reader
            .read(&DataverseReadOptions {
                skipped_tables: Some(&due_refused),
                reads_columns: true,
                ..options()
            })
            .await
            .map_err(EngineError::into_message)?;
        let acct = read
            .tables
            .iter()
            .find(|t| t.name == "account")
            .ok_or("account missing")?;
        assert_eq!(acct.columns.as_ref().map(Vec::len), Some(1));
        assert!(read
            .skipped_tables
            .as_ref()
            .is_none_or(|s| s.tables.is_empty()));
        Ok(())
    }
}
