//! An Incoming Request monitor's requests as Node's telemetry worker takes
//! them from its queue (`ProcessIncomingRequestIngest`): the queued request
//! (`IncomingRequestIngestJobData`), when it arrived, the monitor's key
//! swept out of what is kept of it (`redactMonitorSecret`), and the request
//! the monitor is judged on (`IncomingMonitorRequest`), stored as Postgres
//! takes JSON (`toStorableJson`).

use crate::record_text::REQUEST_BODY_TEXT;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::js_json::{self, JsObject, JsValue};
use serde_json::{json, Map, Value};
use std::fmt::{self, Write as _};
use uuid::Uuid;

/// The monitor type whose requests these are (`MonitorType.IncomingRequest`).
pub const INCOMING_REQUEST: &str = "Incoming Request";

/// What a redacted value is replaced with (`REDACTED`).
pub const REDACTED: &str = "[REDACTED]";

/// Node's refusal of a queued request that names no monitor key.
pub const INVALID_SECRET_KEY_MESSAGE: &str = "Invalid Secret Key";

/// A monitor key shorter than this is too likely to occur in a request by
/// chance to be swept out of it (`MIN_SWEEPABLE_SECRET_LENGTH`).
pub(crate) const MIN_SWEEPABLE_SECRET_LENGTH: usize = 8;

/// How deep a request is swept; anything deeper is dropped (`MAX_DEPTH`).
const MAX_DEPTH: usize = 12;

/// The webhook senders whose verification handshake the endpoint answers
/// (`WebhookVerificationProvider`).
pub const ANSWERED_VERIFICATION_PROVIDERS: [&str; 5] = [
    "Azure Event Grid",
    "CloudEvents",
    "Slack",
    "Microsoft Graph",
    "Okta",
];

/// A request as the endpoint queued it (`IncomingRequestIngestJobData`).
#[derive(Clone, PartialEq)]
pub struct IncomingRequestJobData {
    /// The monitor's key, from the request's URL.
    pub secret_key: String,
    /// The request's headers, without the secrets the endpoint took out.
    pub request_headers: Value,
    /// The request's body, its fields in the order they were sent; `None` when it had none.
    pub request_body: Option<JsValue>,
    pub request_method: Option<String>,
    /// When the endpoint received the request.
    pub ingestion_timestamp: Option<Value>,
    /// The probe the request came through, when one forwarded it.
    pub received_via_probe_id: Option<String>,
    /// The hashes of the project secrets the request presented.
    pub presented_secret_hashes: Vec<String>,
    /// Why the request's signature, if it had one, proved nothing.
    pub signature_problem: Option<String>,
    /// The verification handshake the endpoint answered for the request.
    pub answered_verification: Option<String>,
    /// Upgrade-compatibility slot ID from an earlier release's `IncomingRequestLatestPayloadStore`.
    pub coalesced_payload_id: Option<String>,
}

impl fmt::Debug for IncomingRequestJobData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingRequestJobData")
            .field("secret_key", &REDACTED)
            .field("request_headers", &self.request_headers)
            .field("request_body", &self.request_body)
            .field("request_method", &self.request_method)
            .field("ingestion_timestamp", &self.ingestion_timestamp)
            .field("received_via_probe_id", &self.received_via_probe_id)
            .field("presented_secret_hashes", &self.presented_secret_hashes)
            .field("signature_problem", &self.signature_problem)
            .field("answered_verification", &self.answered_verification)
            .field("coalesced_payload_id", &self.coalesced_payload_id)
            .finish()
    }
}

