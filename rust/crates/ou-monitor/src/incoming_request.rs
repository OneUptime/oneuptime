//! An Incoming Request monitor's requests as Node's telemetry worker takes
//! them from its queue (`ProcessIncomingRequestIngest`): the queued request
//! (`IncomingRequestIngestJobData`), when it arrived, the monitor's key
//! swept out of what is kept of it (`redactMonitorSecret`), and the request
//! the monitor is judged on (`IncomingMonitorRequest`), stored as Postgres
//! takes JSON (`toStorableJson`).

use crate::evidence_redaction::to_stored_check;
use crate::record_text::REQUEST_BODY_TEXT;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::js_json::{self, JsObject, JsValue};
use serde_json::{json, Map, Value};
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
#[derive(Debug, Clone, PartialEq)]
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

fn text(data: &Value, key: &str) -> Option<String> {
    data.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The field a request is queued with for its body: the text it is, or the text of its JSON
/// ([`REQUEST_BODY_TEXT`]).
pub fn queued_body(body: &JsValue) -> (&'static str, String) {
    match body {
        JsValue::String(text) => ("requestBody", text.clone()),
        json => (REQUEST_BODY_TEXT, js_json::stringify(json)),
    }
}

/// A queued request as the JSON Node's servers keep of it in Valkey: its body among its fields,
/// in the order it was sent.
pub(crate) fn to_kept_text(request: &Value) -> Result<String, serde_json::Error> {
    let Some(fields) = request.as_object() else {
        return serde_json::to_string(request);
    };
    let mut kept = Vec::with_capacity(fields.len());
    for (name, value) in fields {
        match value.as_str() {
            Some(body) if name == REQUEST_BODY_TEXT => {
                kept.push(format!(r#""requestBody":{body}"#));
            }
            _ if name == "requestBody" && fields.contains_key(REQUEST_BODY_TEXT) => {}
            _ => kept.push(format!("{}:{value}", serde_json::to_string(name)?)),
        }
    }
    Ok(format!("{{{}}}", kept.join(",")))
}

/// The request kept as the JSON object `kept`, with its body's text ([`REQUEST_BODY_TEXT`]) in the
/// order it has there; `None` when that is no JSON object.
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
    Some(Value::Object(request))
}

impl IncomingRequestJobData {
    /// The request queued as `data`; one that names no monitor key is
    /// refused as Node refuses it ([`INVALID_SECRET_KEY_MESSAGE`]).
    pub fn read(data: &Value) -> Result<Self, &'static str> {
        let secret_key = text(data, "secretKey")
            .filter(|key| !key.is_empty())
            .ok_or(INVALID_SECRET_KEY_MESSAGE)?;
        Ok(Self {
            secret_key,
            request_headers: data.get("requestHeaders").cloned().unwrap_or(Value::Null),
            request_body: data
                .get(REQUEST_BODY_TEXT)
                .and_then(Value::as_str)
                .and_then(js_json::parse)
                .or_else(|| data.get("requestBody").map(JsValue::from)),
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
    pub fn to_json(&self) -> Value {
        let mut request = Map::new();
        request.insert("projectId".to_string(), object_id_json(self.project_id));
        request.insert("monitorId".to_string(), object_id_json(self.monitor_id));
        request.insert(
            "requestHeaders".to_string(),
            Value::Object(self.request_headers.clone()),
        );
        if let Some(body) = &self.request_body {
            if body.is_object_like() {
                let text = Value::String(js_json::stringify(body));
                request.insert(REQUEST_BODY_TEXT.to_string(), text);
            }
            request.insert("requestBody".to_string(), body.clone().into());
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

/// The copy of a stored request the monitor's readers see when the monitor
/// keeps no response content (`keepResponseContent = false`): omits
/// `requestHeaders` and `requestBody` and marks `isResponseContentOmitted`.
///
/// For monitors governed by `Monitor.keepResponseContent`, call
/// [`readers_copy_for`] instead.
pub fn readers_copy(stored: &Value) -> Value {
    let Some(fields) = stored.as_object() else {
        return stored.clone();
    };
    let mut copy = Map::new();
    let mut is_content_omitted = false;
    for (key, value) in fields {
        if key == "requestHeaders" || key == "requestBody" || key == REQUEST_BODY_TEXT {
            is_content_omitted = true;
            continue;
        }
        copy.insert(key.clone(), value.clone());
    }
    if is_content_omitted {
        copy.insert("isResponseContentOmitted".to_string(), Value::Bool(true));
    }
    Value::Object(copy)
}

/// The copy of an incoming request that readers see (`Monitor.incomingMonitorRequest`,
/// matching `MonitorRecordEvidence.toStoredLatestRequest`), governed by
/// `keep_response_content`:
/// - `true`: retains `requestHeaders` and `requestBody` with credentials/PII
///   redacted (while preserving genuine Amazon SNS / Azure Event Grid
///   subscription confirmation fields) and without `isResponseContentOmitted`.
/// - `false`: omits `requestHeaders` and `requestBody` and sets
///   `isResponseContentOmitted: true`.
pub fn readers_copy_for(stored: &Value, keep_response_content: bool) -> Value {
    let redacted = to_stored_check(
        stored,
        Some(INCOMING_REQUEST),
        None,
        keep_response_content,
        false,
    );
    to_storable_json(&redacted)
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
    redact_monitor_secret_in_order(&payload.into(), secret).into()
}

/// [`redact_monitor_secret`], of a payload whose fields keep their order.
pub(crate) fn redact_monitor_secret_in_order(payload: &JsValue, secret: &str) -> JsValue {
    if secret.encode_utf16().count() < MIN_SWEEPABLE_SECRET_LENGTH {
        return payload.clone();
    }
    let secret = lower_cased(secret);
    redact_texts(payload, &|text| {
        mask_places(text, |_, rest| length_in_any_case(rest, &secret))
    })
}

/// `payload` with each text in it, the names of its fields too, as `redact` makes it, to the
/// depth Node sweeps.
pub(crate) fn redact_texts(payload: &JsValue, redact: &dyn Fn(&str) -> String) -> JsValue {
    sweep(payload, redact, 0)
}

fn sweep(value: &JsValue, redact: &dyn Fn(&str) -> String, depth: usize) -> JsValue {
    if depth > MAX_DEPTH {
        return JsValue::Null;
    }
    match value {
        JsValue::String(text) => JsValue::String(redact(text)),
        JsValue::Array(items) => JsValue::Array(
            items
                .iter()
                .map(|item| sweep(item, redact, depth + 1))
                .collect(),
        ),
        JsValue::Object(fields) => {
            let mut swept = JsObject::new();
            for (key, child) in fields.iter() {
                swept.insert(redact(&key), sweep(child, redact, depth + 1));
            }
            JsValue::Object(swept)
        }
        other => other.clone(),
    }
}

/// `text` with [`REDACTED`] in place of each secret in it, left to right. `secret_at` says how long
/// the secret is that begins at a place, given the text before the place and the text from it on.
pub(crate) fn mask_places(text: &str, secret_at: impl Fn(&str, &str) -> Option<usize>) -> String {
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
    masked.push_str(&text[copied..]);
    masked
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
