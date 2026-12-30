//! The connection to a Snowflake account as a person writes it down, for OneUptime and for a
//! custom probe (`SnowflakeSqlApi.ts`): JSON, or an address,
//! `snowflake://USER@ACCOUNT/DATABASE?warehouse=WH&role=ROLE&private_key=<the PEM, in base64>`.

use crate::spend::{WrittenTableRef, MAX_SPEND_JOBS, SPEND_WINDOW_IN_HOURS};
use ou_config::js;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use url::Url;

/// Account Usage view latency buffer in seconds (`SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS`).
pub const SNOWFLAKE_ACCOUNT_USAGE_LATENCY_IN_SECONDS: u64 = 6 * 60 * 60;

/// What an account is read with over Snowflake's SQL API.
#[derive(Clone, PartialEq, Eq)]
pub struct SnowflakeConnection {
    /// The account identifier, such as `myorg-myaccount` or `xy12345.us-east-1`.
    pub account: String,
    /// The user the statements run as.
    pub user: String,
    /// The user's private key, an unencrypted PEM.
    pub private_key: String,
    /// The database that is read.
    pub database: String,
    /// The warehouse the statements run on; the user's own when none is named.
    pub warehouse: Option<String>,
    /// The role they run with; the user's own when none is named.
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

/// The parts of a connection as they are written down, blank where one is missing.
#[derive(Default)]
struct WrittenConnection {
    account: String,
    user: String,
    private_key: String,
    database: String,
    warehouse: String,
    role: String,
}

impl WrittenConnection {
    fn of_json(text: &str) -> Self {
        let fields: Map<String, Value> = serde_json::from_str(text).unwrap_or_default();
        let read = |name: &str| {
            let written = fields.get(name).and_then(Value::as_str).unwrap_or_default();
            js::trim(written).to_string()
        };
        let mut private_key = read("privateKey");
        if private_key.is_empty() {
            private_key = read("private_key");
        }
        Self {
            account: read("account"),
            user: read("user"),
            private_key,
            database: read("database"),
            warehouse: read("warehouse"),
            role: read("role"),
        }
    }

    fn of_address(text: &str) -> Self {
        let Ok(address) = Url::parse(text) else {
            return Self::default();
        };
        let read = |name: &str| {
            address
                .query_pairs()
                .find_map(|(key, value)| (key == name).then(|| js::trim(&value).to_string()))
                .unwrap_or_default()
        };
        let private_key = js::base64_bytes(&read("private_key"));
        Self {
            account: address.host_str().unwrap_or_default().to_string(),
            user: percent_decoded(address.username()),
            private_key: String::from_utf8_lossy(&private_key).into_owned(),
            database: percent_decoded(address.path().trim_start_matches('/')),
            warehouse: read("warehouse"),
            role: read("role"),
        }
    }
}

fn percent_decoded(text: &str) -> String {
    let decoded = percent_decode_str(text).decode_utf8_lossy();
    js::trim(&decoded).to_string()
}

/// The account identifier in `written`, which may be the address of the account's own pages.
fn account_identifier(written: &str) -> &str {
    let lower = written.to_ascii_lowercase();
    let start = ["https://", "http://"]
        .iter()
        .find(|scheme| lower.starts_with(**scheme))
        .map_or(0, |scheme| scheme.len());
    let end = lower
        .find(".snowflakecomputing.com")
        .unwrap_or(written.len());
    written.get(start..end).unwrap_or_default()
}

fn is_account_identifier(account: &str) -> bool {
    (2..=251).contains(&account.len())
        && account.starts_with(|c: char| c.is_ascii_alphanumeric())
        && account
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && js::utf16_len(name) <= 255
        && !name.chars().any(|c| js::is_whitespace(c) || c == '"')
}

/// `pem` with its key in lines of 64 characters: one that was pasted into a single line has blanks
/// where its line breaks were (`normalizePem`).
fn key_in_lines(pem: &str) -> Option<String> {
    let (_, rest) = pem.split_once("-----BEGIN ")?;
    let (label, rest) = rest.split_once("-----")?;
    if !label.bytes().all(|b| b.is_ascii_uppercase() || b == b' ') {
        return None;
    }
    let (body, _) = rest.split_once(&format!("-----END {label}-----"))?;
    let body: Vec<char> = body.chars().filter(|c| !js::is_whitespace(*c)).collect();
    let lines: Vec<String> = body.chunks(64).map(|line| line.iter().collect()).collect();
    Some(format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    ))
}

