//! A script's requests: what it called `axios` with becomes the request the bridge makes, and the
//! bridge's answer becomes what `axios` resolves or rejects with.

use super::doors::Given;
use super::hashes::encoded;
use super::read_json;
use crate::error::SandboxError;
use crate::host::HostRuntime;
use crate::http_bridge::{
    json_is_truthy, query_of_config, refusal_of, resolve_request_target, validate_and_strip_config,
    HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse, HttpBudgetTracker, HttpCallSize,
    InFlightHttpGuard, SanitizedAxiosConfig, MAX_HTTP_CONFIG_BYTES, MAX_HTTP_REQUEST_BYTES,
};
use ou_config::js_json::{self, js_to_string, JsObject, JsValue};
use ou_js_engine::Answer;
use serde::de::IgnoredAny;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;
use url::{form_urlencoded, Url};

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

/// What axios says of a `method` that is no text.
const METHOD_IS_NO_TEXT: &str = "(utils$1.getSafeProp(...) || utils$1.getSafeProp(...) || \"get\").toLowerCase is not a function";
const FORM: &str = "application/x-www-form-urlencoded";
const MULTIPART: &str = "multipart/form-data";
const BOUNDARY: &str = "----OneUptimeFormBoundary7MA4YWxkTrZu0gW";

fn refused(message: &str) -> SandboxError {
    SandboxError::HttpError(message.to_string())
}

/// A request that may go out.
#[derive(Debug)]
pub(super) struct Prepared {
    pub(super) request: HttpBridgeRequest,
    /// Its own timeout, if that is less than the script has left, and what the script is told then.
    pub(super) timeout: Option<Duration>,
    pub(super) timeout_message: String,
    pub(super) in_flight: InFlightHttpGuard,
    pub(super) terms: Terms,
}

/// How its answer is read.
#[derive(Debug)]
pub(super) struct Terms {
    sanitized: SanitizedAxiosConfig,
    /// The `config` of the response.
    config: JsValue,
}

