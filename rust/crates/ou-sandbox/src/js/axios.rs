//! What a script's axios call resolves or rejects with, as VMRunner's shim
//! builds it from what `VMHttpBridge` hands back (`parseAxiosResult`): the
//! response's headers as Node's http module merges them, its body decoded as
//! the request's `responseType` and `responseEncoding` ask, and the
//! AxiosErrors the shim rejects with.

use crate::error::SandboxError;
use crate::host::MemoryTracker;
use crate::http_bridge::SanitizedAxiosConfig;
use crate::js::heap::Tracked;
use crate::js::json::{self, ParseError};
use crate::js::value::JsValue;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use url::Url;

/// The headers of which Node's http module keeps the first of repeated
/// lines and drops the rest (`matchKnownFields` in `_http_incoming.js`).
const FIRST_LINE_ONLY_HEADERS: [&str; 18] = [
    "age",
    "authorization",
    "content-length",
    "content-type",
    "etag",
    "expires",
    "from",
    "host",
    "if-modified-since",
    "if-unmodified-since",
    "last-modified",
    "location",
    "max-forwards",
    "proxy-authorization",
    "referer",
    "retry-after",
    "server",
    "user-agent",
];

/// A response's header lines as Node's http module merges them for axios
/// (`IncomingMessage._addHeaderLine`): `set-cookie` as an array of every
/// cookie, the first line of a header that takes one value, `cookie` lines
/// joined with "; " and the lines of any other header with ", ".
pub fn header_object(lines: &[(String, String)]) -> JsValue {
    enum Merged {
        Text(String),
        Cookies(Vec<String>),
    }
    let mut merged: BTreeMap<&str, Merged> = BTreeMap::new();
    for (name, value) in lines {
        let name = name.as_str();
        match merged.get_mut(name) {
            None if name == "set-cookie" => {
                merged.insert(name, Merged::Cookies(vec![value.clone()]));
            }
            None => {
                merged.insert(name, Merged::Text(value.clone()));
            }
            Some(Merged::Cookies(cookies)) => cookies.push(value.clone()),
            Some(Merged::Text(_)) if FIRST_LINE_ONLY_HEADERS.contains(&name) => {}
            Some(Merged::Text(text)) => {
                text.push_str(if name == "cookie" { "; " } else { ", " });
                text.push_str(value);
            }
        }
    }
    JsValue::object(
        merged
            .into_iter()
            .map(|(name, value)| {
                let value = match value {
                    Merged::Text(text) => JsValue::string(text),
                    Merged::Cookies(cookies) => {
                        JsValue::array(cookies.into_iter().map(JsValue::string).collect())
                    }
                };
                (name.to_string(), value)
            })
            .collect(),
    )
}

/// Why a response's body did not become its `data`.
#[derive(Debug)]
pub enum DataError {
    /// The shim rejects with an AxiosError of this name, message and code;
    /// `data` is what the response holds by then, if anything.
    Refused {
        /// The error's `name`.
        name: &'static str,
        /// The error's `message`.
        message: String,
        /// The error's `code`, if it has one.
        code: Option<&'static str>,
        /// The response's `data`, if it was set before the failure.
        data: Option<JsValue>,
    },
    /// The run would pass one of its limits.
    Limit(SandboxError),
}