/// The connection that `value` describes, or what it lacks (`readSnowflakeConnection`).
pub fn read_snowflake_connection(value: &str) -> Result<SnowflakeConnection, String> {
    let text = js::trim(value);
    let written = if text.starts_with('{') {
        WrittenConnection::of_json(text)
    } else if text.to_ascii_lowercase().starts_with("snowflake://") {
        WrittenConnection::of_address(text)
    } else {
        WrittenConnection::default()
    };
    let account = account_identifier(&written.account);
    if !is_account_identifier(account) {
        return Err("The Snowflake connection needs the account identifier, such as myorg-myaccount or xy12345.us-east-1.".to_string());
    }
    for (name, part) in [("user", &written.user), ("database", &written.database)] {
        if !is_name(part) {
            return Err(format!("The Snowflake connection needs its {name}."));
        }
    }
    if !written.private_key.contains("PRIVATE KEY") {
        return Err(
            "The Snowflake connection needs the user's private key, an unencrypted PKCS#8 PEM."
                .to_string(),
        );
    }
    Ok(SnowflakeConnection {
        account: account.to_string(),
        user: written.user,
        private_key: key_in_lines(&written.private_key).unwrap_or(written.private_key),
        database: written.database,
        warehouse: Some(written.warehouse).filter(|name| !name.is_empty()),
        role: Some(written.role).filter(|name| !name.is_empty()),
    })
}

/// The account's own host for its SQL API (`getSnowflakeHost`).
pub fn get_snowflake_host(account: &str) -> String {
    format!("{}.snowflakecomputing.com", account.to_ascii_lowercase())
}

fn snowflake_stringify_json(value: Option<&Value>, max_length: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    };
    js::utf16_prefix(&raw, max_length).to_string()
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
/// Excludes temporary tables and external tables (`is_external == "Y"`).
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

/// Parses Snowflake `SHOW COLUMNS` JSON `data_type` (`readSnowflakeColumnType`), mapping
/// `FIXED` to `NUMBER(precision,scale)`, `TEXT` to `VARCHAR(length)` / `VARCHAR`, and `REAL` to
/// `FLOAT`.
pub fn read_snowflake_column_type(data_type: Option<&Value>) -> (String, bool) {
    let parsed: Map<String, Value> = match data_type {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        Some(Value::Object(obj)) => obj.clone(),
        _ => Map::new(),
    };
    let ty = parsed
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let is_nullable = parsed.get("nullable") != Some(&Value::Bool(false));
    if ty == "FIXED" {
        let prec = parsed
            .get("precision")
            .map(|v| snowflake_stringify_json(Some(v), 20))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "38".to_string());
        let scale = parsed
            .get("scale")
            .map(|v| snowflake_stringify_json(Some(v), 20))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".to_string());
        return (format!("NUMBER({prec},{scale})"), is_nullable);
    }
    if ty == "TEXT" {
        let len = parsed
            .get("length")
            .map(|v| snowflake_stringify_json(Some(v), 20))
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
    let raw = snowflake_stringify_json(object_name, 1000);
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
    let raw = snowflake_stringify_json(value, 1000);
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

/// Builds the Snowflake `OBJECT_DEPENDENCIES` view lineage query.
pub fn snowflake_view_lineage_query(limit: usize) -> String {
    format!(
        "SELECT d.referenced_database AS upstream_database,
    d.referenced_schema AS upstream_schema, d.referenced_object_name AS upstream_table,
    d.referencing_schema AS downstream_schema, d.referencing_object_name AS downstream_table
  FROM SNOWFLAKE.ACCOUNT_USAGE.OBJECT_DEPENDENCIES d
  WHERE UPPER(d.referencing_database) = UPPER(?)
    AND d.referencing_object_domain IN ('VIEW', 'MATERIALIZED VIEW')
    AND d.referenced_object_domain IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
  LIMIT {limit}"
    )
}

/// Builds the Snowflake `ACCESS_HISTORY` table-level query lineage statement.
pub fn build_snowflake_query_lineage_query(lookback_in_seconds: u64, limit: usize) -> String {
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
  LIMIT {limit}"
    )
}

/// Builds the Snowflake `ACCESS_HISTORY` column-level lineage statement.
pub fn build_snowflake_column_lineage_query(lookback_in_seconds: u64, limit: usize) -> String {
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
  LIMIT {limit}"
    )
}

/// Builds the Snowflake `QUERY_HISTORY` / `QUERY_ATTRIBUTION_HISTORY` spend statement.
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

