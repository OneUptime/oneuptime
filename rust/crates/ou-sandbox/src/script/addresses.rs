//! `URL` and `URLSearchParams`, as the URL standard has them.

use crate::error::SandboxError;
use ou_config::js_json::{self, JsObject, JsValue};
use url::{form_urlencoded, quirks, Url};

/// The parts of the address `text`, in JSON. `base` is empty, or a `b` and the address that `text`
/// starts from.
pub(super) fn parsed(text: &str, base: &str) -> Result<String, SandboxError> {
    let url = match base.strip_prefix('b') {
        Some(base) => Url::parse(base).and_then(|base| base.join(text)),
        None => Url::parse(text),
    };
    url.map(|url| parts_of(&url))
        .map_err(|_| SandboxError::RuntimeError("TypeError: Invalid URL".to_string()))
}

/// The parts of the address `href` with another value for one of them. A value that the part cannot
/// have changes nothing.
pub(super) fn changed(href: &str, name: &str, value: &str) -> Result<String, SandboxError> {
    let mut url = Url::parse(href)
        .map_err(|_| SandboxError::RuntimeError("TypeError: Invalid URL".to_string()))?;
    let _ = match name {
        "protocol" => quirks::set_protocol(&mut url, value),
        "username" => quirks::set_username(&mut url, value),
        "password" => quirks::set_password(&mut url, value),
        "host" => quirks::set_host(&mut url, value),
        "hostname" => quirks::set_hostname(&mut url, value),
        "port" => quirks::set_port(&mut url, value),
        "pathname" => {
            quirks::set_pathname(&mut url, value);
            Ok(())
        }
        "search" => {
            quirks::set_search(&mut url, value);
            Ok(())
        }
        _ => {
            quirks::set_hash(&mut url, value);
            Ok(())
        }
    };
    Ok(parts_of(&url))
}

fn parts_of(url: &Url) -> String {
    let parts = [
        ("href", quirks::href(url).to_string()),
        ("origin", quirks::origin(url)),
        ("protocol", quirks::protocol(url).to_string()),
        ("username", quirks::username(url).to_string()),
        ("password", quirks::password(url).to_string()),
        ("host", quirks::host(url).to_string()),
        ("hostname", quirks::hostname(url).to_string()),
        ("port", quirks::port(url).to_string()),
        ("pathname", quirks::pathname(url).to_string()),
        ("search", quirks::search(url).to_string()),
        ("hash", quirks::hash(url).to_string()),
    ];
    let parts = parts.map(|(name, value)| (name, JsValue::from(value)));
    js_json::stringify(&JsObject::from(parts).into())
}

/// The names and values of a query, in JSON.
pub(super) fn pairs_of(query: &[u8]) -> String {
    let pairs = form_urlencoded::parse(query)
        .map(|(name, value)| JsValue::Array(vec![JsValue::from(&*name), JsValue::from(&*value)]));
    js_json::stringify(&JsValue::Array(pairs.collect()))
}

/// The query of names and values in JSON.
pub(super) fn query_of(pairs: &str) -> String {
    let pairs: Vec<(String, String)> = js_json::from_str(pairs).unwrap_or_default();
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}