/// The response's `data`, decoded from its body as VMRunner's shim decodes
/// it: the bytes themselves for `responseType: 'arraybuffer'`; otherwise
/// text in `responseEncoding` (UTF-8 by default, a leading byte order mark
/// dropped), read as JSON unless `responseType` names another type or
/// `transitional.forcedJSONParsing` is false. Text that is not JSON stays
/// text, unless `responseType` is 'json' and `transitional.silentJSONParsing`
/// is false. What it builds is held to `memory`.
pub fn response_data(
    body: Vec<u8>,
    config: &SanitizedAxiosConfig,
    memory: &MemoryTracker,
) -> Result<JsValue, DataError> {
    let response_type = config.response_type.as_deref();
    if response_type == Some("arraybuffer") {
        return Ok(JsValue::bytes(body));
    }
    let encoding = config.response_encoding.as_deref();
    let mut text = decode_text(&body, encoding).map_err(|message| DataError::Refused {
        name: "TypeError",
        message,
        code: None,
        data: None,
    })?;
    drop(body);
    if encoding.is_none_or(|encoding| encoding.is_empty() || encoding == "utf8")
        && text.starts_with('\u{feff}')
    {
        text.replace_range(..'\u{feff}'.len_utf8(), "");
    }
    // Held while it is read, as the script's own text would be.
    let text = Tracked::new(text);
    let parse_json = response_type == Some("json")
        || (config.forced_json_parsing && response_type.is_none_or(str::is_empty));
    if parse_json && !text.is_empty() {
        match json::parse(&text, memory) {
            Ok(value) => return Ok(value),
            Err(ParseError::Limit(error)) => return Err(DataError::Limit(error)),
            Err(ParseError::Syntax(message))
                if response_type == Some("json") && !config.silent_json_parsing =>
            {
                return Err(DataError::Refused {
                    name: "SyntaxError",
                    message,
                    code: Some("ERR_BAD_RESPONSE"),
                    data: Some(JsValue::String(text)),
                });
            }
            Err(ParseError::Syntax(_)) => {}
        }
    }
    Ok(JsValue::String(text))
}

/// The body as text in `encoding` (VMRunner's `decodeResponseText`), or the
/// TypeError's message for an encoding it does not know.
fn decode_text(body: &[u8], encoding: Option<&str>) -> Result<String, String> {
    let Some(encoding) = encoding.filter(|encoding| !encoding.is_empty()) else {
        return Ok(decode_utf8(body));
    };
    Ok(match encoding.to_lowercase().as_str() {
        "utf8" | "utf-8" => decode_utf8(body),
        "latin1" | "binary" => body.iter().map(|&byte| char::from(byte)).collect(),
        "ascii" => body.iter().map(|&byte| char::from(byte & 0x7f)).collect(),
        // An odd last byte is dropped; a lone surrogate, which a Rust string
        // cannot hold, reads as U+FFFD.
        "utf16le" | "utf-16le" | "ucs2" | "ucs-2" => char::decode_utf16(
            body.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair)),
        )
        .map(|unit| unit.unwrap_or('\u{fffd}'))
        .collect(),
        "base64" => STANDARD.encode(body),
        "base64url" => URL_SAFE_NO_PAD.encode(body),
        "hex" => hex::encode(body),
        _ => return Err(format!("Unknown encoding: {encoding}")),
    })
}

/// UTF-8 as VMRunner's decoder reads it: each byte of a sequence that is not
/// UTF-8 reads as U+FFFD of its own (where a WHATWG decoder gives one for a
/// truncated sequence).
fn decode_utf8(body: &[u8]) -> String {
    let mut text = String::with_capacity(body.len());
    for chunk in body.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|_| '\u{fffd}'));
    }
    text
}

/// The `config` VMRunner's shim gives a response and its error
/// (`VMHttpBridge`'s `serializedResponseConfig`): the method, the URL the
/// request went to (without its `params`), the byte limits it ran under, and
/// the response type and encoding the script asked for, if it asked.
pub fn response_config(
    method: &str,
    config: Option<&Map<String, Value>>,
    url: &Url,
    sanitized: &SanitizedAxiosConfig,
) -> JsValue {
    let method = if method == "request" {
        config
            .and_then(|config| config.get("method"))
            .and_then(Value::as_str)
            .filter(|method| !method.is_empty())
            .unwrap_or("get")
            .to_lowercase()
    } else {
        method.to_string()
    };
    let mut fields = BTreeMap::new();
    fields.insert("method".to_string(), JsValue::string(method));
    fields.insert("url".to_string(), JsValue::string(url.to_string()));
    fields.insert(
        "maxContentLength".to_string(),
        JsValue::Number(sanitized.max_content_length as f64),
    );
    fields.insert(
        "maxBodyLength".to_string(),
        JsValue::Number(sanitized.max_body_length as f64),
    );
    for (key, value) in [
        ("responseType", &sanitized.response_type),
        ("responseEncoding", &sanitized.response_encoding),
    ] {
        if let Some(value) = value {
            fields.insert(key.to_string(), JsValue::string(value.clone()));
        }
    }
    JsValue::object(fields)
}

