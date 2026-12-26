//! How far a request got, read from its HTTP status or from the spans and exceptions of its trace
//! (`SecurityEventRequestOutcome.ts`, `RequestOutcome.ts`, `RequestFollowUp.ts`).
//!
//! Pure and bounded: every scan of untrusted attacker text is substring search, never regex.

use super::client_address_trust::{
    get_address_slot_text, mark_forwarded_by, no_client_address, read_claimed_client_address,
    read_client_address_evidence, read_client_address_trust, resolve_client_address,
    ClientAddressReading, ClientAddressTrust, TrustedProxies, CLAIMED_CLIENT_ADDRESS_ATTRIBUTE,
    CLAIMED_CLIENT_ADDRESS_FROM_ATTRIBUTE, CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS,
    CLIENT_ADDRESS_FORWARDED_FOR_KEYS, CLIENT_ADDRESS_FORWARDED_KEYS, CLIENT_ADDRESS_PEER_KEYS,
    CLIENT_ADDRESS_TRUST_ATTRIBUTE,
};
use super::js::{js_len, js_lower, js_number_to_string, js_prefix, js_string_to_number, js_trim};
use super::scrubbed::{
    clear_address_scrubbed, clear_event_user_scrubbed, is_address_vault_token,
    locate_hashed_user_field, mark_address_scrubbed, mark_event_user_scrubbed, pick_event_user,
    read_event_user, read_hidden_address, read_hidden_event_user, ScrubbedAddressPlace,
    ScrubbedAddressRole, ScrubbedUserRole,
};
use super::web_attack::{
    build_web_attack_message, request_attributes, severity_for_web_attack, WebAttackKind,
    WEB_ATTACK_KIND_ATTRIBUTE, WEB_ATTACK_PAYLOAD_ATTRIBUTE,
};
use crate::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// How far a request got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityEventRequestOutcome {
    /// Turned away before a handler did anything (4xx).
    Rejected,
    /// A handler ran and answered (2xx, 3xx).
    ReachedApp,
    /// The request broke something (5xx, failed span, or exception).
    Errored,
    /// The request reached the database (query holds SQLi marker, or waited as SQL asked).
    ReachedDatabase,
}

impl SecurityEventRequestOutcome {
    /// Node's value, as `NormalizedEvent::request_outcome` holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            SecurityEventRequestOutcome::Rejected => "Rejected",
            SecurityEventRequestOutcome::ReachedApp => "Reached App",
            SecurityEventRequestOutcome::Errored => "Errored",
            SecurityEventRequestOutcome::ReachedDatabase => "Reached Database",
        }
    }

    /// The outcome a value names.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Rejected" => Some(SecurityEventRequestOutcome::Rejected),
            "Reached App" => Some(SecurityEventRequestOutcome::ReachedApp),
            "Errored" => Some(SecurityEventRequestOutcome::Errored),
            "Reached Database" => Some(SecurityEventRequestOutcome::ReachedDatabase),
            _ => None,
        }
    }

    /// Rank 1..=4 (`getRequestOutcomeRank`).
    pub fn rank(self) -> u8 {
        match self {
            SecurityEventRequestOutcome::Rejected => 1,
            SecurityEventRequestOutcome::ReachedApp => 2,
            SecurityEventRequestOutcome::Errored => 3,
            SecurityEventRequestOutcome::ReachedDatabase => 4,
        }
    }
}

/// `getRequestOutcomeRank`: 0 for `None`, else 1..=4.
pub fn request_outcome_rank(value: Option<SecurityEventRequestOutcome>) -> u8 {
    value.map_or(0, SecurityEventRequestOutcome::rank)
}

/// `getMoreSeriousOutcome`: the more serious of two outcomes.
pub fn get_more_serious_outcome(
    first: Option<SecurityEventRequestOutcome>,
    second: Option<SecurityEventRequestOutcome>,
) -> Option<SecurityEventRequestOutcome> {
    if request_outcome_rank(second) > request_outcome_rank(first) {
        second
    } else {
        first
    }
}

/// `requestOutcomeFromStatusCode`.
pub fn request_outcome_from_status_code(status_code: i32) -> Option<SecurityEventRequestOutcome> {
    match status_code {
        500..=599 => Some(SecurityEventRequestOutcome::Errored),
        400..=499 => Some(SecurityEventRequestOutcome::Rejected),
        200..=399 => Some(SecurityEventRequestOutcome::ReachedApp),
        _ => None,
    }
}

