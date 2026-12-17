//! How a search cluster - Elasticsearch, OpenSearch - is reached to sample it (Node's
//! `Server/Utils/DataSecurity/Content/SearchStoreConnection.ts` at `9d77202ce4e`): its address
//! with a read-only user, or an API key, written as a URL or as one JSON object.
//!
//! Every refusal says what to write, and none repeats what was written: a connection holds a
//! secret.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{Map, Value};
use url::Url;

/// The address the refusals give as an example (`SEARCH_CONNECTION_EXAMPLE`).
pub const SEARCH_CONNECTION_EXAMPLE: &str = "https://reader:password@search.internal:9200";

const JSON_KEYS: [&str; 6] = [
    "url",
    "username",
    "password",
    "apiKey",
    "caCertificate",
    "verifyCertificate",
];

/// How a cluster's certificate is checked (`TargetTlsOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterTls {
    /// As every request's is, or not at all over `http://`.
    Default,
    /// Not checked: the team said so.
    Unverified,
    /// Against this CA, as PEM.
    Ca(String),
}

/// A search cluster's connection (`SearchConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct SearchConnection {
    /// The cluster's address with no credentials, parameters or trailing slash.
    pub base_url: String,
    /// The `Authorization` header's value; none for a cluster without security.
    pub authorization: Option<String>,
    /// How its certificate is checked.
    pub tls: ClusterTls,
}

// Never the credentials: what is logged of a connection is where it goes.
impl std::fmt::Debug for SearchConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchConnection")
            .field("base_url", &self.base_url)
            .field("has_authorization", &self.authorization.is_some())
            .finish_non_exhaustive()
    }
}

fn refuse<T>(sentence: impl Into<String>) -> Result<T, String> {
    Err(sentence.into())
}

fn enter_the_address() -> String {
    format!(
        "Enter the cluster's address with a read-only user, such as {SEARCH_CONNECTION_EXAMPLE}."
    )
}

fn first_64(name: &str) -> &str {
    ou_database_agent::js::utf16_prefix(name, 64)
}

/// `toApiKeyAuthorization`: an Elasticsearch API key, as its encoded value or its `id:key`.
fn api_key_authorization(api_key: &str) -> Result<String, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return refuse("The API key is empty. Paste the key's encoded value.");
    }
    Ok(if key.contains(':') {
        format!("ApiKey {}", STANDARD.encode(key))
    } else {
        format!("ApiKey {key}")
    })
}

fn read_address(value: &str) -> Result<Url, String> {
    let Ok(url) = Url::parse(value.trim()) else {
        return refuse(enter_the_address());
    };
    if !matches!(url.scheme(), "http" | "https") {
        return refuse(format!("Start the cluster's address with https:// or http://, such as {SEARCH_CONNECTION_EXAMPLE}."));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return refuse(format!(
            "Name the cluster's host, such as {SEARCH_CONNECTION_EXAMPLE}."
        ));
    }
    if url.fragment().is_some_and(|hash| !hash.is_empty()) {
        return refuse("Remove the # and what follows it from the address.");
    }
    Ok(url)
}

fn decoded(part: &str) -> String {
    percent_encoding::percent_decode_str(part)
        .decode_utf8()
        .map_or_else(|_| part.to_string(), std::borrow::Cow::into_owned)
}

/// The address as it is sent: no credentials, no parameters, no trailing slash.
fn base_url(url: &Url) -> String {
    let path = url.path().trim_end_matches('/');
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    format!(
        "{}://{}{port}{path}",
        url.scheme(),
        url.host_str().unwrap_or_default()
    )
}

/// The user and password, or the API key, as the header a request sends.
fn authorization(
    username: &str,
    password: &str,
    api_key: Option<&str>,
) -> Result<Option<String>, String> {
    let has_user = !username.is_empty() || !password.is_empty();
    match api_key {
        Some(_) if has_user => refuse("Give a user and password, or an API key, not both."),
        Some(key) => api_key_authorization(key).map(Some),
        None if has_user => Ok(Some(format!(
            "Basic {}",
            STANDARD.encode(format!("{username}:{password}"))
        ))),
        None => Ok(None),
    }
}

fn read_url(value: &str) -> Result<SearchConnection, String> {
    let url = read_address(value)?;
    let (mut api_key, mut verify) = (None, true);
    for (name, parameter) in url.query_pairs() {
        match name.as_ref() {
            "api_key" => api_key = Some(parameter.into_owned()),
            "verify_certificate" => {
                verify = match parameter.trim().to_lowercase().as_str() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return refuse("Set verify_certificate to true or false."),
                }
            }
            name => {
                return refuse(format!(
                "OneUptime reads only api_key and verify_certificate after the address. Remove {}.",
                first_64(name)
            ))
            }
        }
    }
    let (username, password) = (
        decoded(url.username()),
        decoded(url.password().unwrap_or_default()),
    );
    Ok(SearchConnection {
        base_url: base_url(&url),
        authorization: authorization(&username, &password, api_key.as_deref())?,
        tls: if url.scheme() == "https" && !verify {
            ClusterTls::Unverified
        } else {
            ClusterTls::Default
        },
    })
}

fn text_of<'a>(object: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, String> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => refuse(format!("Write {name} as text, in quotes.")),
    }
}

fn is_pem_certificate(text: &str) -> bool {
    text.split_once("-----BEGIN CERTIFICATE-----")
        .and_then(|(_, rest)| rest.split_once("-----END CERTIFICATE-----"))
        .is_some_and(|(body, _)| !body.is_empty())
}

