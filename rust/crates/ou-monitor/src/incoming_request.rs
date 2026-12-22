//! An Incoming Request monitor's requests as Node's telemetry worker takes
//! them from its queue (`ProcessIncomingRequestIngest`): the queued request
//! (`IncomingRequestIngestJobData`), when it arrived, the monitor's key
//! swept out of what is kept of it (`redactMonitorSecret`), and the request
//! the monitor is judged on (`IncomingMonitorRequest`), stored as Postgres
//! takes JSON (`toStorableJson`).

use crate::evidence_redaction::to_stored_latest_request;
use chrono::{DateTime, SecondsFormat, Utc};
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
const MIN_SWEEPABLE_SECRET_LENGTH: usize = 8;

/// How deep a request is swept; anything deeper is dropped (`MAX_DEPTH`).
const MAX_DEPTH: usize = 12;

/// What a stored text holds in place of a character Postgres cannot keep
/// (`UNSTORABLE_CHARACTER_REPLACEMENT`).
pub const UNSTORABLE_CHARACTER_REPLACEMENT: char = '\u{FFFD}';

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
    /// The request's body; `None` when the request had none.
    pub request_body: Option<Value>,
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
            request_body: data.get("requestBody").cloned(),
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
    pub request_body: Option<Value>,
    pub request_method: &'static str,
    pub received_at: DateTime<Utc>,
    pub checked_at: DateTime<Utc>,
    pub received_via_probe_id: Option<Uuid>,
    pub answered_verification: Option<&'static str>,
}

impl IncomingMonitorRequest {
    /// The request as Node writes it, with `onlyCheckForIncomingRequestReceivedAt`
    /// false: a request that arrived, not a check of when one last did.
    pub fn to_json(&self) -> Value {
        let mut request = Map::new();
        request.insert("projectId".to_string(), object_id_json(self.project_id));
        request.insert("monitorId".to_string(), object_id_json(self.monitor_id));
        request.insert(
            "requestHeaders".to_string(),
            Value::Object(self.request_headers.clone()),
        );
        if let Some(body) = &self.request_body {
            request.insert("requestBody".to_string(), body.clone());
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
        if key == "requestHeaders" || key == "requestBody" {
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
    to_stored_latest_request(stored, keep_response_content)
}

/// A text as Postgres keeps it (`toStorableText`): `NUL`, which it cannot
/// keep in JSON, is replaced.
pub fn storable_text(text: &str) -> String {
    text.replace('\0', &UNSTORABLE_CHARACTER_REPLACEMENT.to_string())
}

/// A JSON value as Postgres keeps it (`toStorableJson`): its texts and keys
/// storable, a key made storable giving way to one that already was.
pub fn to_storable_json(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(storable_text(text)),
        Value::Array(items) => Value::Array(items.iter().map(to_storable_json).collect()),
        Value::Object(fields) => {
            let mut copy = Map::new();
            for (key, child) in fields {
                let storable = storable_text(key);
                let gives_way = storable != *key && fields.contains_key(&storable);
                if gives_way || copy.contains_key(&storable) {
                    continue;
                }
                copy.insert(storable, to_storable_json(child));
            }
            Value::Object(copy)
        }
        other => other.clone(),
    }
}

/// `payload` with every text holding the monitor's key `secret`, in any
/// case, holding [`REDACTED`] in its place (`redactMonitorSecret`): texts,
/// keys and all, to the depth Node sweeps. A key too short to be told from
/// ordinary text is not swept.
///
/// The key is found case-insensitively, and exactly the characters it
/// matched are cut.
pub fn redact_monitor_secret(payload: &Value, secret: &str) -> Value {
    if secret.encode_utf16().count() < MIN_SWEEPABLE_SECRET_LENGTH {
        return payload.clone();
    }
    let needle: Vec<char> = secret.chars().flat_map(char::to_lowercase).collect();
    sweep(payload, &needle, 0)
}

fn sweep(value: &Value, needle: &[char], depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::String(text) => Value::String(replace_all_insensitive(text, needle)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| sweep(item, needle, depth + 1))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, child)| {
                    (
                        replace_all_insensitive(key, needle),
                        sweep(child, needle, depth + 1),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `haystack` with each place it holds `needle` (lower-cased), in any case,
/// replaced by [`REDACTED`], left to right and without overlapping.
fn replace_all_insensitive(haystack: &str, needle: &[char]) -> String {
    let original: Vec<char> = haystack.chars().collect();
    // Each lower-cased character, with the character of `haystack` it came from.
    let lowered: Vec<(char, usize)> = original
        .iter()
        .enumerate()
        .flat_map(|(index, character)| character.to_lowercase().map(move |lower| (lower, index)))
        .collect();
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while let Some(window) = lowered.get(at..at + needle.len()) {
        let is_key = window
            .iter()
            .map(|(lower, _)| *lower)
            .eq(needle.iter().copied());
        match (is_key, window.first(), window.last()) {
            (true, Some((_, first)), Some((_, last))) => {
                found.push((*first, *last));
                at += needle.len();
            }
            _ => at += 1,
        }
    }
    if found.is_empty() {
        return haystack.to_string();
    }
    // A key spans at least two characters of `haystack` (no character
    // lower-cases to more than two), so each place found ends past the one
    // before it, though it may begin in the character that one ended in.
    let mut result = String::with_capacity(haystack.len());
    let mut cursor = 0;
    for (first, last) in found {
        result.extend(original.get(cursor..first.max(cursor)).unwrap_or_default());
        result.push_str(REDACTED);
        cursor = last + 1;
    }
    result.extend(original.get(cursor..).unwrap_or_default());
    result
}