/// The data of a request, as the script gave it.
enum Data<'a> {
    Bytes(&'a [u8]),
    /// In JSON.
    Json(Cow<'a, str>),
}

/// Makes the request of a call: its method, whether its address is a text, the address, then its
/// config, or its data and its config, and what the data is.
pub(super) fn prepared(given: Given<'_>, host: &HostRuntime) -> Result<Prepared, SandboxError> {
    let method = given.text(1);
    let url = (given.text(2) != "undefined").then(|| given.text(3));
    let has_body = matches!(&*method, "post" | "put" | "patch");
    let (data_at, config_at) = if has_body { (4, 5) } else { (5, 4) };
    let data = (!given.bytes(data_at).is_empty()).then(|| match &*given.text(6) {
        "bytes" => Data::Bytes(given.bytes(data_at)),
        _ => Data::Json(given.text(data_at)),
    });

    let config = given.text(config_at);
    let (url_bytes, data_bytes) = (
        url.as_deref().map_or(0, str::len),
        given.bytes(data_at).len(),
    );
    let config_bytes = config.len();
    let is_read = (1..=MAX_HTTP_REQUEST_BYTES + MAX_HTTP_CONFIG_BYTES).contains(&config_bytes);
    let config = is_read.then(|| object_in(&config, host)).transpose()?;
    let (own_data, config) = without_data(config);
    let size = if has_body {
        HttpCallSize::WithBody {
            url: url_bytes,
            data: data_bytes,
            config: config_bytes,
        }
    } else if method == "request" {
        HttpCallSize::Request {
            config: config_bytes.saturating_add(data_bytes),
            config_without_data: js_json::stringify(&config).len(),
        }
    } else {
        HttpCallSize::WithoutBody {
            url: url_bytes,
            config: config_bytes.saturating_add(data_bytes),
        }
    };
    let in_flight = host.http_budget.reserve_request(size)?;

    let config = Value::from(config);
    let config = config.as_object();
    let mut sanitized = validate_and_strip_config(config)?;
    let (address, mut target) = resolve_request_target(&method, url.as_deref(), config)?;
    let answer_config = answer_config(&method, config, &target, &sanitized);
    let query = query_of_config(config, &host.http_budget)?;
    let address = if query.is_empty() {
        address
    } else {
        target.query_pairs_mut().extend_pairs(query);
        target.into()
    };
    let verb = verb_of(&method, config)?;

    let mut headers = std::mem::take(&mut sanitized.headers);
    let data = if has_body {
        data
    } else {
        data.or_else(|| own_data.map(|data| Data::Json(js_json::stringify(&data).into())))
    };
    let body = body_of(data, &mut headers, &verb, host)?;
    if body
        .as_ref()
        .is_some_and(|body| body.len() > sanitized.max_body_length)
    {
        return Err(refused("Request body larger than maxBodyLength limit"));
    }
    host.memory
        .send_or_read(address.len() + body.as_ref().map_or(0, Vec::len))?;

    let left_ms = host.remaining_duration().as_millis() as u64;
    let timeout_ms = sanitized.timeout_ms.filter(|timeout| *timeout < left_ms);
    let timeout_message = config
        .and_then(|config| config.get("timeoutErrorMessage"))
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(
            || format!("timeout of {}ms exceeded", sanitized.timeout_text),
            str::to_string,
        );
    let request = HttpBridgeRequest {
        method: verb,
        url: address,
        headers,
        body,
        // The script's own time stands still while it waits for memory.
        timeout_ms: left_ms
            .saturating_add(host.memory.longest_wait().as_millis() as u64)
            .max(1),
        max_response_bytes: host
            .http_budget
            .remaining_response_bytes()
            .min(sanitized.max_content_length),
        reject_unauthorized: sanitized.reject_unauthorized,
        tls_options: sanitized.tls_options.clone(),
        connect_within_ms: timeout_ms.unwrap_or(left_ms),
    };
    Ok(Prepared {
        request,
        timeout: timeout_ms.map(Duration::from_millis),
        timeout_message,
        in_flight,
        terms: Terms {
            sanitized,
            config: answer_config,
        },
    })
}

/// A config's `data`, and the config without it.
fn without_data(config: Option<JsObject>) -> (Option<JsValue>, JsValue) {
    let Some(mut config) = config else {
        return (None, JsObject::new().into());
    };
    let data = config.take("data");
    if data.is_none() {
        return (None, config.into());
    }
    let rest: JsObject = config
        .into_iter()
        .filter(|(name, _)| name != "data")
        .collect();
    (data, rest.into())
}

fn verb_of(method: &str, config: Option<&Map<String, Value>>) -> Result<String, SandboxError> {
    if method != "request" {
        return Ok(method.to_ascii_uppercase());
    }
    match config.and_then(|config| config.get("method")) {
        Some(Value::String(method)) if !method.is_empty() => Ok(method.to_uppercase()),
        Some(method) if json_is_truthy(method) => Err(refused(METHOD_IS_NO_TEXT)),
        _ => Ok("GET".to_string()),
    }
}

/// The bytes of a request's body, as axios makes them of its data. Headers that go with them are
/// set unless the script set them.
fn body_of(
    data: Option<Data<'_>>,
    headers: &mut BTreeMap<String, String>,
    verb: &str,
    host: &HostRuntime,
) -> Result<Option<Vec<u8>>, SandboxError> {
    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(name, value)| (name.clone(), value.clone()));
    let is_named = |kind: &str| {
        content_type
            .as_ref()
            .is_some_and(|(_, value)| value.contains(kind))
    };
    let is_json = is_named("application/json");
    let body = match data {
        None => None,
        Some(Data::Bytes(bytes)) => Some(bytes.to_vec()),
        Some(Data::Json(json)) if json.starts_with(['{', '[']) => {
            if json.starts_with('{') && is_named(FORM) {
                Some(form_of(&json, host)?)
            } else if json.starts_with('{') && is_named(MULTIPART) {
                if let Some((name, value)) = &content_type {
                    if !value.to_ascii_lowercase().contains("boundary=") {
                        let value = format!("{MULTIPART}; boundary={BOUNDARY}");
                        headers.insert(name.clone(), value);
                    }
                }
                Some(multipart_of(&json, host)?)
            } else {
                if content_type.is_none() {
                    headers.insert("content-type".to_string(), "application/json".to_string());
                }
                Some(json.into_owned().into_bytes())
            }
        }
        Some(Data::Json(json)) => match js_json::parse(&json) {
            // A text that is JSON already goes out as it is.
            Some(JsValue::String(text)) if is_json => {
                if serde_json::from_str::<IgnoredAny>(&text).is_ok() {
                    Some(text.trim().as_bytes().to_vec())
                } else {
                    Some(json.into_owned().into_bytes())
                }
            }
            Some(JsValue::String(text)) => (!text.is_empty()).then(|| text.into_bytes()),
            Some(_) if is_json => Some(json.into_owned().into_bytes()),
            None | Some(JsValue::Null | JsValue::Bool(false)) => None,
            Some(JsValue::Number(0.0)) => None,
            Some(_) => return Err(refused(
                "Data after transformation must be a string, an ArrayBuffer, a Buffer, or a Stream",
            )),
        },
    };
    let has_content_type = headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("content-type"));
    if matches!(verb, "POST" | "PUT" | "PATCH") && !has_content_type {
        headers.insert("content-type".to_string(), FORM.to_string());
    }
    Ok(body)
}