fn text(data: &Value, key: &str) -> Option<String> {
    data.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The field a request is queued with for its body: the text it is, or the text of its JSON
/// ([`REQUEST_BODY_TEXT`]), which is beside it.
pub fn queued_body(body: JsValue) -> (&'static str, String, Option<Value>) {
    match body {
        JsValue::String(text) => ("requestBody", text, None),
        json => {
            let text = js_json::stringify(&json);
            (REQUEST_BODY_TEXT, text, Some(json.into()))
        }
    }
}

/// A queued request as the JSON Node's servers keep of it in Valkey: its body among its fields,
/// in the order it was sent. Its body may be large, and is written once.
pub(crate) fn to_kept_text(request: &Value) -> String {
    let Some(fields) = request.as_object() else {
        return request.to_string();
    };
    let mut kept = String::from("{");
    for (name, value) in fields {
        let body = value.as_str().filter(|_| name == REQUEST_BODY_TEXT);
        if name == "requestBody" && fields.contains_key(REQUEST_BODY_TEXT) {
            continue;
        }
        if kept.len() > 1 {
            kept.push(',');
        }
        // A `String` takes whatever is written to it.
        let _ = match body {
            Some(body) => write!(kept, r#""requestBody":{body}"#),
            None => write!(kept, "{}:{value}", Value::from(name.as_str())),
        };
    }
    kept.push('}');
    kept
}

/// Takes the cookies out of the headers of a request that may have come to a server of an earlier
/// release, which kept them: they are the session of whoever opened the monitor's address in the
/// browser they are signed in to OneUptime with.
fn take_cookies_out(headers: &mut Value) {
    if let Some(headers) = headers.as_object_mut() {
        headers.retain(|name, _| !name.eq_ignore_ascii_case("cookie"));
    }
}

/// The request kept as the JSON object `kept`, with its body's text ([`REQUEST_BODY_TEXT`]) in the
/// order it has there and without its cookies; `None` when that is no JSON object.
pub(crate) fn from_kept_text(kept: &str) -> Option<Value> {
    let JsValue::Object(request) = js_json::parse(kept)? else {
        return None;
    };
    let body = request
        .get("requestBody")
        .filter(|body| body.is_object_like() && !request.contains_key(REQUEST_BODY_TEXT))
        .map(js_json::stringify);
    let mut request = Map::from(request);
    if let Some(body) = body {
        request.insert(REQUEST_BODY_TEXT.to_string(), Value::String(body));
    }
    request.get_mut("requestHeaders").map(take_cookies_out);
    Some(Value::Object(request))
}

impl IncomingRequestJobData {
    /// The request queued as `data`; one that names no monitor key is
    /// refused as Node refuses it ([`INVALID_SECRET_KEY_MESSAGE`]).
    pub fn read(data: &Value) -> Result<Self, &'static str> {
        let body = data
            .get(REQUEST_BODY_TEXT)
            .and_then(Value::as_str)
            .and_then(js_json::parse)
            .or_else(|| data.get("requestBody").map(JsValue::from));
        Self::with_body(data, body)
    }

    /// [`Self::read`], with the body taken out of `data`: it may be large, and is not kept twice.
    pub(crate) fn take(data: &mut Value) -> Result<Self, &'static str> {
        let fields = data.as_object_mut();
        let (text, body) = fields.map_or((None, None), |fields| {
            (
                fields.remove(REQUEST_BODY_TEXT),
                fields.remove("requestBody"),
            )
        });
        let text = text.as_ref().and_then(Value::as_str);
        let body = text
            .and_then(js_json::parse)
            .or_else(|| body.map(JsValue::from));
        Self::with_body(data, body)
    }

    fn with_body(data: &Value, request_body: Option<JsValue>) -> Result<Self, &'static str> {
        let secret_key = text(data, "secretKey")
            .filter(|key| !key.is_empty())
            .ok_or(INVALID_SECRET_KEY_MESSAGE)?;
        let mut request_headers = data.get("requestHeaders").cloned().unwrap_or(Value::Null);
        take_cookies_out(&mut request_headers);
        Ok(Self {
            secret_key,
            request_headers,
            request_body,
            request_method: text(data, "requestMethod"),
            ingestion_timestamp: data.get("ingestionTimestamp").cloned(),
            received_via_probe_id: text(data, "receivedViaProbeId"),
            presented_secret_hashes: data
                .get("presentedSecretHashes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            signature_problem: text(data, "signatureProblem"),
            answered_verification: text(data, "answeredVerification"),
            coalesced_payload_id: text(data, "coalescedPayloadId"),
        })
    }

    /// The request's method as the monitor reads it: `POST` when it was
    /// one, `GET` for anything else.
    pub fn http_method(&self) -> &'static str {
        if self.request_method.as_deref() == Some("POST") {
            "POST"
        } else {
            "GET"
        }
    }

    /// When the request arrived (`getReceivedAt`): the time the endpoint
    /// wrote down, or `now` when it wrote none that reads as a time or one
    /// still to come; to the millisecond, as Node keeps times.
    pub fn received_at(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let now = to_millisecond(now);
        self.ingestion_timestamp
            .as_ref()
            .and_then(Value::as_str)
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|at| to_millisecond(at.with_timezone(&Utc)))
            .filter(|at| *at <= now)
            .unwrap_or(now)
    }

    /// The probe the request came through, when the endpoint named one by
    /// a valid id.
    pub fn received_via_probe(&self) -> Option<Uuid> {
        self.received_via_probe_id
            .as_deref()
            .filter(|id| crate::json::is_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
    }

    /// The verification handshake answered for the request, when it names
    /// one the endpoint answers.
    pub fn answered_verification(&self) -> Option<&'static str> {
        let answered = self.answered_verification.as_deref()?;
        ANSWERED_VERIFICATION_PROVIDERS
            .into_iter()
            .find(|provider| *provider == answered)
    }
}

