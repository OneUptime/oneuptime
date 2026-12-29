//! What no SMS or call provider can work with, whoever's settings they are: an address that is
//! none, a port or a region there is not (Node `CallAndSmsProviderConfig.ts`). What settings lack
//! is not told here: the server's may be saved before they are complete.

use ou_db_pg::DbError;
use ou_security::log_parsers::cloud_audit_resources::is_aws_region;
use serde_json::{Map, Value};
use url::Url;

use crate::js;

/// Whether `host` holds a character that URL parsing could turn into userinfo, a path, a query,
/// a fragment, or a separator (`SSRFProtection.ts`'s `UNSAFE_TCP_HOST_PATTERN`).
fn has_unsafe_tcp_host_char(host: &str) -> bool {
    host.chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
}

/// What a setting has to be. All but `Filled` let an empty one be.
enum Kind {
    Filled,
    HttpUrl,
    Port,
    AwsRegion,
    HeaderName,
    OneOf(&'static [&'static str]),
    /// One of the methods, in capitals or not.
    Method,
}

const METHODS: &[&str] = &["POST", "GET", "PUT"];

/// The settings of `provider` that can be wrong by themselves: the field, what it has to be, and
/// what is said where it is not, in which `{}` stands for what was sent.
fn checked_settings(provider: &str) -> &'static [(&'static str, Kind, &'static str)] {
    match provider {
        "Gateway" => &[(
            "url",
            Kind::HttpUrl,
            "Gateway URL must be a valid http:// or https:// URL.",
        )],
        "HTTP Template" => &[
            (
                "url",
                Kind::HttpUrl,
                "Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (
                "callUrl",
                Kind::HttpUrl,
                "Call Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (
                "method",
                Kind::OneOf(METHODS),
                "HTTP Method must be POST, GET, or PUT.",
            ),
            (
                "authType",
                Kind::OneOf(&["None", "Bearer", "Basic", "CustomHeader"]),
                "Auth Type must be None, Bearer, Basic, or CustomHeader.",
            ),
            (
                "contentType",
                Kind::OneOf(&[
                    "application/json",
                    "application/x-www-form-urlencoded",
                    "text/plain",
                ]),
                "Content-Type must be application/json, application/x-www-form-urlencoded, or text/plain.",
            ),
            (
                "tokenAuthMode",
                Kind::OneOf(&["none", "oauth2-client-credentials", "custom-login"]),
                "Token Auth Mode must be none, oauth2-client-credentials, or custom-login.",
            ),
            (
                "tokenUrl",
                Kind::HttpUrl,
                "Token Endpoint URL must be a valid http:// or https:// URL.",
            ),
            (
                "tokenMethod",
                Kind::Method,
                "Token HTTP Method must be POST, GET, or PUT.",
            ),
            (
                "tokenContentType",
                Kind::OneOf(&["application/x-www-form-urlencoded", "application/json"]),
                "Token Content-Type must be application/x-www-form-urlencoded or application/json.",
            ),
            (
                "tokenHeaderName",
                Kind::HeaderName,
                "Token Header Name \"{}\" is not a valid HTTP header name.",
            ),
        ],
        "SMPP" => &[
            (
                "port",
                Kind::Port,
                "Port must be an integer between 1 and 65535.",
            ),
            (
                "bindMode",
                Kind::OneOf(&["transceiver", "transmitter"]),
                "Bind Mode must be \"transceiver\" or \"transmitter\".",
            ),
        ],
        "SNPP" => &[(
            "port",
            Kind::Port,
            "Port must be an integer between 1 and 65535.",
        )],
        "AWS End User Messaging" | "Amazon SNS" => &[
            ("region", Kind::Filled, "AWS Region is required."),
            (
                "region",
                Kind::AwsRegion,
                "\"{}\" is not a valid AWS Region code (for example us-east-1 or us-gov-west-1).",
            ),
        ],
        "Azure Communication Services" => &[(
            "endpoint",
            Kind::HttpUrl,
            "Endpoint must be a valid https:// URL.",
        )],
        "Sinch" => &[(
            "region",
            Kind::OneOf(&["us", "eu", "au", "br", "ca"]),
            "Region must be one of us, eu, au, br, ca.",
        )],
        "SIP Voice Gateway" => &[
            (
                "gatewayUrl",
                Kind::HttpUrl,
                "Gateway URL must be a valid http:// or https:// URL.",
            ),
            (
                "sipPbxPort",
                Kind::Port,
                "SIP PBX Port must be an integer between 1 and 65535.",
            ),
        ],
        _ => &[],
    }
}