/// An object that the script gave, in JSON.
fn object_in(json: &str, host: &HostRuntime) -> Result<JsObject, SandboxError> {
    match read_json(json, &host.memory)? {
        Some(JsValue::Object(fields)) => Ok(fields),
        Some(_) => Ok(JsObject::new()),
        // It nests too deep.
        None => Err(refused("Maximum call stack size exceeded")),
    }
}

fn form_of(json: &str, host: &HostRuntime) -> Result<Vec<u8>, SandboxError> {
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (mut name, value) in object_in(json, host)? {
        add_to_form(&mut form, &mut name, &value, &host.http_budget)?;
    }
    Ok(form.finish().into_bytes())
}

/// Adds a field to a form as axios names it: `items[]=1`, `person[name]=Ada`.
fn add_to_form(
    form: &mut form_urlencoded::Serializer<'_, String>,
    name: &mut String,
    value: &JsValue,
    budget: &HttpBudgetTracker,
) -> Result<(), SandboxError> {
    let outer = name.len();
    match value {
        JsValue::Array(items) => {
            name.push_str("[]");
            for item in items {
                add_to_form(form, name, item, budget)?;
            }
        }
        JsValue::Object(object) => {
            for (key, item) in object.iter() {
                name.extend(["[", &key, "]"]);
                add_to_form(form, name, item, budget)?;
                name.truncate(outer);
            }
        }
        value => {
            let text = match value {
                JsValue::Null => String::new(),
                value => js_to_string(value),
            };
            budget.send_field(name, &text)?;
            form.append_pair(name, &text);
        }
    }
    name.truncate(outer);
    Ok(())
}