/// A time to the millisecond, as a JavaScript `Date` holds it.
pub fn to_millisecond(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// A time as JavaScript's `Date.toISOString` writes it.
pub fn iso_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An id as Node serializes an `ObjectID`.
pub fn object_id_json(id: Uuid) -> Value {
    json!({"_type": "ObjectID", "value": id.to_string()})
}

/// The request a monitor is judged on (`IncomingMonitorRequest`), as Node
/// serializes it.
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingMonitorRequest {
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub request_headers: Map<String, Value>,
    pub request_body: Option<JsValue>,
    pub request_method: &'static str,
    pub received_at: DateTime<Utc>,
    pub checked_at: DateTime<Utc>,
    pub received_via_probe_id: Option<Uuid>,
    pub answered_verification: Option<&'static str>,
}

impl IncomingMonitorRequest {
    /// The request as Node writes it, with `onlyCheckForIncomingRequestReceivedAt`
    /// false: a request that arrived, not a check of when one last did. A JSON body's text
    /// ([`REQUEST_BODY_TEXT`]) is beside it.
    pub fn into_json(self) -> Value {
        let mut request = Map::new();
        request.insert("projectId".to_string(), object_id_json(self.project_id));
        request.insert("monitorId".to_string(), object_id_json(self.monitor_id));
        request.insert(
            "requestHeaders".to_string(),
            Value::Object(self.request_headers),
        );
        if let Some(body) = self.request_body {
            if body.is_object_like() {
                let text = Value::String(js_json::stringify(&body));
                request.insert(REQUEST_BODY_TEXT.to_string(), text);
            }
            request.insert("requestBody".to_string(), body.into());
        }
        request.insert(
            "incomingRequestReceivedAt".to_string(),
            Value::String(iso_time(self.received_at)),
        );
        request.insert(
            "onlyCheckForIncomingRequestReceivedAt".to_string(),
            Value::Bool(false),
        );
        request.insert(
            "requestMethod".to_string(),
            Value::String(self.request_method.to_string()),
        );
        request.insert(
            "checkedAt".to_string(),
            Value::String(iso_time(self.checked_at)),
        );
        if let Some(probe_id) = self.received_via_probe_id {
            request.insert("receivedViaProbeId".to_string(), object_id_json(probe_id));
        }
        if let Some(answered) = self.answered_verification {
            request.insert(
                "answeredVerification".to_string(),
                Value::String(answered.to_string()),
            );
        }
        Value::Object(request)
    }
}

/// A JSON value as Postgres keeps it (`toStorableJson`).
pub fn to_storable_json(value: &Value) -> Value {
    ou_wire::storable_json(value).into_owned()
}

/// `payload` with every text holding the monitor's key `secret`, in any
/// case, holding [`REDACTED`] in its place (`redactMonitorSecret`): texts,
/// keys and all, to the depth Node sweeps. A key too short to be told from
/// ordinary text is not swept.
///
/// The key is found case-insensitively, and exactly the characters it
/// matched are cut.
pub fn redact_monitor_secret(payload: &Value, secret: &str) -> Value {
    redact_monitor_secret_in_order(payload.into(), secret).into()
}

/// [`redact_monitor_secret`], of a payload whose fields keep their order. A text without the key
/// is not copied: it may be large.
pub(crate) fn redact_monitor_secret_in_order(payload: JsValue, secret: &str) -> JsValue {
    if secret.encode_utf16().count() < MIN_SWEEPABLE_SECRET_LENGTH {
        return payload;
    }
    let secret = lower_cased(secret);
    redact_texts(payload, &|text| {
        mask_places(text, |_, rest| length_in_any_case(rest, &secret))
    })
}

/// `payload` with each text in it, the names of its fields too, as `redact` makes it, to the
/// depth Node sweeps. What `redact` answers nothing for stays as it is.
pub(crate) fn redact_texts(payload: JsValue, redact: &dyn Fn(&str) -> Option<String>) -> JsValue {
    sweep(payload, redact, 0)
}

fn sweep(value: JsValue, redact: &dyn Fn(&str) -> Option<String>, depth: usize) -> JsValue {
    if depth > MAX_DEPTH {
        return JsValue::Null;
    }
    let redacted = |text: String| redact(&text).unwrap_or(text);
    match value {
        JsValue::String(text) => JsValue::String(redacted(text)),
        JsValue::Array(items) => JsValue::Array(
            items
                .into_iter()
                .map(|item| sweep(item, redact, depth + 1))
                .collect(),
        ),
        JsValue::Object(fields) => {
            let mut swept = JsObject::new();
            for (key, child) in fields {
                swept.insert(redacted(key), sweep(child, redact, depth + 1));
            }
            JsValue::Object(swept)
        }
        other => other,
    }
}

/// `text` with [`REDACTED`] in place of each secret in it, left to right; `None` when it has none.
/// `secret_at` says how long the secret is that begins at a place, given the text before the place
/// and the text from it on.
pub(crate) fn mask_places(
    text: &str,
    secret_at: impl Fn(&str, &str) -> Option<usize>,
) -> Option<String> {
    let mut masked = String::new();
    let (mut copied, mut at) = (0, 0);
    while let Some(character) = text[at..].chars().next() {
        if let Some(length) = secret_at(&text[..at], &text[at..]) {
            masked.push_str(&text[copied..at]);
            masked.push_str(REDACTED);
            at += length;
            copied = at;
        } else {
            at += character.len_utf8();
        }
    }
    if copied == 0 {
        return None;
    }
    masked.push_str(&text[copied..]);
    Some(masked)
}

/// `text` in lower case, character by character, for [`length_in_any_case`].
pub(crate) fn lower_cased(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// How much of `text` is `secret` ([`lower_cased`]) in any case, when it begins with it: whole
/// characters, also when a character's lower case is longer than what is left of the secret.
pub(crate) fn length_in_any_case(text: &str, secret: &[char]) -> Option<usize> {
    let mut left = secret.iter();
    for (start, character) in text.char_indices() {
        for lower in character.to_lowercase() {
            if left.next().is_some_and(|next| *next != lower) {
                return None;
            }
        }
        if left.len() == 0 {
            return Some(start + character.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_that_an_earlier_release_took_is_read_without_its_cookies(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let taken = json!({ "secretKey": "key",
            "requestHeaders": { "cookie": "user-token=a", "Cookie": "b", "host": "shop.test" } });
        let queued = IncomingRequestJobData::read(&taken)?.request_headers;
        assert_eq!(queued, json!({ "host": "shop.test" }));
        let kept = from_kept_text(&taken.to_string()).ok_or("a request")?;
        assert_eq!(kept["requestHeaders"], queued);
        Ok(())
    }

    #[test]
    fn incoming_request_job_data_debug_redacts_secret_key() {
        let job = IncomingRequestJobData {
            secret_key: "incoming-monitor-secret-21424".to_string(),
            request_headers: json!({ "content-type": "application/json" }),
            request_body: Some(JsValue::String("ok".to_string())),
            request_method: Some("POST".to_string()),
            ingestion_timestamp: None,
            received_via_probe_id: None,
            presented_secret_hashes: Vec::new(),
            signature_problem: None,
            answered_verification: None,
            coalesced_payload_id: None,
        };
        let rendered = format!("{job:?}");
        assert!(rendered.contains("secret_key: \"[REDACTED]\""));
        assert!(!rendered.contains("incoming-monitor-secret-21424"));
    }
}