/// Why `provider` can never work with `config`, or `None`: what `validateProviderConfiguration`
/// says when it asks for no credentials.
pub(crate) fn settings_problem(provider: &str, config: &Map<String, Value>) -> Option<String> {
    let (field, _, sentence) = checked_settings(provider)
        .iter()
        .find(|(field, kind, _)| !kind.fits(config, field))?;
    let sentence = sentence.replace("{}", text_of(config, field));
    Some(match provider {
        "Gateway" => sentence,
        "HTTP Template" => format!("HTTP Template (SMSEagle / Teltonika / Custom): {sentence}"),
        _ => format!("{provider}: {sentence}"),
    })
}

/// The addresses OneUptime connects to with these settings.
pub(crate) fn addresses(
    provider: &str,
    config: &Map<String, Value>,
) -> Result<Vec<String>, DbError> {
    let fields: &[&str] = match provider {
        "Gateway" => &["url"],
        "HTTP Template" => &["url", "callUrl", "tokenUrl"],
        "SIP Voice Gateway" => &["gatewayUrl"],
        "Azure Communication Services" => &["endpoint", "cognitiveServicesEndpoint"],
        "SMPP" | "SNPP" => {
            let host = text_of(config, "host");
            if host.is_empty() {
                return Ok(Vec::new());
            }
            if has_unsafe_tcp_host_char(host) {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            let unwrapped = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            if unwrapped.is_empty() {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            let url = if unwrapped.contains(':') {
                format!("https://[{unwrapped}]")
            } else {
                format!("https://{unwrapped}")
            };
            let parsed = Url::parse(&url)
                .map_err(|_| DbError::BadData("Server host is not valid.".to_string()))?;
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.host_str().is_none()
            {
                return Err(DbError::BadData("Server host is not valid.".to_string()));
            }
            return Ok(vec![url]);
        }
        _ => &[],
    };
    Ok(fields
        .iter()
        .map(|field| text_of(config, field).to_string())
        .filter(|address| !address.is_empty())
        .collect())
}

/// A field's text without the spaces around it, empty where it holds none (`readStr`).
pub(crate) fn text_of<'a>(of: &'a Map<String, Value>, field: &str) -> &'a str {
    let text = of.get(field).and_then(Value::as_str);
    text.map(js::trim).unwrap_or_default()
}

impl Kind {
    fn fits(&self, config: &Map<String, Value>, field: &str) -> bool {
        let text = text_of(config, field);
        match self {
            Self::Filled => !text.is_empty(),
            Self::Port => is_port_or_none(config.get(field)),
            _ if text.is_empty() => true,
            Self::HttpUrl => {
                Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            }
            Self::AwsRegion => is_aws_region(text),
            Self::HeaderName => text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)),
            Self::OneOf(choices) => choices.contains(&text),
            Self::Method => METHODS.contains(&text.to_uppercase().as_str()),
        }
    }
}