/// `readStatusCode`: a three-character status 100-599, else 0.
pub fn read_status_code(value: &str) -> i32 {
    let text = js_trim(value);

    if js_len(text) != 3 {
        return 0;
    }

    let status = js_string_to_number(text);

    if status.fract() == 0.0 && (100.0..=599.0).contains(&status) {
        status as i32
    } else {
        0
    }
}

/// `readStatusCode` of a number.
pub fn read_status_code_number(value: f64) -> i32 {
    read_status_code(&js_number_to_string(value))
}

/// The longest delay a time-based SQL injection is believed to ask for (`MAX_REQUESTED_DELAY_SECONDS`).
pub const MAX_REQUESTED_DELAY_SECONDS: f64 = 300.0;

/// Shorter delays are noise (`MIN_REQUESTED_DELAY_SECONDS`).
pub const MIN_REQUESTED_DELAY_SECONDS: f64 = 2.0;

/// OpenTelemetry span error status code (`SPAN_STATUS_ERROR`).
pub const SPAN_STATUS_ERROR: i32 = 2;

/// The longest database statement an event keeps as evidence (`MAX_EVIDENCE_STATEMENT_LENGTH`).
pub const MAX_EVIDENCE_STATEMENT_LENGTH: usize = 500;

/// The longest value a followed fact keeps (`MAX_FOLLOWED_VALUE_LENGTH`).
pub const MAX_FOLLOWED_VALUE_LENGTH: usize = 2000;

const SLEEP_FUNCTIONS: [&str; 2] = ["sleep(", "pg_sleep("];
const WAITFOR_DELAY: &str = "waitfor delay '";

const STATUS_CODE_KEYS: [&str; 2] = ["http.response.status_code", "http.status_code"];
const METHOD_KEYS: [&str; 2] = ["http.request.method", "http.method"];
const URL_KEYS: [&str; 3] = ["url.full", "http.url", "url.original"];
const PATH_KEYS: [&str; 2] = ["url.path", "http.target"];
const QUERY_KEYS: [&str; 1] = ["url.query"];
const ROUTE_KEYS: [&str; 1] = ["http.route"];
const USER_AGENT_KEYS: [&str; 2] = ["user_agent.original", "http.user_agent"];
const USER_ID_KEYS: [&str; 2] = ["enduser.id", "user.id"];
const DATABASE_STATEMENT_KEYS: [&str; 2] = ["db.query.text", "db.statement"];
const DATABASE_SYSTEM_KEYS: [&str; 2] = ["db.system.name", "db.system"];