fn multipart_of(json: &str, host: &HostRuntime) -> Result<Vec<u8>, SandboxError> {
    let mut body = Vec::new();
    for (name, value) in object_in(json, host)? {
        body.extend_from_slice(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                .as_bytes(),
        );
        match bytes_in(&value) {
            Some(bytes) => body.extend_from_slice(&bytes),
            None => body.extend_from_slice(js_to_string(&value).as_bytes()),
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    Ok(body)
}

/// The bytes of a value that was bytes in the script: `{"type":"Buffer","data":[104,105]}`.
fn bytes_in(value: &JsValue) -> Option<Vec<u8>> {
    let object = value.as_object()?;
    if object.len() != 2 || object.get("type")?.as_str() != Some("Buffer") {
        return None;
    }
    let bytes = object.get("data")?.as_array()?.iter();
    bytes
        .map(|byte| match byte {
            JsValue::Number(byte) => Some(*byte as u8),
            _ => None,
        })
        .collect()
}

/// The `config` that a response and its error have.
fn answer_config(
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
    let mut fields = JsObject::from([
        ("method", method.into()),
        ("url", url.as_str().into()),
        (
            "maxContentLength",
            JsValue::Number(sanitized.max_content_length as f64),
        ),
        (
            "maxBodyLength",
            JsValue::Number(sanitized.max_body_length as f64),
        ),
    ]);
    for (name, value) in [
        ("responseType", &sanitized.response_type),
        ("responseEncoding", &sanitized.response_encoding),
    ] {
        if let Some(value) = value {
            fields.insert(name.to_string(), value.as_str().into());
        }
    }
    fields.into()
}

/// The body of an answer until the script reads it.
#[derive(Debug)]
pub(super) struct Body {
    bytes: Vec<u8>,
    /// Whether the script reads bytes, not text.
    is_raw: bool,
    encoding: Option<String>,
}

impl Terms {
    /// What the script is told of an answer, in JSON, and its body.
    pub(super) fn answer(
        self,
        id: i32,
        answer: HttpBridgeAnswer,
        budget: &HttpBudgetTracker,
    ) -> (String, Body) {
        let Self { sanitized, config } = self;
        let HttpBridgeResponse {
            status,
            status_text,
            headers,
            body,
            body_failure,
        } = answer.response;
        let refusal = if answer.is_counted {
            refusal_of(body_failure)
        } else {
            budget.charge_response(body.len(), body_failure, sanitized.max_content_length)
        };
        let failure = match &refusal {
            Some(message) => Some(failure(message, "ERR_BAD_RESPONSE", "Error")),
            None if sanitized.accepts_status(status) => None,
            None => {
                let code = if (400..500).contains(&status) {
                    "ERR_BAD_REQUEST"
                } else {
                    "ERR_BAD_RESPONSE"
                };
                let message = format!("Request failed with status code {status}");
                Some(failure(&message, code, "AxiosError"))
            }
        };
        let mut told = JsObject::from([
            ("id", JsValue::Number(f64::from(id))),
            ("status", JsValue::Number(f64::from(status))),
            ("statusText", status_text.into()),
            ("headers", headers_of(&headers)),
            ("config", config),
            ("reads", reads(&sanitized).into()),
        ]);
        if let Some(failure) = failure {
            told.insert("failure".to_string(), failure);
        }
        let body = Body {
            bytes: if refusal.is_some() { Vec::new() } else { body },
            is_raw: sanitized.response_type.as_deref() == Some("arraybuffer"),
            encoding: sanitized.response_encoding,
        };
        (js_json::stringify(&told.into()), body)
    }
}

fn failure(message: &str, code: &str, name: &str) -> JsValue {
    JsObject::from([
        ("message", message.into()),
        ("code", code.into()),
        ("name", name.into()),
    ])
    .into()
}

/// What the script makes of the body: its bytes, its text, or the value that the text is in JSON.
fn reads(config: &SanitizedAxiosConfig) -> &'static str {
    match config.response_type.as_deref() {
        Some("arraybuffer") => "bytes",
        Some("json") if !config.silent_json_parsing => "strict json",
        Some("json") => "json",
        None | Some("") if config.forced_json_parsing => "json",
        _ => "text",
    }
}

/// A response's header lines as Node's http module merges them
/// (`IncomingMessage._addHeaderLine`): `set-cookie` as a list of every cookie, the first line of a
/// header that takes one value, `cookie` lines joined with "; " and those of any other with ", ".
fn headers_of(lines: &[(String, String)]) -> JsValue {
    let mut order: Vec<&str> = Vec::new();
    let mut merged: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, value) in lines {
        let values = merged.entry(name.as_str()).or_default();
        if values.is_empty() {
            order.push(name);
        } else if FIRST_LINE_ONLY_HEADERS.contains(&name.as_str()) {
            continue;
        }
        values.push(value);
    }
    let headers = order.into_iter().map(|name| {
        let values = merged.remove(name).unwrap_or_default();
        let value = match name {
            "set-cookie" => JsValue::Array(values.into_iter().map(JsValue::from).collect()),
            "cookie" => values.join("; ").into(),
            _ => values.join(", ").into(),
        };
        (name.to_string(), value)
    });
    headers.collect::<JsObject>().into()
}

impl Body {
    /// The body as the script asked for it.
    pub(super) fn read(self) -> Result<Answer, SandboxError> {
        if self.is_raw {
            return Ok(Answer::Bytes(self.bytes));
        }
        let encoding = self.encoding.unwrap_or_default();
        if !matches!(encoding.to_lowercase().as_str(), "" | "utf8" | "utf-8") {
            return encoded(&self.bytes, &encoding)
                .map(Answer::from)
                .ok_or_else(|| {
                    SandboxError::RuntimeError(format!("TypeError: Unknown encoding: {encoding}"))
                });
        }
        // The mark at the beginning is no part of the text, unless the script names the encoding in
        // another way than axios does.
        let is_named = matches!(encoding.as_str(), "" | "utf8");
        let bytes = match self.bytes.strip_prefix("\u{feff}".as_bytes()) {
            Some(text) if is_named => text,
            _ => self.bytes.as_slice(),
        };
        Ok(Answer::from(String::from_utf8_lossy(bytes).into_owned()))
    }
}