/// Whether a port is one there can be. What is no number counts as left out, and the provider's
/// own port is used (`readNum`, `isValidPort`).
fn is_port_or_none(port: Option<&Value>) -> bool {
    let port = match port {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !js::trim(text).is_empty() => {
            Some(js::string_to_number(text)).filter(|number| number.is_finite())
        }
        _ => None,
    };
    port.is_none_or(|port| port.fract() == 0.0 && (1.0..=65_535.0).contains(&port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn problem(provider: &str, config: &Value) -> Option<String> {
        settings_problem(provider, config.as_object()?)
    }

    /// Node's sentence for each setting that cannot be right.
    #[test]
    fn a_setting_that_can_never_work_is_named() {
        let http = "HTTP Template (SMSEagle / Teltonika / Custom)";
        for (provider, config, sentence) in [
            (
                "Gateway",
                json!({ "url": "ftp://gateway.example.com" }),
                "Gateway URL must be a valid http:// or https:// URL.".to_string(),
            ),
            (
                "HTTP Template",
                json!({ "url": "sms.example.com" }),
                format!("{http}: Endpoint URL must be a valid http:// or https:// URL."),
            ),
            (
                "HTTP Template",
                json!({ "callUrl": "calls" }),
                format!("{http}: Call Endpoint URL must be a valid http:// or https:// URL."),
            ),
            (
                "HTTP Template",
                json!({ "method": "get" }),
                format!("{http}: HTTP Method must be POST, GET, or PUT."),
            ),
            (
                "HTTP Template",
                json!({ "authType": "Digest" }),
                format!("{http}: Auth Type must be None, Bearer, Basic, or CustomHeader."),
            ),
            (
                "HTTP Template",
                json!({ "contentType": "text/xml" }),
                format!("{http}: Content-Type must be application/json, application/x-www-form-urlencoded, or text/plain."),
            ),
            (
                "HTTP Template",
                json!({ "tokenAuthMode": "saml" }),
                format!("{http}: Token Auth Mode must be none, oauth2-client-credentials, or custom-login."),
            ),
            (
                "HTTP Template",
                json!({ "tokenUrl": "login" }),
                format!("{http}: Token Endpoint URL must be a valid http:// or https:// URL."),
            ),
            (
                "HTTP Template",
                json!({ "tokenMethod": "DELETE" }),
                format!("{http}: Token HTTP Method must be POST, GET, or PUT."),
            ),
            (
                "HTTP Template",
                json!({ "tokenContentType": "text/plain" }),
                format!("{http}: Token Content-Type must be application/x-www-form-urlencoded or application/json."),
            ),
            (
                "HTTP Template",
                json!({ "tokenHeaderName": "X Token" }),
                format!("{http}: Token Header Name \"X Token\" is not a valid HTTP header name."),
            ),
            (
                "SMPP",
                json!({ "port": 70000 }),
                "SMPP: Port must be an integer between 1 and 65535.".to_string(),
            ),
            (
                "SMPP",
                json!({ "bindMode": "receiver" }),
                "SMPP: Bind Mode must be \"transceiver\" or \"transmitter\".".to_string(),
            ),
            (
                "SNPP",
                json!({ "port": "0" }),
                "SNPP: Port must be an integer between 1 and 65535.".to_string(),
            ),
            (
                "Amazon SNS",
                json!({}),
                "Amazon SNS: AWS Region is required.".to_string(),
            ),
            (
                "AWS End User Messaging",
                json!({ "region": "mars-1" }),
                "AWS End User Messaging: \"mars-1\" is not a valid AWS Region code (for example us-east-1 or us-gov-west-1).".to_string(),
            ),
            (
                "Azure Communication Services",
                json!({ "endpoint": "acme" }),
                "Azure Communication Services: Endpoint must be a valid https:// URL.".to_string(),
            ),
            (
                "Sinch",
                json!({ "region": "mars" }),
                "Sinch: Region must be one of us, eu, au, br, ca.".to_string(),
            ),
            (
                "SIP Voice Gateway",
                json!({ "gatewayUrl": "sip:pbx.example.com" }),
                "SIP Voice Gateway: Gateway URL must be a valid http:// or https:// URL."
                    .to_string(),
            ),
            (
                "SIP Voice Gateway",
                json!({ "sipPbxPort": 5060.5 }),
                "SIP Voice Gateway: SIP PBX Port must be an integer between 1 and 65535."
                    .to_string(),
            ),
        ] {
            assert_eq!(problem(provider, &config), Some(sentence), "{provider}");
        }
    }

    /// What may still be filled in, and what the provider's own default stands in for.
    #[test]
    fn a_setting_that_may_be_right_is_let_be() {
        for (provider, config) in [
            ("Gateway", json!({})),
            ("Gateway", json!({ "url": " " })),
            ("HTTP Template", json!({ "tokenMethod": "post" })),
            ("SMPP", json!({ "host": "smsc.example.com" })),
            ("SMPP", json!({ "port": "2775", "bindMode": null })),
            ("SNPP", json!({ "port": "the usual one" })),
            ("Amazon SNS", json!({ "region": " eu-west-1 " })),
            ("Sinch", json!({})),
            ("Sinch", json!({ "region": "eu" })),
            ("Telnyx", json!({ "port": 70000 })),
        ] {
            assert_eq!(problem(provider, &config), None, "{provider}: {config}");
        }
    }

    #[test]
    fn each_address_that_is_connected_to_is_known() {
        for (provider, config, expected) in [
            (
                "HTTP Template",
                json!({ "url": " https://a.example.com ", "callUrl": "", "tokenUrl": "https://b.example.com" }),
                vec!["https://a.example.com", "https://b.example.com"],
            ),
            (
                "SMPP",
                json!({ "host": "smsc.example.com", "port": 2775 }),
                vec!["https://smsc.example.com"],
            ),
            (
                "SNPP",
                json!({ "host": "fd00::1" }),
                vec!["https://[fd00::1]"],
            ),
            (
                "SNPP",
                json!({ "host": "[fd00::1]" }),
                vec!["https://[fd00::1]"],
            ),
            ("SMPP", json!({}), vec![]),
            ("Plivo", json!({ "url": "https://a.example.com" }), vec![]),
        ] {
            let config = config.as_object().cloned().unwrap_or_default();
            let expected: Vec<String> = expected.into_iter().map(String::from).collect();
            assert_eq!(addresses(provider, &config), Ok(expected), "{provider}");
        }
        for provider in ["SMPP", "SNPP"] {
            for bad_host in [
                "127.0.0.1@public.example",
                "public.example#x",
                "public.example/path",
                "public.example?q=1",
                "public.example\\x",
                "public example",
                "public\texample",
                "public\nexample",
                "[]",
                "[::1",
                "127.0.0.1:2775",
            ] {
                let config = json!({ "host": bad_host })
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                assert_eq!(
                    addresses(provider, &config),
                    Err(DbError::BadData("Server host is not valid.".to_string())),
                    "{provider}: {bad_host:?}"
                );
            }
        }
    }
}
