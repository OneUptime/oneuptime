//! The connection to a Snowflake account as a person writes it down, for OneUptime and for a
//! custom probe (`SnowflakeSqlApi.ts`): JSON, or an address,
//! `snowflake://USER@ACCOUNT/DATABASE?warehouse=WH&role=ROLE&private_key=<the PEM, in base64>`.

use ou_config::js;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use url::Url;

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
}
