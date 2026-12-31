//! `URL` and `URLSearchParams`, as the URL standard has them.

use crate::error::SandboxError;
use crate::host::MemoryTracker;
use ou_config::js_json::{self, JsObject, JsValue};
use url::{form_urlencoded, quirks, Url};

/// Maximum query pairs materialized by `URLSearchParams` in one host call.
const MAX_QUERY_PAIRS: usize = 65_536;
/// Maximum serialized JSON bytes for `URLSearchParams` pairs in one host call.
const MAX_QUERY_JSON_BYTES: usize = 16 * 1024 * 1024;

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

/// The names and values of a query, in JSON, streamed with incremental memory accounting.
pub(super) fn pairs_of(query: &[u8], memory: &MemoryTracker) -> Result<String, SandboxError> {
    let mut out = String::from("[");
    let mut count = 0usize;
    let mut checked = 0usize;
    for (name, value) in form_urlencoded::parse(query) {
        count += 1;
        if count > MAX_QUERY_PAIRS {
            return Err(SandboxError::MemoryLimitExceeded {
                limit_bytes: MAX_QUERY_JSON_BYTES,
                attempted_bytes: out.len().saturating_add(1),
            });
        }
        if count > 1 {
            out.push(',');
        }
        out.push('[');
        out.push_str(&js_json::stringify(&JsValue::from(&*name)));
        out.push(',');
        out.push_str(&js_json::stringify(&JsValue::from(&*value)));
        out.push(']');
        if out.len() > MAX_QUERY_JSON_BYTES {
            return Err(SandboxError::MemoryLimitExceeded {
                limit_bytes: MAX_QUERY_JSON_BYTES,
                attempted_bytes: out.len(),
            });
        }
        if out.len() > checked {
            checked = (2 * out.len()).max(64 * 1024);
            memory.ensure_room(checked)?;
        }
    }
    out.push(']');
    Ok(out)
}

/// The query of names and values in JSON.
pub(super) fn query_of(pairs: &str) -> String {
    let pairs: Vec<(String, String)> = js_json::from_str(pairs).unwrap_or_default();
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}
