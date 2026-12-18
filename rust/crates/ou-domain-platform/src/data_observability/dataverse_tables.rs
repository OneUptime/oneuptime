//! The tables of a Dataverse environment named to watch beside its core business tables and its
//! own custom ones (Node's `DataverseWatchedTables.ts`, and the connection of `DataverseApi.ts`,
//! at `9d77202ce4e`).
//!
//! They are named in two places: on the database's Settings page, and in the connection string's
//! `tables`. The connection string holds a secret, so only its names are ever read for a page.

use crate::data_observability::js::{clamp_utf16, is_js_white_space, js_trim};
use ou_database_agent::js::{is_js_uuid, js_number};
use serde_json::{Map, Value};

/// The most tables one environment names to watch, in either place.
pub const MAX_WATCHED_DATAVERSE_TABLES: usize = 500;
/// The longest name an answer says back.
const MAX_WRITTEN_NAME_LENGTH: usize = 60;
/// The SQL endpoint's ports: 1433, and 5558 where 1433 is closed.
const DATAVERSE_SQL_PORTS: [f64; 2] = [1433.0, 5558.0];

/// Whether `name` is a table's logical name: lower-case letters, digits and underscores,
/// starting with a letter.
fn is_logical_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 128
        && characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// What was written, read: the logical names, each once, in the order written, and what is no
/// logical name, as written (`parseWatchedDataverseTables`).
fn parse_watched_tables(value: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let items: Vec<&str> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split(['\r', '\n', ',', ';']).collect(),
        _ => Vec::new(),
    };
    let mut tables: Vec<String> = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    for item in items {
        let written = js_trim(item);
        if written.is_empty() {
            continue;
        }
        let name = written.to_lowercase();
        if !is_logical_name(&name) {
            let said = clamp_utf16(written, MAX_WRITTEN_NAME_LENGTH).into_owned();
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

fn describe_invalid(invalid: &[String]) -> String {
    let quoted: Vec<String> = invalid
        .iter()
        .take(3)
        .map(|name| format!("\"{name}\""))
        .collect();
    let named = if invalid.len() > 3 {
        format!("{}, ...", quoted.join(", "))
    } else {
        quoted.join(", ")
    };
    if invalid.len() == 1 {
        format!("{named} is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.")
    } else {
        format!("{named} are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.")
    }
}

/// What a store keeps of the tables named, or why it cannot
/// (`normalizeWatchedDataverseTables`): none leaves only the default tables.
pub fn normalize_watched_dataverse_tables(
    value: Option<&Value>,
) -> Result<Option<Vec<String>>, String> {
    let (tables, invalid) = parse_watched_tables(value);
    if !invalid.is_empty() {
        return Err(describe_invalid(&invalid));
    }
    if tables.len() > MAX_WATCHED_DATAVERSE_TABLES {
        return Err(format!(
            "{} tables are named: name at most {MAX_WATCHED_DATAVERSE_TABLES}.",
            tables.len()
        ));
    }
    Ok((!tables.is_empty()).then_some(tables))
}

/// A connection string's `key=value` pairs, their keys in lower case, a value quoted or not.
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
        .filter_map(|key| raw.get(*key))
        .find(|value| !value.is_null() && value.as_str() != Some(""))
}

fn text_of(value: Option<&Value>, max: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| clamp_utf16(js_trim(text), max).into_owned())
        .unwrap_or_default()
}