fn read_json(value: &str) -> Result<SearchConnection, String> {
    let Ok(parsed) = serde_json::from_str::<Value>(value) else {
        return refuse(
            r#"The connection is not valid JSON. Write it as {"url": "https://search.internal:9200", "username": "reader", "password": "..."}."#,
        );
    };
    let Value::Object(object) = parsed else {
        return refuse(
            r#"Write the connection as one JSON object, such as {"url": "https://search.internal:9200", "username": "reader", "password": "..."}."#,
        );
    };
    if let Some(unknown) = object.keys().find(|key| !JSON_KEYS.contains(&key.as_str())) {
        return refuse(format!("OneUptime reads only url, username, password, apiKey, caCertificate and verifyCertificate. Remove {}.", first_64(unknown)));
    }
    let Some(address) = text_of(&object, "url")?.filter(|url| !url.is_empty()) else {
        return refuse(
            r#"Give the cluster's address as "url", such as "https://search.internal:9200"."#,
        );
    };
    let url = read_address(address)?;
    if !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
        || url.query().is_some_and(|query| !query.is_empty())
    {
        return refuse(
            r#"Give the user, password and API key as "username", "password" and "apiKey", not in the url."#,
        );
    }
    let username = text_of(&object, "username")?.unwrap_or_default();
    let password = text_of(&object, "password")?.unwrap_or_default();
    let api_key = text_of(&object, "apiKey")?;
    let ca = text_of(&object, "caCertificate")?;
    let verify = match object.get("verifyCertificate") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(verify)) => Some(*verify),
        Some(_) => return refuse("Set verifyCertificate to true or false, without quotes."),
    };
    let authorization = authorization(username, password, api_key)?;
    if ca.is_some_and(|ca| !is_pem_certificate(ca)) {
        return refuse("Paste the CA's certificate as PEM, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.");
    }
    if url.scheme() != "https" && (ca.is_some() || verify == Some(false)) {
        return refuse("A certificate is checked only over https://. Start the url with https://, or leave caCertificate and verifyCertificate out.");
    }
    Ok(SearchConnection {
        base_url: base_url(&url),
        authorization,
        tls: match ca {
            _ if verify == Some(false) => ClusterTls::Unverified,
            Some(ca) => ClusterTls::Ca(ca.to_string()),
            None => ClusterTls::Default,
        },
    })
}

/// `readSearchConnection`: the connection `text` writes, or what to write instead.
pub fn read_search_connection(text: &str) -> Result<SearchConnection, String> {
    let text = text.trim();
    if text.is_empty() {
        return refuse(enter_the_address());
    }
    if text.starts_with('{') {
        read_json(text)
    } else {
        read_url(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_an_address_with_a_user_or_an_api_key() {
        let basic = format!("Basic {}", STANDARD.encode("reader:p@ss"));
        assert_eq!(
            read_search_connection(" https://reader:p%40ss@search.internal:9200/es/ "),
            Ok(SearchConnection {
                base_url: "https://search.internal:9200/es".to_string(),
                authorization: Some(basic.clone()),
                tls: ClusterTls::Default,
            })
        );
        assert_eq!(
            read_search_connection("https://search.internal:9200?api_key=abc&verify_certificate=0"),
            Ok(SearchConnection {
                base_url: "https://search.internal:9200".to_string(),
                authorization: Some("ApiKey abc".to_string()),
                tls: ClusterTls::Unverified,
            })
        );
        assert_eq!(
            read_search_connection(
                r#"{"url": "http://search.internal:9200", "username": "reader", "password": "p@ss"}"#
            ),
            Ok(SearchConnection {
                base_url: "http://search.internal:9200".to_string(),
                authorization: Some(basic),
                tls: ClusterTls::Default,
            })
        );
        // Its `id:key` is encoded as Elasticsearch reads it.
        assert_eq!(
            read_search_connection(r#"{"url": "https://s", "apiKey": "id:key"}"#)
                .map(|connection| connection.authorization),
            Ok(Some(format!("ApiKey {}", STANDARD.encode("id:key"))))
        );
    }

    #[test]
    fn what_cannot_be_read_says_what_to_write_and_never_what_was_written() {
        for (written, refusal) in [
            ("", "Enter the cluster's address"),
            ("search.internal", "Enter the cluster's address"),
            (
                "postgres://u:secret@db/app",
                "Start the cluster's address with https://",
            ),
            ("https://u:secret@s/#x", "Remove the #"),
            ("https://u:secret@s/?sniff=1", "Remove sniff."),
            ("https://u:secret@s/?api_key=secret", "not both"),
            (
                "https://s/?verify_certificate=maybe",
                "Set verify_certificate",
            ),
            ("{", "The connection is not valid JSON"),
            (r#"{"host": "secret"}"#, "Remove host."),
            (r#"{"url": 5}"#, "Write url as text"),
            (
                r#"{"username": "secret"}"#,
                r#"Give the cluster's address as "url""#,
            ),
            (r#"{"url": "https://u:secret@s"}"#, "not in the url"),
            (
                r#"{"url": "https://s", "caCertificate": "secret"}"#,
                "Paste the CA's certificate as PEM",
            ),
            (
                r#"{"url": "http://s", "verifyCertificate": false}"#,
                "A certificate is checked only over https://",
            ),
            (
                r#"{"url": "https://s", "verifyCertificate": "false"}"#,
                "without quotes",
            ),
        ] {
            let refused = read_search_connection(written).err().unwrap_or_default();
            assert!(refused.contains(refusal), "{written}: {refused}");
            assert!(!refused.contains("secret"), "{written}: {refused}");
        }
        let connection = read_search_connection("https://reader:secret@s");
        assert!(!format!("{connection:?}").contains("secret"));
        assert!(!format!("{connection:?}").contains("Basic"));
    }
}