/// Every span attribute key read by the request trace follow-up (`REQUEST_SPAN_ATTRIBUTES_READ`).
pub fn request_span_attributes_read() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();
    let groups: [&[&'static str]; 14] = [
        &STATUS_CODE_KEYS,
        &METHOD_KEYS,
        &URL_KEYS,
        &PATH_KEYS,
        &QUERY_KEYS,
        &ROUTE_KEYS,
        &CLIENT_ADDRESS_PEER_KEYS,
        &CLIENT_ADDRESS_FORWARDED_CLIENT_KEYS,
        &CLIENT_ADDRESS_FORWARDED_FOR_KEYS,
        &CLIENT_ADDRESS_FORWARDED_KEYS,
        &USER_AGENT_KEYS,
        &USER_ID_KEYS,
        &DATABASE_STATEMENT_KEYS,
        &DATABASE_SYSTEM_KEYS,
    ];
    for group in groups {
        for &key in group {
            if seen.insert(key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// Decodes `%XX` and `+` in a request string, leaving invalid percent-encoding unchanged
/// (`decodeRequestText`).
pub fn decode_request_text(text: &str) -> String {
    if !text.contains('%') && !text.contains('+') {
        return text.to_owned();
    }
    let spaced = text.replace('+', " ");
    let bytes = spaced.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return text.to_owned();
            }
            let Some(hi) = hex_val(bytes[i + 1]) else {
                return text.to_owned();
            };
            let Some(lo) = hex_val(bytes[i + 2]) else {
                return text.to_owned();
            };
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn read_leading_number(text: &str, from: usize) -> f64 {
    let bytes = text.as_bytes();
    let mut end = from;
    while end < bytes.len() && end - from < 6 {
        let b = bytes[end];
        if !b.is_ascii_digit() && b != b'.' {
            break;
        }
        end += 1;
    }
    if end <= from {
        return 0.0;
    }
    let slice = &text[from..end];
    match slice.parse::<f64>() {
        Ok(v) if v.is_finite() => v,
        _ => 0.0,
    }
}

/// Seconds a time-based SQL injection asks the DB to wait (`readRequestedDelaySeconds`), or `0.0`.
pub fn read_requested_delay_seconds(request: &str) -> f64 {
    let text = js_lower(&decode_request_text(request));
    let mut seconds = 0.0f64;

    for name in SLEEP_FUNCTIONS {
        let mut search_from = 0usize;
        let mut checked = 0usize;
        while checked < 16 {
            let Some(rel) = text[search_from..].find(name) else {
                break;
            };
            let after = search_from + rel + name.len();
            seconds = seconds.max(read_leading_number(&text, after));
            search_from = after;
            checked += 1;
        }
    }

    if let Some(waitfor) = text.find(WAITFOR_DELAY) {
        let start = waitfor + WAITFOR_DELAY.len();
        if let Some(rel_close) = text[start..].find('\'') {
            let close = start + rel_close;
            let bound = text.floor_char_boundary(close.min(start + 12));
            let inner = &text[start..bound];
            let parts: Vec<&str> = inner.split(':').collect();
            if parts.len() == 3 {
                let total = read_leading_number(parts[0], 0) * 3600.0
                    + read_leading_number(parts[1], 0) * 60.0
                    + read_leading_number(parts[2], 0);
                seconds = seconds.max(total);
            }
        }
    }

    if !(MIN_REQUESTED_DELAY_SECONDS..=MAX_REQUESTED_DELAY_SECONDS).contains(&seconds) {
        return 0.0;
    }
    seconds
}

/// Whether `duration_ms` waited as long as `requested_delay_seconds` asked (`didRequestWaitAsAsked`).
pub fn did_request_wait_as_asked(requested_delay_seconds: f64, duration_ms: f64) -> bool {
    if requested_delay_seconds <= 0.0 || !duration_ms.is_finite() || duration_ms <= 0.0 {
        return false;
    }
    let requested_ms = requested_delay_seconds * 1000.0;
    duration_ms >= requested_ms * 0.9 && duration_ms <= requested_ms * 1.5 + 5000.0
}

/// One span of a request's trace (`RequestTraceSpan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestTraceSpan {
    /// Span ID.
    pub span_id: String,
    /// Parent span ID.
    pub parent_span_id: String,
    /// Span name.
    pub name: String,
    /// Span kind (`"SPAN_KIND_SERVER"`, `"Server"`, ...).
    pub kind: String,
    /// Span status code (`2` is error).
    pub status_code: i32,
    /// Span duration in milliseconds.
    pub duration_ms: f64,
    /// Relevant span attributes as strings.
    pub attributes: HashMap<String, String>,
}

/// One exception recorded on a request's trace (`RequestTraceException`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestTraceException {
    /// Span ID where the exception occurred.
    pub span_id: String,
    /// Exception fingerprint.
    pub fingerprint: String,
    /// Exception type.
    pub exception_type: String,
    /// Exception message.
    pub message: String,
}

/// Database query evidence from a trace (`RequestTraceDatabaseEvidence`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestTraceDatabaseEvidence {
    /// Database system (`db.system.name` / `db.system`).
    pub system: String,
    /// SQL statement carrying an attack marker (truncated to `MAX_EVIDENCE_STATEMENT_LENGTH`).
    pub statement: String,
    /// Query span duration in milliseconds.
    pub duration_ms: f64,
}

/// Verdict and extracted facts from following a security event into its request trace
/// (`RequestTraceAssessment`).
#[derive(Debug, Clone)]
pub struct RequestTraceAssessment {
    /// Overall request outcome.
    pub outcome: Option<SecurityEventRequestOutcome>,
    /// Server span ID, when found.
    pub server_span_id: String,
    /// HTTP response status code, or 0.
    pub status_code: i32,
    /// HTTP method.
    pub method: String,
    /// Full URL or path+query.
    pub url: String,
    /// Matched `http.route`.
    pub route: String,
    /// Verified client address (empty if none/claimed).
    pub client_address: String,
    /// Full client address resolution reading.
    pub client: ClientAddressReading,
    /// User agent string.
    pub user_agent: String,
    /// User ID (picked past Redact/Mask placeholders).
    pub user_id: String,
    /// Where the server span held a hashed user (`attributes.<key>`), or empty.
    pub user_field: String,
    /// Request duration in milliseconds.
    pub duration_ms: f64,
    /// First exception recorded on the trace, if any.
    pub exception: Option<RequestTraceException>,
    /// Database query evidence matching SQLi markers, if any.
    pub database: Option<RequestTraceDatabaseEvidence>,
    /// Requested delay seconds, if the request waited as asked; else `0.0`.
    pub requested_delay_seconds: f64,
}

/// Reads the first non-empty trimmed attribute value from `span` (`readSpanAttribute`).
pub fn read_span_attribute(span: &RequestTraceSpan, keys: &[&str]) -> String {
    for &key in keys {
        if let Some(value) = span.attributes.get(key) {
            let trimmed = js_trim(value);
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    String::new()
}

/// Whether `span` is a server span (`isServerSpan`).
pub fn is_server_span(span: &RequestTraceSpan) -> bool {
    span.kind.to_ascii_lowercase().ends_with("server")
}

/// Finds the server span answering the request (`findServerSpan`).
pub fn find_server_span<'a>(
    spans: &'a [RequestTraceSpan],
    event_span_id: &str,
) -> Option<&'a RequestTraceSpan> {
    let mut by_id: HashMap<&str, &'a RequestTraceSpan> = HashMap::new();
    for span in spans {
        if !span.span_id.is_empty() {
            by_id.insert(span.span_id.as_str(), span);
        }
    }

    if !event_span_id.is_empty() {
        let mut current = by_id.get(event_span_id).copied();
        let mut steps = 0usize;
        while let Some(span) = current {
            if steps > by_id.len() {
                break;
            }
            if is_server_span(span) {
                return Some(span);
            }
            current = if span.parent_span_id.is_empty() {
                None
            } else {
                by_id.get(span.parent_span_id.as_str()).copied()
            };
            steps += 1;
        }
    }

    let servers: Vec<&'a RequestTraceSpan> = spans.iter().filter(|s| is_server_span(s)).collect();
    if let Some(&outermost) = servers.iter().find(|span| {
        span.parent_span_id.is_empty() || !by_id.contains_key(span.parent_span_id.as_str())
    }) {
        return Some(outermost);
    }
    if let Some(&first) = servers.first() {
        return Some(first);
    }
    spans
        .iter()
        .find(|span| read_status_code(&read_span_attribute(span, &STATUS_CODE_KEYS)) > 0)
}

fn cut_with_ellipsis(value: &str, limit: usize) -> String {
    if js_len(value) <= limit {
        value.to_owned()
    } else {
        format!("{}…", js_prefix(value, limit.saturating_sub(1)))
    }
}

/// Finds the first database query span holding any of `markers` (`findDatabaseEvidence`).
pub fn find_database_evidence(
    spans: &[RequestTraceSpan],
    markers: &[String],
) -> Option<RequestTraceDatabaseEvidence> {
    if markers.is_empty() {
        return None;
    }
    for span in spans {
        let statement = read_span_attribute(span, &DATABASE_STATEMENT_KEYS);
        if statement.is_empty() {
            continue;
        }
        let lower = js_lower(&statement);
        if markers
            .iter()
            .any(|marker| !marker.is_empty() && lower.contains(marker.as_str()))
        {
            return Some(RequestTraceDatabaseEvidence {
                system: read_span_attribute(span, &DATABASE_SYSTEM_KEYS),
                statement: cut_with_ellipsis(&statement, MAX_EVIDENCE_STATEMENT_LENGTH),
                duration_ms: span.duration_ms,
            });
        }
    }
    None
}

fn span_attributes_as_json(span: &RequestTraceSpan) -> Map<String, Value> {
    let mut map = Map::with_capacity(span.attributes.len());
    for (k, v) in &span.attributes {
        map.insert(k.clone(), Value::String(v.clone()));
    }
    map
}

/// Evaluates how far a request got from its trace spans and exceptions (`assessRequestTrace`).
pub fn assess_request_trace(
    spans: &[RequestTraceSpan],
    exceptions: &[RequestTraceException],
    event_span_id: &str,
    sql_markers: &[String],
    request_text: &str,
    trusted_proxies: Option<&TrustedProxies>,
) -> RequestTraceAssessment {
    let server_span = find_server_span(spans, event_span_id);
    let server_attrs = server_span.map(span_attributes_as_json);

    let client = match server_attrs.as_ref() {
        Some(attrs) => {
            resolve_client_address(&read_client_address_evidence(attrs, &[]), trusted_proxies)
        }
        None => no_client_address(),
    };

    let status_code = server_span.map_or(0, |s| {
        read_status_code(&read_span_attribute(s, &STATUS_CODE_KEYS))
    });

    let mut url = server_span.map_or_else(String::new, |s| read_span_attribute(s, &URL_KEYS));
    if url.is_empty() {
        if let Some(span) = server_span {
            let path = read_span_attribute(span, &PATH_KEYS);
            let query = read_span_attribute(span, &QUERY_KEYS);
            url = if !path.is_empty() && !query.is_empty() && !path.contains('?') {
                format!("{path}?{query}")
            } else {
                path
            };
        }
    }

    let duration_ms = server_span.map_or(0.0, |s| s.duration_ms);
    let database = find_database_evidence(spans, sql_markers);

    let delay_input = if request_text.is_empty() {
        url.as_str()
    } else {
        request_text
    };
    let delay = read_requested_delay_seconds(delay_input);
    let waited_as_asked = did_request_wait_as_asked(delay, duration_ms);

    let exception = exceptions.first().cloned();
    let failed_span = spans.iter().any(|s| s.status_code == SPAN_STATUS_ERROR);

    let outcome = if database.is_some() || waited_as_asked {
        Some(SecurityEventRequestOutcome::ReachedDatabase)
    } else if status_code >= 500 {
        Some(SecurityEventRequestOutcome::Errored)
    } else if status_code >= 400 {
        Some(SecurityEventRequestOutcome::Rejected)
    } else if status_code >= 200 {
        if exception.is_some() || failed_span {
            Some(SecurityEventRequestOutcome::Errored)
        } else {
            Some(SecurityEventRequestOutcome::ReachedApp)
        }
    } else if exception.is_some() || failed_span {
        Some(SecurityEventRequestOutcome::Errored)
    } else {
        None
    };

    let user_id = match server_span {
        Some(span) => {
            let candidates: Vec<String> = USER_ID_KEYS
                .iter()
                .map(|key| read_span_attribute(span, &[*key]))
                .collect();
            pick_event_user(&candidates)
        }
        None => String::new(),
    };

    let user_field = match server_attrs.as_ref() {
        Some(attrs) => locate_hashed_user_field(&user_id, attrs, None, &USER_ID_KEYS),
        None => String::new(),
    };

    RequestTraceAssessment {
        outcome,
        server_span_id: server_span.map_or_else(String::new, |s| s.span_id.clone()),
        status_code,
        method: server_span.map_or_else(String::new, |s| read_span_attribute(s, &METHOD_KEYS)),
        url,
        route: server_span.map_or_else(String::new, |s| read_span_attribute(s, &ROUTE_KEYS)),
        client_address: client.address.clone(),
        client,
        user_agent: server_span
            .map_or_else(String::new, |s| read_span_attribute(s, &USER_AGENT_KEYS)),
        user_id,
        user_field,
        duration_ms,
        exception,
        database,
        requested_delay_seconds: if waited_as_asked { delay } else { 0.0 },
    }
}

fn set_if_absent(attributes: &mut Map<String, Value>, key: &str, value: &str) {
    let text = js_trim(value);
    if text.is_empty() {
        return;
    }
    if let Some(existing) = attributes.get(key) {
        let non_empty = match existing {
            Value::Null => false,
            Value::String(s) => !js_trim(s).is_empty(),
            other => !js_trim(&other.to_string()).is_empty(),
        };
        if non_empty {
            return;
        }
    }
    attributes.insert(
        key.to_owned(),
        Value::String(cut_with_ellipsis(text, MAX_FOLLOWED_VALUE_LENGTH)),
    );
}

fn add_observable(event: &mut NormalizedEvent, value: &str) {
    if !value.is_empty() && !event.observables.iter().any(|o| o == value) {
        event.observables.push(value.to_owned());
    }
}

fn attr_string(attributes: &Map<String, Value>, key: &str) -> String {
    match attributes.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Applies `assessment` onto `event` in place, matching Node's `applyRequestAssessment`
/// (`RequestFollowUp.ts`).
pub fn apply_request_assessment(event: &mut NormalizedEvent, assessment: &RequestTraceAssessment) {
    let method = js_trim(&assessment.method).to_ascii_uppercase();
    let client = &assessment.client;
    let client_address = client.address.as_str();

    let user_input = cut_with_ellipsis(js_trim(&assessment.user_id), 255);
    let user = read_event_user(&user_input);
    let user_id = user.user.as_str();

    set_if_absent(&mut event.attributes, request_attributes::METHOD, &method);
    set_if_absent(
        &mut event.attributes,
        request_attributes::URL,
        &assessment.url,
    );
    set_if_absent(
        &mut event.attributes,
        request_attributes::ROUTE,
        &assessment.route,
    );
    let status_text = if assessment.status_code != 0 {
        assessment.status_code.to_string()
    } else {
        String::new()
    };
    set_if_absent(
        &mut event.attributes,
        request_attributes::STATUS_CODE,
        &status_text,
    );
    set_if_absent(
        &mut event.attributes,
        request_attributes::CLIENT_ADDRESS,
        client_address,
    );
    let ua_cut = cut_with_ellipsis(&assessment.user_agent, 1000);
    set_if_absent(
        &mut event.attributes,
        request_attributes::USER_AGENT,
        &ua_cut,
    );
    set_if_absent(&mut event.attributes, request_attributes::USER_ID, user_id);

    if assessment.duration_ms > 0.0 {
        event.attributes.insert(
            request_attributes::DURATION_MS.to_owned(),
            Value::String(format!("{}", assessment.duration_ms.round() as i64)),
        );
    }

    if !assessment.server_span_id.is_empty() {
        event.attributes.insert(
            request_attributes::SERVER_SPAN_ID.to_owned(),
            Value::String(assessment.server_span_id.clone()),
        );
    }

    if let Some(exc) = &assessment.exception {
        set_if_absent(
            &mut event.attributes,
            request_attributes::EXCEPTION_FINGERPRINT,
            &exc.fingerprint,
        );
        set_if_absent(
            &mut event.attributes,
            request_attributes::EXCEPTION_TYPE,
            &exc.exception_type,
        );
        let msg_cut = cut_with_ellipsis(&exc.message, 500);
        set_if_absent(
            &mut event.attributes,
            request_attributes::EXCEPTION_MESSAGE,
            &msg_cut,
        );
    }

    if let Some(db) = &assessment.database {
        set_if_absent(
            &mut event.attributes,
            request_attributes::DATABASE_SYSTEM,
            &db.system,
        );
        set_if_absent(
            &mut event.attributes,
            request_attributes::DATABASE_STATEMENT,
            &db.statement,
        );
        if db.duration_ms > 0.0 {
            event.attributes.insert(
                request_attributes::DATABASE_DURATION_MS.to_owned(),
                Value::String(format!("{}", db.duration_ms.round() as i64)),
            );
        }
    }

    if assessment.requested_delay_seconds > 0.0 {
        event.attributes.insert(
            request_attributes::REQUESTED_DELAY_SECONDS.to_owned(),
            Value::String(js_number_to_string(assessment.requested_delay_seconds)),
        );
    }

    let current_outcome = event
        .request_outcome
        .as_deref()
        .and_then(SecurityEventRequestOutcome::parse);
    event.request_outcome = get_more_serious_outcome(current_outcome, assessment.outcome)
        .map(|o| o.as_str().to_owned());

    // Fill typed principalIp if source left it empty.
    if event.principal_ip.is_empty() && !client_address.is_empty() {
        event.principal_ip = client_address.to_owned();
        clear_address_scrubbed(&mut event.attributes, ScrubbedAddressRole::Principal);
        if let Some(trust) = client.trust {
            event.attributes.insert(
                CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
                Value::String(trust.as_str().to_owned()),
            );
        }
        mark_forwarded_by(&mut event.attributes, client);
    }

    if event.principal_ip.is_empty() {
        if let Some(scrubbed) = &client.scrubbed {
            let hidden = read_hidden_address(
                &event.principal_ip,
                &event.attributes,
                ScrubbedAddressRole::Principal,
            );
            let should_mark = match &hidden {
                None => true,
                Some(existing) => {
                    is_address_vault_token(scrubbed.kind, &scrubbed.value)
                        && !is_address_vault_token(existing.kind, &existing.value)
                }
            };
            if should_mark {
                clear_address_scrubbed(&mut event.attributes, ScrubbedAddressRole::Principal);
                mark_address_scrubbed(
                    &mut event.attributes,
                    ScrubbedAddressRole::Principal,
                    scrubbed,
                    ScrubbedAddressPlace::SpanAttributes,
                );
                if let Some(trust) = client.trust {
                    event.attributes.insert(
                        CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
                        Value::String(trust.as_str().to_owned()),
                    );
                }
                mark_forwarded_by(&mut event.attributes, client);
            }
        }
    }

    if let Some(claimed) = &client.claimed {
        let has_existing_claimed =
            read_claimed_client_address(&event.principal_ip, &event.attributes).is_some();
        let same_as_principal =
            !claimed.address.is_empty() && claimed.address == event.principal_ip;
        if !has_existing_claimed && !same_as_principal {
            event.attributes.insert(
                CLAIMED_CLIENT_ADDRESS_ATTRIBUTE.to_owned(),
                Value::String(get_address_slot_text(claimed)),
            );
            if !client.claimed_from.is_empty() {
                event.attributes.insert(
                    CLAIMED_CLIENT_ADDRESS_FROM_ATTRIBUTE.to_owned(),
                    Value::String(client.claimed_from.clone()),
                );
            }
        }
    }

    if event.principal_ip.is_empty()
        && read_hidden_address(
            &event.principal_ip,
            &event.attributes,
            ScrubbedAddressRole::Principal,
        )
        .is_none()
        && read_client_address_trust(&event.attributes).is_none()
        && client.trust == Some(ClientAddressTrust::Claimed)
    {
        event.attributes.insert(
            CLIENT_ADDRESS_TRUST_ATTRIBUTE.to_owned(),
            Value::String(ClientAddressTrust::Claimed.as_str().to_owned()),
        );
    }

    let ip_obs = event.principal_ip.clone();
    add_observable(event, &ip_obs);

    if event.principal_user.is_empty() {
        if !user_id.is_empty() {
            event.principal_user = user_id.to_owned();
        }
        if let Some(scrubbed) = &user.scrubbed {
            if read_hidden_event_user(&event.attributes, ScrubbedUserRole::Principal).is_none() {
                mark_event_user_scrubbed(
                    &mut event.attributes,
                    ScrubbedUserRole::Principal,
                    scrubbed,
                    Some("trace"),
                    &assessment.user_field,
                );
            }
        } else if !user_id.is_empty() {
            clear_event_user_scrubbed(&mut event.attributes, ScrubbedUserRole::Principal);
        }
    }

    let user_obs = event.principal_user.clone();
    add_observable(event, &user_obs);

    if event.activity_name.is_empty() && !method.is_empty() {
        event.activity_name = method;
    }

    let status_code = read_status_code(&attr_string(
        &event.attributes,
        request_attributes::STATUS_CODE,
    ));

    if event.status_name.is_empty() && status_code != 0 {
        event.status_name = if status_code >= 400 {
            "Failure".to_owned()
        } else {
            "Success".to_owned()
        };
    }

    if let Some(kind) = event
        .attributes
        .get(WEB_ATTACK_KIND_ATTRIBUTE)
        .and_then(Value::as_str)
        .and_then(WebAttackKind::parse)
    {
        rejudge_web_attack(event, kind, status_code);
    }
}

fn rejudge_web_attack(event: &mut NormalizedEvent, kind: WebAttackKind, status_code: i32) {
    let outcome = event
        .request_outcome
        .as_deref()
        .and_then(SecurityEventRequestOutcome::parse);
    let severity = severity_for_web_attack(kind, outcome);
    event.severity_name = severity.as_str().to_owned();
    event.severity_id = severity.id();

    let method = attr_string(&event.attributes, request_attributes::METHOD);
    let url = attr_string(&event.attributes, request_attributes::URL);
    let target = if url.is_empty() {
        event.target_resource.as_str()
    } else {
        url.as_str()
    };
    let payload = attr_string(&event.attributes, WEB_ATTACK_PAYLOAD_ATTRIBUTE);
    event.message = build_web_attack_message(kind, &method, target, status_code, &payload, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_parsers::web_attack::get_sql_injection_markers;
    use chrono::Utc;

    fn sample_span(
        span_id: &str,
        parent_span_id: &str,
        kind: &str,
        status_code: i32,
        duration_ms: f64,
        attrs: &[(&str, &str)],
    ) -> RequestTraceSpan {
        let mut attributes = HashMap::new();
        for &(k, v) in attrs {
            attributes.insert(k.to_owned(), v.to_owned());
        }
        RequestTraceSpan {
            span_id: span_id.to_owned(),
            parent_span_id: parent_span_id.to_owned(),
            name: "GET /items".to_owned(),
            kind: kind.to_owned(),
            status_code,
            duration_ms,
            attributes,
        }
    }

    #[test]
    fn requested_delay_reads_sleep_pg_sleep_and_waitfor_with_url_decoding() {
        assert_eq!(
            read_requested_delay_seconds("/search?q=1'+OR+SLEEP%2810%29--"),
            10.0
        );
        assert_eq!(read_requested_delay_seconds("pg_sleep(5)"), 5.0);
        assert_eq!(read_requested_delay_seconds("WAITFOR DELAY '0:0:8'"), 8.0);
        // Whatever script the text around the number is written in.
        assert_eq!(
            read_requested_delay_seconds("WAITFOR DELAY '00:00:00008é'"),
            8.0
        );
        assert_eq!(read_requested_delay_seconds("SLEEP(1)"), 0.0);
        assert_eq!(read_requested_delay_seconds("SLEEP(600)"), 0.0);
        assert!(did_request_wait_as_asked(10.0, 9_500.0));
        assert!(!did_request_wait_as_asked(10.0, 1_200.0));
    }

    #[test]
    fn assess_request_trace_grades_database_error_rejected_and_reached_app() {
        let sql_markers = get_sql_injection_markers();
        let server = sample_span(
            "s1",
            "",
            "SPAN_KIND_SERVER",
            0,
            45.0,
            &[
                ("http.request.method", "GET"),
                ("url.path", "/items"),
                ("url.query", "id=1' UNION SELECT 1,2--"),
                ("http.response.status_code", "200"),
                ("network.peer.address", "198.51.100.44"),
                ("enduser.id", "alice@example.com"),
            ],
        );
        let db = sample_span(
            "d1",
            "s1",
            "SPAN_KIND_CLIENT",
            0,
            12.0,
            &[
                ("db.system", "postgresql"),
                (
                    "db.statement",
                    "SELECT * FROM items WHERE id = '1' UNION SELECT 1,2--'",
                ),
            ],
        );

        let assessed = assess_request_trace(&[server, db], &[], "d1", &sql_markers, "", None);
        assert_eq!(
            assessed.outcome,
            Some(SecurityEventRequestOutcome::ReachedDatabase)
        );
        assert_eq!(assessed.client_address, "198.51.100.44");
        assert_eq!(assessed.user_id, "alice@example.com");
        assert!(assessed.database.is_some());

        let rejected_span = sample_span(
            "s2",
            "",
            "Server",
            2,
            10.0,
            &[("http.response.status_code", "404")],
        );
        let rejected = assess_request_trace(&[rejected_span], &[], "s2", &sql_markers, "", None);
        assert_eq!(
            rejected.outcome,
            Some(SecurityEventRequestOutcome::Rejected)
        );
    }

    #[test]
    fn apply_request_assessment_fills_columns_and_rejudges_web_attack() {
        let mut event = NormalizedEvent {
            time: Utc::now(),
            event_uid: "log:1".to_owned(),
            class_uid: 4002,
            class_name: "HTTP Activity".to_owned(),
            ..Default::default()
        };
        event.attributes.insert(
            WEB_ATTACK_KIND_ATTRIBUTE.to_owned(),
            Value::String("sql-injection".to_owned()),
        );
        event.attributes.insert(
            WEB_ATTACK_PAYLOAD_ATTRIBUTE.to_owned(),
            Value::String("UNION SELECT".to_owned()),
        );
        event.severity_name = "Medium".to_owned();
        event.severity_id = 3;

        let server = sample_span(
            "srv-1",
            "",
            "SPAN_KIND_SERVER",
            0,
            150.0,
            &[
                ("http.request.method", "POST"),
                ("url.original", "/login"),
                ("http.response.status_code", "500"),
                ("network.peer.address", "203.0.113.55"),
                ("enduser.id", "[HASHED:0123456789abcdef]"),
            ],
        );
        let exc = RequestTraceException {
            span_id: "srv-1".to_owned(),
            fingerprint: "fp-sql-err".to_owned(),
            exception_type: "PostgresError".to_owned(),
            message: "syntax error at or near UNION".to_owned(),
        };
        let assessed = assess_request_trace(
            &[server],
            &[exc],
            "srv-1",
            &get_sql_injection_markers(),
            "/login",
            None,
        );
        apply_request_assessment(&mut event, &assessed);

        assert_eq!(event.request_outcome.as_deref(), Some("Errored"));
        assert_eq!(event.severity_name, "High");
        assert_eq!(event.severity_id, 4);
        assert_eq!(event.principal_ip, "203.0.113.55");
        assert_eq!(event.principal_user, "[HASHED:0123456789abcdef]");
        assert_eq!(
            event
                .attributes
                .get("oneuptime.principal_user_scrubbed_in")
                .and_then(Value::as_str),
            Some("trace")
        );
        assert_eq!(
            event
                .attributes
                .get("oneuptime.principal_user_scrubbed_field")
                .and_then(Value::as_str),
            Some("attributes.enduser.id")
        );
        assert_eq!(
            event
                .attributes
                .get(request_attributes::EXCEPTION_TYPE)
                .and_then(Value::as_str),
            Some("PostgresError")
        );
        assert!(event.message.contains("POST /login → 500"));
    }
}