/// The host an environment's URL names, in lower case.
fn host_of(value: &str) -> String {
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

/// Whether `label` is an organization's name in a host.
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

/// Whether `host` is a Dataverse environment's, in any of Microsoft's clouds
/// (`getDataverseAuthority`).
fn is_dataverse_host(host: &str) -> bool {
    let organization = if let Some(before) = host.strip_suffix(".dynamics.com") {
        // Commercial, every region (crm, crm2 ... crm21), and GCC (crm9).
        before.rsplit_once('.').and_then(|(organization, region)| {
            region
                .strip_prefix("crm")
                .filter(|n| n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
                .map(|_| organization)
        })
    } else {
        host.strip_suffix(".crm.microsoftdynamics.us")
            .or_else(|| host.strip_suffix(".crm.appsplatform.us"))
            .or_else(|| host.strip_suffix(".crm.dynamics.cn"))
    };
    organization.is_some_and(is_organization_label)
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

/// The tables a Dataverse connection string names to watch, in lower case, or why the connection
/// cannot be read (`readDataverseConnection`): JSON, or a connection string with
/// `AuthType=ClientSecret`. Nothing else of it leaves this function.
pub fn tables_named_in_connection(value: &str) -> Result<Vec<String>, String> {
    let text = js_trim(value);
    let mut raw = Map::new();
    if text.starts_with('{') {
        if let Ok(Value::Object(read)) = serde_json::from_str::<Value>(text) {
            raw = read;
        }
    } else if text.contains('=') {
        let pairs = connection_string_pairs(text);
        let auth_type = text_of(pairs.get("authtype"), 2_000).to_lowercase();
        if !auth_type.is_empty() && auth_type != "clientsecret" {
            return Err(format!(
                "OneUptime signs in to Dataverse as an application: use AuthType=ClientSecret, not {}.",
                clamp_utf16(&auth_type, 40)
            ));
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
    let host = host_of(&text_of(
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
    if !is_dataverse_host(&host) {
        return Err("The Dataverse connection needs the environment's URL, such as https://contoso.crm.dynamics.com.".to_string());
    }
    let tenant = text_of(first_of(&raw, &["tenantId", "tenant"]), 200);
    if !tenant.is_empty() && !is_tenant(&tenant) {
        return Err("The Dataverse connection's tenantId must be the tenant's ID or domain, such as contoso.onmicrosoft.com.".to_string());
    }
    let client_id = text_of(
        first_of(&raw, &["clientId", "client_id", "appId", "applicationId"]),
        200,
    );
    let has_secret = !text_of(
        first_of(&raw, &["clientSecret", "client_secret", "secret"]),
        2_000,
    )
    .is_empty();
    if !is_js_uuid(&client_id) || !has_secret {
        return Err("The Dataverse connection needs the app's client ID and client secret, from its app registration in Microsoft Entra ID.".to_string());
    }
    if let Some(port) = first_of(&raw, &["sqlPort", "tdsPort"]) {
        if !DATAVERSE_SQL_PORTS.contains(&js_number(Some(port))) {
            return Err("Dataverse's SQL endpoint listens on port 1433 or 5558: leave sqlPort out to try both.".to_string());
        }
    }
    read_connection_tables(raw.get("tables"))
}

fn read_connection_tables(value: Option<&Value>) -> Result<Vec<String>, String> {
    let names: Vec<&str> = match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text
            .split(|c: char| is_js_white_space(c) || c == ',')
            .collect(),
        _ => Vec::new(),
    };
    let mut tables: Vec<String> = Vec::new();
    for name in names {
        let table = clamp_utf16(js_trim(name), 200).to_lowercase();
        if table.is_empty() {
            continue;
        }
        if !is_logical_name(&table) {
            return Err(format!(
                "\"{}\" is not a table's logical name. Name tables to watch by their logical names, such as msdyn_workorder.",
                clamp_utf16(&table, MAX_WRITTEN_NAME_LENGTH)
            ));
        }
        if !tables.contains(&table) {
            tables.push(table);
        }
    }
    if tables.len() > MAX_WATCHED_DATAVERSE_TABLES {
        return Err(format!(
            "The connection names {} tables: name at most {MAX_WATCHED_DATAVERSE_TABLES}.",
            tables.len()
        ));
    }
    Ok(tables)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CLIENT: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";

    #[test]
    fn named_tables_are_kept_once_in_lower_case_and_refused_by_name() {
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!("MSDYN_workorder, account;account\n"))),
            Ok(Some(vec![
                "msdyn_workorder".to_string(),
                "account".to_string()
            ]))
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!(" "))),
            Ok(None)
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!(["Work Orders"]))),
            Err("\"Work Orders\" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.".to_string())
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!("a b, c d, e f, g h"))),
            Err("\"a b\", \"c d\", \"e f\", ... are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.".to_string())
        );
        assert!(read_watched_dataverse_tables(Some(&Value::Null)).is_empty());
    }

    #[test]
    fn a_connection_says_only_the_tables_it_names() {
        let connection = format!(
            "AuthType=ClientSecret;Url=https://contoso.crm4.dynamics.com/;ClientId={CLIENT};ClientSecret='a;b=c';Tables=msdyn_workorder account"
        );
        assert_eq!(
            tables_named_in_connection(&connection),
            Ok(vec!["msdyn_workorder".to_string(), "account".to_string()])
        );
        let connection = json!({
            "environmentUrl": "contoso.crm.dynamics.com", "clientId": CLIENT,
            "clientSecret": "s", "tables": ["Account"], "sqlPort": 5558
        });
        assert_eq!(
            tables_named_in_connection(&connection.to_string()),
            Ok(vec!["account".to_string()])
        );
    }

    #[test]
    fn a_connection_that_cannot_be_read_says_why() {
        for (connection, why) in [
            ("".to_string(), "needs the environment's URL"),
            (
                "AuthType=OAuth;Url=https://contoso.crm.dynamics.com".to_string(),
                "use AuthType=ClientSecret, not oauth.",
            ),
            (
                format!("Url=https://contoso.example.com;ClientId={CLIENT};ClientSecret=s"),
                "needs the environment's URL",
            ),
            (
                "Url=https://contoso.crm.dynamics.com;ClientId=me;ClientSecret=s".to_string(),
                "needs the app's client ID and client secret",
            ),
            (
                format!("Url=https://contoso.crm.dynamics.com;ClientId={CLIENT};ClientSecret=s;SqlPort=22"),
                "port 1433 or 5558",
            ),
            (
                format!("Url=https://contoso.crm.dynamics.com;TenantId=-x-;ClientId={CLIENT};ClientSecret=s"),
                "tenantId must be",
            ),
        ] {
            let said = tables_named_in_connection(&connection).err().unwrap_or_default();
            assert!(said.contains(why), "{connection} said {said}");
        }
    }
}