/// Builds the Snowflake `ACCESS_HISTORY` written-tables query for attributing job spend.
pub fn snowflake_written_tables_query() -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const KEY: &str = "-----BEGIN PRIVATE KEY-----\n\
        MIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIEMIIE\n\
        QUJDRA==\n\
        -----END PRIVATE KEY-----\n";

    /// [`KEY`] as the program `base64` writes it, in lines of 76 characters.
    const KEY_IN_BASE64: [&str; 3] = [
        "LS0tLS1CRUdJTiBQUklWQVRFIEtFWS0tLS0tCk1JSUVNSUlFTUlJRU1JSUVNSUlFTUlJRU1JSUVN",
        "SUlFTUlJRU1JSUVNSUlFTUlJRU1JSUVNSUlFTUlJRU1JSUUKUVVKRFJBPT0KLS0tLS1FTkQgUFJJ",
        "VkFURSBLRVktLS0tLQo=",
    ];

    fn address_with(key: &str) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("warehouse", "WH1")
            .append_pair("role", "READER")
            .append_pair("private_key", key)
            .finish();
        format!("snowflake://ou%5Freader@myorg-acct/ANALYTICS?{query}")
    }

    #[test]
    fn a_key_in_an_address_is_read_however_base64_wrote_it() -> TestResult {
        for written in [
            KEY_IN_BASE64.concat(),
            KEY_IN_BASE64.join("\n"),
            KEY_IN_BASE64.join("\r\n"),
            // A shell that puts the lines after one another leaves a blank between them.
            KEY_IN_BASE64.join(" "),
            KEY_IN_BASE64.concat().trim_end_matches('=').to_string(),
        ] {
            let connection = read_snowflake_connection(&address_with(&written))?;
            assert_eq!(connection.private_key, KEY, "{written:?}");
            assert_eq!(connection.account, "myorg-acct");
            assert_eq!(connection.user, "ou_reader");
            assert_eq!(connection.database, "ANALYTICS");
            assert_eq!(connection.warehouse.as_deref(), Some("WH1"));
            assert_eq!(connection.role.as_deref(), Some("READER"));
        }
        Ok(())
    }

    #[test]
    fn an_account_is_read_from_its_address_and_a_key_under_either_name() -> TestResult {
        for account in [
            "MyOrg-Acct",
            "MyOrg-Acct.snowflakecomputing.com",
            "https://MyOrg-Acct.snowflakecomputing.com",
            "HTTPS://MyOrg-Acct.SnowflakeComputing.com/console",
            "http://MyOrg-Acct",
        ] {
            for name in ["privateKey", "private_key"] {
                let connection = read_snowflake_connection(
                    &json!({ "account": account, "user": " reader ", "database": "D", name: KEY })
                        .to_string(),
                )?;
                assert_eq!(connection.account, "MyOrg-Acct", "{account}");
                assert_eq!(connection.user, "reader");
                assert_eq!(connection.private_key, KEY);
                assert_eq!((connection.warehouse, connection.role), (None, None));
            }
        }
        assert_eq!(
            get_snowflake_host("MyOrg-Acct"),
            "myorg-acct.snowflakecomputing.com"
        );
        Ok(())
    }

    #[test]
    fn a_pasted_key_is_put_into_lines_whatever_letters_it_has() {
        let (first, second) = ("A".repeat(63), "Б".repeat(3));
        let pasted =
            format!("-----BEGIN PRIVATE KEY----- {first} {second} -----END PRIVATE KEY-----");
        let in_lines =
            format!("-----BEGIN PRIVATE KEY-----\n{first}Б\nББ\n-----END PRIVATE KEY-----\n");
        assert_eq!(key_in_lines(&pasted), Some(in_lines));
        for other in [
            "not a pem",
            "-----BEGIN bad-----",
            "-----BEGIN PRIVATE KEY-----no-end",
        ] {
            assert_eq!(key_in_lines(other), None, "{other}");
        }
    }

    #[test]
    fn a_connection_says_what_it_lacks() {
        let with = |account: &str, user: &str, key: &str, database: &str| {
            json!({ "account": account, "user": user, "privateKey": key, "database": database })
                .to_string()
        };
        for (written, lacks) in [
            ("plain".to_string(), "the account identifier"),
            ("{".to_string(), "the account identifier"),
            (with("-acct", "u", KEY, "D"), "the account identifier"),
            (with("acct", "", KEY, "D"), "its user"),
            (with("acct", "u", KEY, "a b"), "its database"),
            (with("acct", "u", "none", "D"), "the user's private key"),
            (address_with(""), "the user's private key"),
        ] {
            let refused = read_snowflake_connection(&written).map(|_| "a connection");
            assert!(
                matches!(&refused, Err(why) if why.contains(lacks)),
                "{written}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_connection_is_shown_without_its_key() -> TestResult {
        let connection = read_snowflake_connection(&address_with(&KEY_IN_BASE64.concat()))?;
        let shown = format!("{connection:?}");
        assert!(shown.contains("myorg-acct"));
        assert!(!shown.contains("MIIE") && !shown.contains("PRIVATE KEY"));
        Ok(())
    }

    #[test]
    fn snowflake_table_kind_excludes_external_and_temporary_and_formats_column_types() {
        let regular = json!({ "kind": "TABLE", "is_external": "N" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let external = json!({ "kind": "TABLE", "is_external": "Y" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let temp = json!({ "kind": "TEMPORARY", "is_external": "N" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(read_snowflake_table_kind(&regular), Some("Table"));
        assert_eq!(read_snowflake_table_kind(&external), None);
        assert_eq!(read_snowflake_table_kind(&temp), None);

        assert_eq!(
            read_snowflake_column_type(Some(&json!(
                r#"{"type":"FIXED","precision":10,"scale":2,"nullable":false}"#
            ))),
            ("NUMBER(10,2)".to_string(), false)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(
                r#"{"type":"TEXT","length":255,"nullable":true}"#
            ))),
            ("VARCHAR(255)".to_string(), true)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"REAL","nullable":true}"#))),
            ("FLOAT".to_string(), true)
        );
        assert_eq!(
            read_snowflake_column_type(Some(&json!(r#"{"type":"TIMESTAMP_NTZ"}"#))),
            ("TIMESTAMP_NTZ".to_string(), true)
        );
    }
}