/// The `request` VMRunner's shim gives a response and its error: an opaque
/// marker, never the host's request.
pub fn opaque_request() -> JsValue {
    JsValue::object(BTreeMap::from([(
        "__oneuptimeOpaqueRequest".to_string(),
        JsValue::Bool(true),
    )]))
}

/// An AxiosError as VMRunner's shim builds one (`createAxiosError`), for a
/// response of `status`.
pub fn error(
    name: &str,
    message: String,
    code: Option<&str>,
    status: u16,
    config: JsValue,
    response: JsValue,
) -> JsValue {
    JsValue::object(BTreeMap::from([
        ("name".to_string(), JsValue::string(name)),
        ("message".to_string(), JsValue::string(message)),
        (
            "code".to_string(),
            code.map_or(JsValue::Undefined, JsValue::string),
        ),
        ("config".to_string(), config),
        ("request".to_string(), opaque_request()),
        ("response".to_string(), response),
        ("isAxiosError".to_string(), JsValue::Bool(true)),
        ("status".to_string(), JsValue::Number(f64::from(status))),
    ]))
}

/// The AxiosError a response whose body VMHttpBridge could not read or hand
/// over rejects with: the reader's message, as `AxiosError.from` wraps it
/// (`ERR_BAD_RESPONSE`, the name of the error it wrapped), whatever the
/// status, and the response with an empty body.
pub fn body_error(message: &str, status: u16, config: JsValue, response: JsValue) -> JsValue {
    error(
        "Error",
        message.to_string(),
        Some("ERR_BAD_RESPONSE"),
        status,
        config,
        response,
    )
}

/// The AxiosError a response of a status `validateStatus` refuses rejects
/// with: axios's message and code (4xx `ERR_BAD_REQUEST`, any other
/// `ERR_BAD_RESPONSE`), the request's config, and the response itself.
pub fn status_error(status: u16, config: JsValue, response: JsValue) -> JsValue {
    let code = if (400..500).contains(&status) {
        "ERR_BAD_REQUEST"
    } else {
        "ERR_BAD_RESPONSE"
    };
    error(
        "AxiosError",
        format!("Request failed with status code {status}"),
        Some(code),
        status,
        config,
        response,
    )
}

/// The config a request made through an axios instance carries, as VMRunner's
/// shim merges it: the instance's `defaults` with what the call gave over
/// them, `headers` and `transitional` merged one level down.
pub fn merge_config(defaults: Option<&JsValue>, given: Option<&JsValue>) -> Option<JsValue> {
    let given = given.filter(|given| given.is_truthy());
    let Some(defaults) = defaults else {
        return given.cloned();
    };
    let (JsValue::Object(base), Some(JsValue::Object(over))) = (defaults, given) else {
        return Some(defaults.clone());
    };
    let mut merged = BTreeMap::clone(base);
    for (key, value) in over.iter() {
        let value = match (key.as_str(), base.get(key), value) {
            ("headers" | "transitional", Some(JsValue::Object(under)), JsValue::Object(over)) => {
                let mut both = BTreeMap::clone(under);
                both.extend(over.iter().map(|(k, v)| (k.clone(), v.clone())));
                JsValue::object(both)
            }
            _ => value.clone(),
        };
        merged.insert(key.clone(), value);
    }
    Some(JsValue::object(merged))
}

/// VMRunner's refusal of a function found at `path` in a request.
pub fn function_refused(path: &str) -> SandboxError {
    SandboxError::HttpError(format!(
        "Functions are not supported in axios config because of security. Found a function at \"{path}\". Please remove it or replace it with a plain value."
    ))
}
