//! What a connection string or a tool's credentials hold that no message may say, and a message
//! without it.

use crate::settings::{Settings, ADO_NET_QUOTES};
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use serde_json::Value;
use url::Url;

/// The forms of a SQL Server URL, read as one that has a user and a password.
const SQL_SERVER_SCHEMES: [&str; 4] = [
    "jdbc:mssql://",
    "jdbc:sqlserver://",
    "mssql://",
    "sqlserver://",
];
/// A shorter text would be taken out of words that hold it by chance.
const SHORTEST_SECRET: usize = 3;
const MAX_MESSAGE_LENGTH: usize = 300;
/// How deep the objects of a JSON connection are looked through.
const MAX_JSON_DEPTH: usize = 4;

/// Every text of `connection_string` that is a secret: the string itself, a URL's password as it
/// is written and as it is meant, and each value whose name says that it is one. The longest comes
/// first, so that one that holds another goes out whole.
pub fn connection_secrets(connection_string: &str) -> Vec<String> {
    let mut secrets: Vec<String> = vec![connection_string.to_string()];
    let mut add = |secret: &str| {
        if !secrets.iter().any(|known| known == secret) {
            secrets.push(secret.to_string());
        }
    };

    let lower = connection_string.to_ascii_lowercase();
    let url = SQL_SERVER_SCHEMES
        .iter()
        .find(|scheme| lower.starts_with(*scheme))
        .map(|scheme| format!("mssql://{}", &connection_string[scheme.len()..]));
    let url = Url::parse(url.as_deref().unwrap_or(connection_string)).ok();
    let written = match &url {
        Some(url) => url.password().map(|password| (url.username(), password)),
        None => url_user_info(connection_string),
    };
    if let Some((user, password)) = written.filter(|(_, password)| !password.is_empty()) {
        add(password);
        add(&format!("{user}:{password}"));
        if let Ok(meant) = percent_encoding::percent_decode_str(password).decode_utf8() {
            add(&meant);
        }
    }

    for (name, value) in Settings::read(connection_string, ADO_NET_QUOTES).iter() {
        if is_secret_name(name) {
            add(value);
        }
    }

    if js_trim(connection_string).starts_with('{') {
        if let Ok(value) = serde_json::from_str::<Value>(connection_string) {
            add_json_secrets(&value, &mut add, MAX_JSON_DEPTH);
        }
    }

    secrets.retain(|secret| utf16_len(secret) >= SHORTEST_SECRET);
    secrets.sort_by_key(|secret| std::cmp::Reverse(utf16_len(secret)));
    secrets
}

/// `message` without the `secrets`: its first line, cut to a length that fits a page.
pub fn sanitize_error_message(message: &str, secrets: &[String]) -> String {
    let mut text = message.to_string();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret.as_str(), "****");
    }
    let first_line = text.split('\n').next().unwrap_or_default();
    utf16_prefix(first_line, MAX_MESSAGE_LENGTH).to_string()
}

/// Whether the value of this name is a password, a token, a key or another secret.
fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["pass", "pwd", "secret", "token", "key", "credential"]
        .iter()
        .any(|word| name.contains(word))
}

/// Each text of `value` whose name says that it is a secret, as it is meant and as JSON writes it,
/// `depth` objects deep.
fn add_json_secrets(value: &Value, add: &mut dyn FnMut(&str), depth: usize) {
    if depth == 0 {
        return;
    }
    match value {
        Value::Object(fields) => {
            for (name, item) in fields {
                match item {
                    Value::String(text) if is_secret_name(name) => {
                        add(text);
                        let quoted = item.to_string();
                        let inside = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"'));
                        add(inside.unwrap_or_default());
                    }
                    _ => add_json_secrets(item, add, depth - 1),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                add_json_secrets(item, add, depth - 1);
            }
        }
        _ => {}
    }
}

/// The user and the password of a text that is written as a URL and is none, such as one with a
/// host in brackets.
fn url_user_info(value: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = value.split_once("://")?;
    let is_scheme = scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    let (info, _) = rest.split_once('@')?;
    let (user, password) = info.split_once(':')?;
    (is_scheme && !info.contains('/')).then_some((user, password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connections_secrets_are_known() {
        for (connection_string, secrets) in [
            // A URL's password, as it is written and as it is meant, with its user too.
            (
                "postgres://reader:s3cr%3Et@db.example.com:5432/shop",
                vec!["s3cr%3Et", "s3cr>t", "reader:s3cr%3Et"],
            ),
            ("jdbc:sqlserver://u:myPass@h/d", vec!["myPass"]),
            ("custom://user:p%20w@host/db", vec!["p w"]),
            // A text that is written as a URL and is none.
            ("postgres://u:my%20pass@extra@[bad]/db", vec!["my pass"]),
            // The values whose names say it, in each way a value is quoted.
            ("Server=x;User Id=a;Password='p@ss;word'", vec!["p@ss;word"]),
            (
                "Server=x;Client Secret={s3;cret};Token=abc123",
                vec!["s3;cret", "abc123"],
            ),
            (
                "jdbc:sqlserver://h;user=u;password={pass;word}",
                vec!["pass;word"],
            ),
            // Those of JSON, as they are meant and as JSON writes them.
            (
                r#"{"auth": {"privateKey": "BEGIN\nKEY\""}, "clientSecret": "s3cr3t"}"#,
                vec!["BEGIN\nKEY\"", r#"BEGIN\nKEY\""#, "s3cr3t"],
            ),
            (r#"{"list": [{"apiToken": "tok12345"}]}"#, vec!["tok12345"]),
        ] {
            let known = connection_secrets(connection_string);
            assert!(known.contains(&connection_string.to_string()));
            for secret in secrets {
                assert!(known.iter().any(|known| known == secret), "{secret}");
            }
        }
    }

    #[test]
    fn what_is_no_secret_stays_in_a_message() {
        for (connection_string, known) in [
            (r#"{"account": "acme", "auth": {"user": "reader"}}"#, 1),
            ("Server=db.example.com;User Id=reader;Password=ab", 1),
            ("http://reader@db.example.com/shop", 1),
            ("1bad://u:password@h", 1),
            ("http://u/slash:password@[h", 1),
            (r#"{"a": [{"b": [{"c": {"deepSecret": "too deep"}}]}]}"#, 1),
        ] {
            assert_eq!(connection_secrets(connection_string).len(), known);
        }
    }

    #[test]
    fn a_message_leaves_the_secrets_out() {
        let secrets = connection_secrets("postgres://reader:s3cr%3Et@db.example.com:5432/shop");
        assert_eq!(
            sanitize_error_message("password authentication failed for s3cr>t\nmore", &secrets),
            "password authentication failed for ****"
        );
        let secrets = connection_secrets("Server=x;Password='semi;colon'");
        assert_eq!(
            sanitize_error_message("Login failed with 'semi;colon'.", &secrets),
            "Login failed with '****'."
        );
        assert_eq!(
            sanitize_error_message(&"x".repeat(400), &secrets).len(),
            300
        );
    }
}
