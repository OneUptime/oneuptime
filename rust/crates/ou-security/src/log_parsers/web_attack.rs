//! Attacks in a web server's access log, and in any log line written inside a request
//! (`WebAttackLogParser.ts`).
//!
//! Only a line that carries an attack string becomes an event - SQL injection, path traversal,
//! a Log4Shell JNDI lookup (looked for in any line, as a lookup, never the bare string a rule
//! names) - or a request for a well-known sensitive file the site refused, or one that holds
//! secrets it answered (`sensitive_file_probe`). Common and combined log lines, JSON access logs,
//! HAProxy's own lines and a project's own nginx format are read for the client, the method,
//! the target and the status; an application's line for the same from its attributes. Behind a
//! trusted proxy, the client is the one it forwarded. The severity follows how far the request
//! got.

use serde_json::{Map, Value};

use super::access_log_format::{read_access_log_fields, variables, AccessLogFormat};
use super::client_address_trust::{
    is_trusted_proxy, mark_client_address_trust, read_address_text, read_client_address_evidence,
    resolve_client_address, span_address_attributes, AddressAttributes, ClientAddressEvidence,
    ClientAddressReading, ClientAddressTrust, TrustedProxies,
};
use super::format::SecurityLogFormat;
use super::haproxy::{
    read_haproxy_log_client, read_haproxy_log_line, HaproxyRoute, HAPROXY_BACKEND_ATTRIBUTE,
    HAPROXY_FRONTEND_ATTRIBUTE, HAPROXY_SERVER_ATTRIBUTE,
};
use super::helpers::{read_string, read_value};
use super::js::{
    js_len, js_lower, js_number_to_string, js_prefix, js_string_to_number, js_trim, js_trim_end,
};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    build_log_security_event, cut_text, read_attribute, read_ip_address_only,
    read_remote_ip_address_only, read_word, LogSecurityEventInput, SecurityLogLine,
    MAX_JSON_LINE_LENGTH, MAX_TEXT_LINE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use super::request_outcome::{request_outcome_from_status_code, SecurityEventRequestOutcome};
use super::scrubbed::{
    mark_address_scrubbed, read_scrubbed_address, ScrubbedAddress, ScrubbedAddressPlace,
    ScrubbedAddressRole, MAX_SCRUBBED_ADDRESS_LENGTH,
};
use super::sensitive_file_probe::{
    read_body_size, read_content_type, read_sensitive_file_request, SensitiveFileAnswer,
    SensitiveFileRequest, SENSITIVE_FILE_PROBE_WORDS,
};
use crate::normalized_event::NormalizedEvent;

/// OCSF HTTP Activity.
pub const WEB_HTTP_ACTIVITY_CLASS_UID: i32 = 4002;
/// The attack a request carried, on every event this parser makes.
pub const WEB_ATTACK_KIND_ATTRIBUTE: &str = "web.attack.kind";
/// The word that carries the attack, when the event's target does not hold it.
pub const WEB_ATTACK_PAYLOAD_ATTRIBUTE: &str = "web.attack.payload";
/// The sensitive path a SensitiveFile request asked for, as it is counted.
pub const WEB_SENSITIVE_FILE_PATH_ATTRIBUTE: &str = "web.sensitive_file.path";
/// What the site answered a SensitiveFile request with.
pub const WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE: &str = "web.sensitive_file.answer";
/// What a sensitive file the site served says first.
pub const SENSITIVE_FILE_SERVED_LABEL: &str = "Sensitive file served";

/// The request attributes an event keeps (`SECURITY_REQUEST_ATTRIBUTES`).
pub mod request_attributes {
    /// The method.
    pub const METHOD: &str = "http.request.method";
    /// The URL.
    pub const URL: &str = "url.original";
    /// The status.
    pub const STATUS_CODE: &str = "http.response.status_code";
    /// The user agent.
    pub const USER_AGENT: &str = "user_agent.original";
    /// The route the app matched.
    pub const ROUTE: &str = "http.route";
    /// Where the request came from, when that is known.
    pub const CLIENT_ADDRESS: &str = "client.address";
    /// Who was signed in.
    pub const USER_ID: &str = "enduser.id";
    /// How long the request took.
    pub const DURATION_MS: &str = "oneuptime.request.duration_ms";
    /// The server span that answered it.
    pub const SERVER_SPAN_ID: &str = "oneuptime.request.span_id";
    /// Exception fingerprint from the trace.
    pub const EXCEPTION_FINGERPRINT: &str = "oneuptime.exception.fingerprint";
    /// Exception type from the trace.
    pub const EXCEPTION_TYPE: &str = "oneuptime.exception.type";
    /// Exception message from the trace.
    pub const EXCEPTION_MESSAGE: &str = "oneuptime.exception.message";
    /// Database system from the trace.
    pub const DATABASE_SYSTEM: &str = "oneuptime.database.system";
    /// Database statement from the trace.
    pub const DATABASE_STATEMENT: &str = "oneuptime.database.statement";
    /// Database span duration in ms.
    pub const DATABASE_DURATION_MS: &str = "oneuptime.database.duration_ms";
    /// Time-based SQLi delay requested (when the app waited that long).
    pub const REQUESTED_DELAY_SECONDS: &str = "oneuptime.attack.requested_delay_seconds";
    /// The answer's body size.
    pub const RESPONSE_BODY_SIZE: &str = "http.response.body.size";
    /// The answer's Content-Type.
    pub const RESPONSE_CONTENT_TYPE: &str = "http.response.header.content-type";
}

/// The attack a request carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WebAttackKind {
    /// SQL injection.
    SqlInjection,
    /// Path traversal.
    PathTraversal,
    /// A Log4Shell JNDI lookup.
    Log4Shell,
    /// A request for a sensitive file or admin page.
    SensitiveFile,
}

impl WebAttackKind {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            WebAttackKind::SqlInjection => "sql-injection",
            WebAttackKind::PathTraversal => "path-traversal",
            WebAttackKind::Log4Shell => "log4shell",
            WebAttackKind::SensitiveFile => "sensitive-file",
        }
    }

    /// Parses a stored `web.attack.kind` value (`isWebAttackKind`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sql-injection" => Some(WebAttackKind::SqlInjection),
            "path-traversal" => Some(WebAttackKind::PathTraversal),
            "log4shell" => Some(WebAttackKind::Log4Shell),
            "sensitive-file" => Some(WebAttackKind::SensitiveFile),
            _ => None,
        }
    }

    /// `WEB_ATTACK_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            WebAttackKind::SqlInjection => "SQL injection attempt",
            WebAttackKind::PathTraversal => "Path traversal attempt",
            WebAttackKind::Log4Shell => "Log4Shell exploit attempt",
            WebAttackKind::SensitiveFile => "Request for a sensitive file",
        }
    }
}

/// `WEB_ATTACK_MARKERS`: matched lowercased, raw and URL-encoded.
pub const WEB_ATTACK_MARKERS: [(WebAttackKind, &[&str]); 3] = [
    (WebAttackKind::Log4Shell, &["${jndi:", "%24%7bjndi"]),
    (
        WebAttackKind::SqlInjection,
        &[
            "' or '1'='1",
            "' or 1=1",
            "%27%20or%201%3d1",
            "%27+or+1%3d1",
            "union select",
            "union all select",
            "union%20select",
            "union+select",
            "sleep(",
            "benchmark(",
            "information_schema",
        ],
    ),
    (
        WebAttackKind::PathTraversal,
        &["../../", "..%2f", "%2e%2e%2f", "/etc/passwd"],
    ),
];

fn is_hex_digit(byte: Option<u8>) -> bool {
    byte.is_some_and(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// Whether a JNDI lookup's name starts at `index` of a lowercased text, raw or percent-encoded.
fn is_lookup_name_start(lower: &str, index: usize) -> bool {
    let bytes = lower.as_bytes();
    let mut character = bytes.get(index).copied();

    if character == Some(b'%') {
        if !is_hex_digit(bytes.get(index + 1).copied())
            || !is_hex_digit(bytes.get(index + 2).copied())
        {
            return false;
        }

        character = lower
            .get(index + 1..index + 3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .map(|byte| byte.to_ascii_lowercase());
    }

    character
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'$' || c == b'\\')
}

fn find_log4shell_lookup(lower: &str, marker: &str) -> Option<(usize, usize)> {
    let mut search_from = 0;

    while let Some(offset) = lower.get(search_from..).and_then(|rest| rest.find(marker)) {
        let index = search_from + offset;
        let mut end = Some(index + marker.len());

        if !marker.ends_with(':') {
            end = end.and_then(|end| {
                if lower.as_bytes().get(end) == Some(&b':') {
                    Some(end + 1)
                } else if lower.get(end..).is_some_and(|rest| rest.starts_with("%3a")) {
                    Some(end + 3)
                } else {
                    None
                }
            });
        }

        if let Some(end) = end {
            if is_lookup_name_start(lower, end) {
                return Some((index, end));
            }
        }

        search_from = index + marker.len();
    }

    None
}

fn find_web_attack_marker(
    lower: &str,
    kind: WebAttackKind,
    markers: &[&str],
) -> Option<(usize, usize)> {
    let mut first: Option<(usize, usize)> = None;

    for marker in markers {
        let found = if kind == WebAttackKind::Log4Shell {
            find_log4shell_lookup(lower, marker)
        } else {
            lower
                .find(marker)
                .map(|index| (index, index + marker.len()))
        };

        if let Some(found) = found {
            if first.is_none_or(|first| found.0 < first.0) {
                first = Some(found);
            }
        }
    }

    first
}

/// `readWebAttackKind`: the attack a text carries.
pub fn read_web_attack_kind(text: &str) -> Option<WebAttackKind> {
    let lower = js_lower(text);

    WEB_ATTACK_MARKERS
        .iter()
        .find(|(kind, markers)| find_web_attack_marker(&lower, *kind, markers).is_some())
        .map(|(kind, _)| *kind)
}

/// `getSqlInjectionMarkers`: the raw SQL injection markers.
pub fn get_sql_injection_markers() -> Vec<String> {
    WEB_ATTACK_MARKERS[1]
        .1
        .iter()
        .filter(|marker| !marker.contains('%') && !marker.contains('+'))
        .map(|marker| marker.to_lowercase())
        .collect()
}

/// What a line says of a request (`AccessLogRequest`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AccessLogRequest {
    /// The client field's address.
    pub client_ip: String,
    /// What a scrub rule left in the client field.
    pub scrubbed_client: Option<ScrubbedAddress>,
    /// The X-Forwarded-For a JSON access log or a format recorded.
    pub forwarded_for: Option<String>,
    /// The Forwarded header a JSON access log recorded.
    pub forwarded: Option<String>,
    /// The client a web server worked out for itself.
    pub forwarded_client: Option<String>,
    /// Where that was read.
    pub forwarded_client_from: Option<String>,
    /// The X-Forwarded-For a combined line ends with.
    pub trailing_forwarded_for: Option<String>,
    /// For a request a line's attributes describe: the client as decided.
    pub client_reading: Option<ClientAddressReading>,
    /// The method.
    pub method: String,
    /// The request target.
    pub target: String,
    /// The status, 0 for none.
    pub status: i32,
    /// The user agent.
    pub user_agent: String,
    /// The answer's body size, when recorded.
    pub body_size: Option<f64>,
    /// The answer's Content-Type, empty when not recorded.
    pub content_type: String,
    /// Which site behind HAProxy was asked.
    pub haproxy: Option<HaproxyRoute>,
    /// Whether the client is the client field alone.
    pub is_client_field_only: bool,
}

fn read_client_field(value: &str) -> (String, Option<ScrubbedAddress>) {
    let mut client_ip = read_ip_address_only(value);

    if client_ip.is_empty() {
        client_ip = read_address_text(value);
    }

    if !client_ip.is_empty() {
        return (client_ip, None);
    }

    (String::new(), read_scrubbed_address(value))
}

const HTTP_METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "TRACE",
];

fn read_status(value: &str) -> i32 {
    if js_len(value) != 3 {
        return 0;
    }

    let status = js_string_to_number(value);

    if status.fract() == 0.0 && (100.0..=599.0).contains(&status) {
        status as i32
    } else {
        0
    }
}

/// Fields a combined line ends with before the request reads its X-Forwarded-For.
pub const COMBINED_FIELDS_WITH_FORWARDED_FOR: usize = 3;
const MAX_COMBINED_TRAILING_FIELDS: usize = 16;

fn read_quoted_field(text: &str, start: Option<usize>) -> Option<(String, usize)> {
    let start = start?;
    let bytes = text.as_bytes();

    if bytes.get(start) != Some(&b'"') {
        return None;
    }

    let mut index = start + 1;

    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some((text.get(start + 1..index)?.to_owned(), index)),
            _ => index += 1,
        }
    }

    None
}

fn is_digits_only(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `readCombinedLogTrailingFields`: the quoted fields that end a common or combined log line.
pub fn read_combined_log_trailing_fields(text: &str) -> Option<Vec<String>> {
    let bytes = text.as_bytes();
    let (_, request_end) = read_quoted_field(text, text.find('"'))?;
    let mut position = request_end + 1;

    if bytes.get(position) != Some(&b' ') {
        return None;
    }

    let status_end = position + 1 + text.get(position + 1..)?.find(' ')?;
    let status = text.get(position + 1..status_end)?;

    if status.len() != 3 || !is_digits_only(status) {
        return None;
    }

    let size_end = text
        .get(status_end + 1..)
        .and_then(|rest| rest.find(' '))
        .map_or(text.len(), |offset| status_end + 1 + offset);
    let size = text.get(status_end + 1..size_end)?;

    if size != "-" && !is_digits_only(size) {
        return None;
    }

    position = size_end;
    let end = js_trim_end(text).len();
    let mut fields = Vec::new();

    while position < end {
        if bytes.get(position) != Some(&b' ') || fields.len() >= MAX_COMBINED_TRAILING_FIELDS {
            return None;
        }

        let (value, field_end) = read_quoted_field(text, Some(position + 1))?;
        fields.push(value);
        position = field_end + 1;
    }

    Some(fields)
}

fn is_address_without_port(hop: &str) -> bool {
    if hop.starts_with('[') {
        return hop.ends_with(']') && !read_address_text(hop).is_empty();
    }

    if let Some(colon) = hop.find(':') {
        if !hop[colon + 1..].contains(':') {
            return false;
        }
    }

    !read_address_text(hop).is_empty()
}

/// `readTrailingForwardedFor`: a combined line's last field read as an X-Forwarded-For.
pub fn read_trailing_forwarded_for(field: &str) -> Option<String> {
    let value = js_trim(field);

    if value == "-" {
        return Some(String::new());
    }

    if value.is_empty() {
        return None;
    }

    let last = js_trim(value.rsplit(',').next().unwrap_or(""));

    if last.is_empty() {
        return None;
    }

    (is_address_without_port(last) || read_scrubbed_address(last).is_some())
        .then(|| value.to_owned())
}

/// `readCommonLogFormat`: an address first, the request line in the first quotes, the status
/// after them and the user agent in the last (or the one before an X-Forwarded-For).
pub fn read_common_log_format(text: &str, is_cut: bool) -> Option<AccessLogRequest> {
    let open_quote = text.find('"')?;
    let close_quote = open_quote + 1 + text[open_quote + 1..].find('"')?;
    let request_line = &text[open_quote + 1..close_quote];
    let first_space = request_line.find(' ')?;
    let method = &request_line[..first_space];

    if !HTTP_METHODS.contains(&method) {
        return None;
    }

    let last_space = request_line.rfind(' ').unwrap_or(first_space);
    let target = if last_space > first_space {
        &request_line[first_space + 1..last_space]
    } else {
        &request_line[first_space + 1..]
    };

    let haproxy_client = read_haproxy_log_client(text);
    let mut client = read_client_field(
        haproxy_client
            .as_deref()
            .unwrap_or_else(|| read_word(text, 0)),
    );

    if haproxy_client.is_none() && client.0.is_empty() && client.1.is_none() {
        if let Some(identity) = text.find(" - ") {
            if identity < open_quote {
                let before = &text[..identity];
                client =
                    read_client_field(&before[before.rfind(' ').map_or(0, |space| space + 1)..]);
            }
        }
    }

    let status_word = read_word(text, close_quote + 2);
    let status = read_status(status_word);
    let body_size = if status != 0 {
        read_body_size(read_word(text, close_quote + 2 + status_word.len() + 1))
    } else {
        None
    };

    let mut user_agent = String::new();

    if let Some(last_quote) = text.rfind('"') {
        if last_quote > close_quote {
            if let Some(agent_start) = text[..last_quote].rfind('"') {
                if agent_start > close_quote {
                    user_agent = text[agent_start + 1..last_quote].to_owned();
                }
            }
        }
    }

    let trailing_fields = if is_cut || haproxy_client.is_some() {
        None
    } else {
        read_combined_log_trailing_fields(text)
    };
    let trailing_forwarded_for = trailing_fields
        .as_ref()
        .filter(|fields| fields.len() == COMBINED_FIELDS_WITH_FORWARDED_FOR)
        .and_then(|fields| read_trailing_forwarded_for(&fields[2]));

    if let (Some(fields), Some(_)) = (&trailing_fields, &trailing_forwarded_for) {
        user_agent = fields[1].clone();
    }

    Some(AccessLogRequest {
        client_ip: client.0,
        scrubbed_client: client.1,
        method: method.to_owned(),
        target: target.to_owned(),
        status,
        user_agent,
        body_size,
        trailing_forwarded_for: trailing_forwarded_for.filter(|value| !value.is_empty()),
        is_client_field_only: haproxy_client.is_some(),
        ..AccessLogRequest::default()
    })
}

/// `readAccessLogByFormat`: a line in the project's own log format, read field by field.
pub fn read_access_log_by_format(text: &str, format: &AccessLogFormat) -> Option<AccessLogRequest> {
    let fields = read_access_log_fields(text, format)?;
    let value = |name: &str| -> String {
        match fields.iter().find(|(field, _)| field == name) {
            Some((_, written)) if written != "-" => written.clone(),
            _ => String::new(),
        }
    };

    let connection = value(&format.connection_variable);
    let client = read_client_field(&connection);
    let worked_out = if format.connection_variable == variables::REAL_CONNECTION {
        value(variables::CONNECTION)
    } else {
        String::new()
    };

    let mut method = String::new();
    let mut target = String::new();
    let request_line = value(variables::REQUEST);

    if !request_line.is_empty() {
        let first_space = request_line.find(' ');
        let candidate = first_space.map_or("", |space| &request_line[..space]);

        if HTTP_METHODS.contains(&candidate) {
            method = candidate.to_owned();
            let first_space = first_space.unwrap_or(0);
            let last_space = request_line.rfind(' ').unwrap_or(first_space);
            target = if last_space > first_space {
                request_line[first_space + 1..last_space].to_owned()
            } else {
                request_line[first_space + 1..].to_owned()
            };
        }
    } else {
        let candidate = value(variables::METHOD).to_uppercase();

        if HTTP_METHODS.contains(&candidate.as_str()) {
            method = candidate;
        }

        target = value(variables::TARGET);
    }

    let is_connection_read = !client.0.is_empty();
    let forwarded_for = if is_connection_read {
        value(variables::FORWARDED_FOR)
    } else {
        String::new()
    };
    let status = read_status(&value(variables::STATUS));
    let body_size = fields
        .iter()
        .find(|(field, _)| field == variables::BODY_SIZE)
        .and_then(|(_, written)| read_body_size(written));
    let has_worked_out = is_connection_read && !worked_out.is_empty() && worked_out != connection;

    Some(AccessLogRequest {
        client_ip: client.0,
        scrubbed_client: client.1,
        method,
        target,
        status,
        user_agent: value(variables::USER_AGENT),
        body_size,
        content_type: value(variables::CONTENT_TYPE),
        forwarded_for: (!forwarded_for.is_empty()).then_some(forwarded_for),
        forwarded_client: has_worked_out.then(|| worked_out.clone()),
        forwarded_client_from: has_worked_out.then(|| variables::CONNECTION.to_owned()),
        ..AccessLogRequest::default()
    })
}

/// `readHaproxyAccessLog`: HAProxy's own HTTP log line.
pub fn read_haproxy_access_log(text: &str) -> Option<AccessLogRequest> {
    let line = read_haproxy_log_line(text)?;
    let client = read_client_field(&line.client);

    Some(AccessLogRequest {
        client_ip: client.0,
        scrubbed_client: client.1,
        method: line.method,
        target: line.target,
        status: line.status,
        haproxy: Some(line.route),
        is_client_field_only: true,
        ..AccessLogRequest::default()
    })
}

fn read_haproxy_client_field_only(text: &str) -> Option<AccessLogRequest> {
    let client = read_client_field(&read_haproxy_log_client(text)?);

    Some(AccessLogRequest {
        client_ip: client.0,
        scrubbed_client: client.1,
        is_client_field_only: true,
        ..AccessLogRequest::default()
    })
}

/// The fields a JSON line names its client's address by, the most telling first.
pub const JSON_CLIENT_FIELDS: [&str; 31] = [
    "remote_addr",
    "client_ip",
    "clientIp",
    "remoteAddr",
    "remote_ip",
    "remoteIp",
    "client.address",
    "client.ip",
    "request.remote_ip",
    "client_addr",
    "clientAddr",
    "client_address",
    "clientAddress",
    "remote_address",
    "remoteAddress",
    "remote.address",
    "remote.ip",
    "source_ip",
    "sourceIp",
    "src_ip",
    "srcIp",
    "source.address",
    "source.ip",
    "downstream_remote_address",
    "ClientAddr",
    "ClientHost",
    "httpRequest.remoteIp",
    "client",
    "remote",
    "src",
    "ip",
];

/// The X-Forwarded-For header, as JSON access logs record it.
pub const JSON_FORWARDED_FOR_FIELDS: [&str; 12] = [
    "http_x_forwarded_for",
    "x_forwarded_for",
    "x-forwarded-for",
    "X-Forwarded-For",
    "xForwardedFor",
    "forwarded_for",
    "http.request.header.x-forwarded-for",
    "request.headers.X-Forwarded-For",
    "request.headers.x-forwarded-for",
    "headers.X-Forwarded-For",
    "headers.x-forwarded-for",
    "request_X-Forwarded-For",
];

/// The Forwarded header, as JSON access logs record it.
pub const JSON_FORWARDED_FIELDS: [&str; 7] = [
    "http_forwarded",
    "http.request.header.forwarded",
    "request.headers.Forwarded",
    "request.headers.forwarded",
    "headers.Forwarded",
    "headers.forwarded",
    "request_Forwarded",
];

/// Where a log line holds the addresses of its request: what an app records of it, as a span does,
/// and the fields a JSON access log names them by.
pub fn log_address_attributes() -> AddressAttributes {
    let recorded = span_address_attributes();
    let once = |names: Vec<&'static str>| {
        let mut kept: Vec<&'static str> = Vec::with_capacity(names.len());
        for name in names {
            if !kept.contains(&name) {
                kept.push(name);
            }
        }
        kept
    };
    let mut peer = [
        recorded.peer.as_slice(),
        &["source.address"],
        &JSON_CLIENT_FIELDS,
    ]
    .concat();
    peer.retain(|name| !recorded.forwarded_client.contains(name));
    AddressAttributes {
        peer: once(peer),
        forwarded_client: recorded.forwarded_client,
        forwarded_for: once(
            [
                recorded.forwarded_for.as_slice(),
                &JSON_FORWARDED_FOR_FIELDS,
            ]
            .concat(),
        ),
        forwarded: once([recorded.forwarded.as_slice(), &JSON_FORWARDED_FIELDS].concat()),
    }
}

const JSON_METHOD_FIELDS: [&str; 4] = [
    "method",
    "request_method",
    "http.request.method",
    "request.method",
];
const JSON_TARGET_FIELDS: [&str; 7] = [
    "request_uri",
    "uri",
    "url",
    "path",
    "url.original",
    "request.uri",
    "request",
];
const JSON_STATUS_FIELDS: [&str; 4] = [
    "status",
    "status_code",
    "http.response.status_code",
    "response.status",
];
const JSON_AGENT_FIELDS: [&str; 5] = [
    "http_user_agent",
    "user_agent",
    "userAgent",
    "user_agent.original",
    "request.headers.User-Agent",
];

/// The answer's body size, as JSON access logs record it.
pub const JSON_BODY_SIZE_FIELDS: [&str; 11] = [
    "body_bytes_sent",
    "size",
    "response_size",
    "resp_body_size",
    "responseSize",
    "response_bytes",
    "http.response.body.bytes",
    "http.response.body.size",
    "response.bytes",
    "DownstreamContentSize",
    "bytes_sent",
];

/// The answer's Content-Type, as JSON access logs record it.
pub const JSON_CONTENT_TYPE_FIELDS: [&str; 10] = [
    "sent_http_content_type",
    "resp_content_type",
    "response_content_type",
    "resp_headers.Content-Type",
    "resp_headers.content-type",
    "response.headers.Content-Type",
    "response.headers.content-type",
    "downstream_Content-Type",
    "http.response.mime_type",
    "http.response.header.content-type",
];

fn read_json_field(record: &JsObject, field: &str) -> Vec<String> {
    let value = match record.get(field) {
        Some(own) => Some(own),
        None => read_value(record, field),
    };

    match value {
        None | Some(JsValue::Null) | Some(JsValue::Object(_)) => Vec::new(),
        Some(JsValue::Array(items)) => items
            .iter()
            .filter(|item| !matches!(item, JsValue::Null) && !item.is_object_like())
            .map(js_to_string)
            .collect(),
        Some(scalar) => vec![js_to_string(scalar)],
    }
}

fn read_first_field(record: &JsObject, fields: &[&str]) -> String {
    fields
        .iter()
        .map(|field| {
            read_json_field(record, field)
                .first()
                .map(|value| js_trim(value).to_owned())
                .unwrap_or_default()
        })
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

fn read_header_field(record: &JsObject, fields: &[&str]) -> String {
    for field in fields {
        let values: Vec<String> = read_json_field(record, field)
            .iter()
            .map(|value| js_trim(value).to_owned())
            .filter(|value| !value.is_empty())
            .collect();

        if !values.is_empty() {
            return values.join(", ");
        }
    }

    String::new()
}

fn read_json_client(record: &JsObject) -> (String, Option<ScrubbedAddress>) {
    for field in JSON_CLIENT_FIELDS {
        for value in read_json_field(record, field) {
            let client = read_client_field(&value);

            if !client.0.is_empty() || client.1.is_some() {
                return client;
            }
        }
    }

    (String::new(), None)
}

fn read_json_object(text: &str) -> Option<JsObject> {
    if !text.starts_with('{') || js_len(text) > MAX_JSON_LINE_LENGTH {
        return None;
    }

    match parse_json(text) {
        Some(JsValue::Object(record)) => Some(record),
        _ => None,
    }
}

/// `readJsonAccessLog`: a JSON access log line (nginx, Caddy, Envoy, Traefik...).
pub fn read_json_access_log(text: &str) -> Option<AccessLogRequest> {
    let record = read_json_object(text)?;
    let mut target = read_first_field(&record, &JSON_TARGET_FIELDS);
    let mut method = read_first_field(&record, &JSON_METHOD_FIELDS).to_uppercase();

    if let Some(first_space) = target.find(' ') {
        if HTTP_METHODS.contains(&&target[..first_space]) {
            if method.is_empty() {
                method = target[..first_space].to_owned();
            }

            let last_space = target.rfind(' ').unwrap_or(first_space);
            target = if last_space > first_space {
                target[first_space + 1..last_space].to_owned()
            } else {
                target[first_space + 1..].to_owned()
            };
        }
    }

    if target.is_empty() {
        return None;
    }

    let forwarded_for = read_header_field(&record, &JSON_FORWARDED_FOR_FIELDS);
    let forwarded = read_header_field(&record, &JSON_FORWARDED_FIELDS);
    let client = read_json_client(&record);

    Some(AccessLogRequest {
        client_ip: client.0,
        scrubbed_client: client.1,
        forwarded_for: (!forwarded_for.is_empty()).then_some(forwarded_for),
        forwarded: (!forwarded.is_empty()).then_some(forwarded),
        method: if HTTP_METHODS.contains(&method.as_str()) {
            method
        } else {
            String::new()
        },
        target,
        status: read_status(&read_first_field(&record, &JSON_STATUS_FIELDS)),
        user_agent: read_first_field(&record, &JSON_AGENT_FIELDS),
        body_size: read_body_size(&read_first_field(&record, &JSON_BODY_SIZE_FIELDS)),
        content_type: read_content_type(&read_first_field(&record, &JSON_CONTENT_TYPE_FIELDS)),
        ..AccessLogRequest::default()
    })
}

fn read_json_line_client(text: &str) -> Option<(String, Option<ScrubbedAddress>)> {
    read_json_object(text).map(|record| read_json_client(&record))
}

/// The words a line names its client's address after, the most telling first.
pub const CLIENT_ADDRESS_LABELS: [&str; 23] = [
    "client_ip",
    "clientip",
    "client_addr",
    "client.address",
    "client.ip",
    "client",
    "remote_addr",
    "remoteaddr",
    "remote_ip",
    "remoteip",
    "remote_address",
    "remote.address",
    "remote",
    "source_ip",
    "sourceip",
    "src_ip",
    "srcip",
    "source.address",
    "source.ip",
    "source",
    "src",
    "from",
    "ip",
];

const MAX_LABEL_OCCURRENCES: usize = 64;
const MAX_ADDRESS_TOKEN_LENGTH: usize = 64;
const LABEL_SEPARATORS: &[u8] = b" :=\"'";
const ADDRESS_ENDS: &[u8] = b" \t\r\n,;)]\"'|&<>";
const SCRUBBED_ADDRESS_ENDS: &[u8] = b" \t\r\n,;)\"'|&<>";

fn is_label_character(byte: Option<u8>) -> bool {
    byte.is_some_and(|b| {
        b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'_' || b == b'.' || b == b'-'
    })
}

/// `readAddressToken`: an address as a token writes it, with a port or brackets.
pub fn read_address_token(token: &str) -> String {
    let mut address = token;

    if let Some(rest) = address.strip_prefix('[') {
        address = match rest.find(']') {
            Some(close) => &rest[..close],
            None => rest,
        };
    } else if let Some(colon) = address.find(':') {
        if !address[colon + 1..].contains(':') {
            address = &address[..colon];
        }
    }

    read_remote_ip_address_only(address.trim_end_matches('.'))
}

fn skip_label_separators(lower: &[u8], label_end: usize) -> usize {
    let mut index = label_end;

    while index < lower.len() && index - label_end < 4 && LABEL_SEPARATORS.contains(&lower[index]) {
        if lower.get(index..index + 2) == Some(b"::".as_slice()) {
            break;
        }

        index += 1;
    }

    index
}

fn read_address_after_label(lower: &str, label_end: usize) -> String {
    let bytes = lower.as_bytes();
    let index = skip_label_separators(bytes, label_end);

    if index == label_end {
        return String::new();
    }

    let mut end = index;

    if bytes.get(index) == Some(&b'[') {
        let window = &bytes[index..bytes.len().min(index + MAX_ADDRESS_TOKEN_LENGTH)];

        match window.iter().position(|byte| *byte == b']') {
            Some(close) => end = index + close + 1,
            None => return String::new(),
        }
    }

    while end < bytes.len() && !ADDRESS_ENDS.contains(&bytes[end]) {
        end += 1;

        if end - index > MAX_ADDRESS_TOKEN_LENGTH {
            return String::new();
        }
    }

    if end == index {
        return String::new();
    }

    lower
        .get(index..end)
        .map(read_address_token)
        .unwrap_or_default()
}

fn read_scrubbed_after_label(text: &str, lower: &str, label_end: usize) -> Option<ScrubbedAddress> {
    let index = skip_label_separators(lower.as_bytes(), label_end);

    if index == label_end {
        return None;
    }

    let bytes = text.as_bytes();
    let mut end = index;

    while end < bytes.len() && !SCRUBBED_ADDRESS_ENDS.contains(&bytes[end]) {
        end += 1;

        if end - index > MAX_SCRUBBED_ADDRESS_LENGTH {
            return None;
        }
    }

    let token = text.get(index..end)?;

    if token.is_empty() {
        return None;
    }

    read_scrubbed_address(token).or_else(|| token.strip_suffix(']').and_then(read_scrubbed_address))
}

/// `readClientAddressReading`: the client a line's own words name, or what a rule left.
pub fn read_client_address_reading(text: &str) -> (String, Option<ScrubbedAddress>) {
    let first_word = read_word(text, 0);
    let first_address = read_address_token(first_word);

    if !first_address.is_empty() {
        return (first_address, None);
    }

    let mut scrubbed = read_scrubbed_address(first_word);
    let lower = js_lower(text);
    let can_read_as_written = lower.len() == text.len() && js_len(&lower) == js_len(text);
    let bytes = lower.as_bytes();

    for label in CLIENT_ADDRESS_LABELS {
        let mut search_from = 0;
        let mut looked = 0;

        while looked < MAX_LABEL_OCCURRENCES {
            let Some(offset) = lower.get(search_from..).and_then(|rest| rest.find(label)) else {
                break;
            };
            let index = search_from + offset;

            if !is_label_character(
                index
                    .checked_sub(1)
                    .and_then(|before| bytes.get(before).copied()),
            ) {
                let address = read_address_after_label(&lower, index + label.len());

                if !address.is_empty() {
                    return (address, None);
                }

                if scrubbed.is_none() && can_read_as_written {
                    scrubbed = read_scrubbed_after_label(text, &lower, index + label.len());
                }
            }

            search_from = index + label.len();
            looked += 1;
        }
    }

    (String::new(), scrubbed)
}

/// `readClientAddress`.
pub fn read_client_address(text: &str) -> String {
    read_client_address_reading(text).0
}

struct LineClient {
    ip: String,
    scrubbed: Option<(ScrubbedAddress, ScrubbedAddressPlace)>,
    reading: Option<ClientAddressReading>,
}

fn read_access_log_client(
    access_log: &AccessLogRequest,
    proxies: Option<&TrustedProxies>,
) -> Option<ClientAddressReading> {
    let peer = if !access_log.client_ip.is_empty() {
        access_log.client_ip.clone()
    } else {
        access_log
            .scrubbed_client
            .as_ref()
            .map(|scrubbed| scrubbed.value.clone())
            .unwrap_or_default()
    };

    if peer.is_empty() {
        return None;
    }

    let trailing = access_log.trailing_forwarded_for.clone().filter(|_| {
        proxies.is_some_and(|proxies| proxies.reads_access_log_forwarded_for == Some(true))
            && !access_log.client_ip.is_empty()
            && is_trusted_proxy(&access_log.client_ip, proxies)
    });

    Some(resolve_client_address(
        &ClientAddressEvidence {
            peer,
            forwarded_client: access_log.forwarded_client.clone().unwrap_or_default(),
            forwarded_client_from: access_log.forwarded_client_from.clone().unwrap_or_default(),
            forwarded_for: access_log
                .forwarded_for
                .clone()
                .or(trailing)
                .unwrap_or_default(),
            forwarded: access_log.forwarded.clone().unwrap_or_default(),
        },
        proxies,
    ))
}

fn read_line_client(
    text: &str,
    access_log: Option<&AccessLogRequest>,
    from_attributes: &AccessLogRequest,
    proxies: Option<&TrustedProxies>,
) -> LineClient {
    let haproxy_only = if access_log.is_none() {
        read_haproxy_client_field_only(text)
    } else {
        None
    };
    let client_field = access_log.or(haproxy_only.as_ref());
    let access_reading = client_field.and_then(|field| read_access_log_client(field, proxies));
    let attributes_reading = from_attributes.client_reading.clone().unwrap_or_default();

    let with_claim =
        |reading: Option<ClientAddressReading>, is_named: bool| -> Option<ClientAddressReading> {
            if reading.as_ref().is_some_and(|r| r.claimed.is_some()) {
                return reading;
            }

            let claimant = access_reading
                .as_ref()
                .filter(|r| r.claimed.is_some())
                .or(Some(&attributes_reading).filter(|r| r.claimed.is_some()))?
                .clone();
            let base = reading.unwrap_or_else(|| ClientAddressReading {
                trust: if is_named {
                    None
                } else {
                    Some(ClientAddressTrust::Claimed)
                },
                ..ClientAddressReading::default()
            });

            Some(ClientAddressReading {
                claimed: claimant.claimed,
                claimed_from: claimant.claimed_from,
                ..base
            })
        };
    let with_claim_or_same =
        |reading: Option<ClientAddressReading>, is_named: bool| -> Option<ClientAddressReading> {
            let has_claimant = access_reading.as_ref().is_some_and(|r| r.claimed.is_some())
                || attributes_reading.claimed.is_some();

            if reading.as_ref().is_some_and(|r| r.claimed.is_some()) || !has_claimant {
                reading
            } else {
                with_claim(reading, is_named)
            }
        };
    let named = |ip: String, reading: Option<ClientAddressReading>| -> LineClient {
        let is_named = !ip.is_empty();

        LineClient {
            ip,
            scrubbed: None,
            reading: with_claim_or_same(reading, is_named),
        }
    };
    let hidden = |scrubbed: ScrubbedAddress,
                  place: ScrubbedAddressPlace,
                  reading: Option<ClientAddressReading>|
     -> LineClient {
        LineClient {
            ip: String::new(),
            scrubbed: Some((scrubbed, place)),
            reading: with_claim_or_same(reading, true),
        }
    };

    if let Some(reading) = access_reading.as_ref().filter(|r| !r.address.is_empty()) {
        return named(reading.address.clone(), Some(reading.clone()));
    }

    if !attributes_reading.address.is_empty() {
        return named(
            attributes_reading.address.clone(),
            Some(attributes_reading.clone()),
        );
    }

    if let Some(reading) = access_reading.as_ref() {
        if let Some(scrubbed) = &reading.scrubbed {
            return hidden(
                scrubbed.clone(),
                ScrubbedAddressPlace::LogBody,
                Some(reading.clone()),
            );
        }

        return named(String::new(), Some(reading.clone()));
    }

    let is_json_text = text.starts_with('{');
    let json_client = if is_json_text && access_log.is_none() {
        read_json_line_client(text)
    } else {
        None
    };
    let is_json_object = (access_log.is_some() && is_json_text) || json_client.is_some();

    if let Some((ip, _)) = json_client.as_ref().filter(|client| !client.0.is_empty()) {
        return named(ip.clone(), None);
    }

    let is_client_field_only =
        is_json_object || client_field.is_some_and(|field| field.is_client_field_only);
    let request_line_start = if access_log.is_some() && !is_json_text {
        text.find('"')
    } else {
        None
    };
    let labelled = if is_client_field_only {
        (String::new(), None)
    } else {
        read_client_address_reading(request_line_start.map_or(text, |start| &text[..start]))
    };

    if !labelled.0.is_empty() {
        return named(labelled.0, None);
    }

    if let Some(scrubbed) = &attributes_reading.scrubbed {
        return hidden(
            scrubbed.clone(),
            ScrubbedAddressPlace::LogAttributes,
            Some(attributes_reading.clone()),
        );
    }

    if let Some(scrubbed) = json_client.and_then(|client| client.1).or(labelled.1) {
        return hidden(scrubbed, ScrubbedAddressPlace::LogBody, None);
    }

    let reading = attributes_reading
        .trust
        .is_some()
        .then(|| attributes_reading.clone());

    named(String::new(), reading)
}

/// The keys a span's answer size is recorded under.
pub const RESPONSE_SIZE_KEYS: [&str; 3] = [
    "http.response.body.size",
    "http.response_content_length",
    "http.response_content_length_uncompressed",
];

/// The keys a span's answer Content-Type is recorded under.
pub const RESPONSE_CONTENT_TYPE_KEYS: [&str; 2] = [
    "http.response.header.content-type",
    "http.response.header.content_type",
];

/// `readRequestFromAttributes`: the request an application's line was written in.
pub fn read_request_from_attributes(
    attributes: &Map<String, Value>,
    proxies: Option<&TrustedProxies>,
) -> AccessLogRequest {
    let mut url = read_attribute(attributes, &["url.full", "http.url", "url.original"]);

    if url.is_empty() {
        url = read_attribute(attributes, &["url.path", "http.target"]);
    }

    let query = read_attribute(attributes, &["url.query"]);
    let client_reading = resolve_client_address(
        &read_client_address_evidence(attributes, &["source.address"]),
        proxies,
    );
    let target =
        if !url.is_empty() && !query.is_empty() && !url.contains('?') && !url.contains("://") {
            format!("{url}?{query}")
        } else {
            url
        };

    AccessLogRequest {
        client_ip: client_reading.address.clone(),
        scrubbed_client: client_reading.scrubbed.clone(),
        method: js_trim(&read_attribute(
            attributes,
            &["http.request.method", "http.method"],
        ))
        .to_uppercase(),
        target,
        status: read_status(&read_attribute(
            attributes,
            &["http.response.status_code", "http.status_code"],
        )),
        user_agent: read_attribute(attributes, &["user_agent.original", "http.user_agent"]),
        body_size: read_body_size(&read_attribute(attributes, &RESPONSE_SIZE_KEYS)),
        content_type: read_content_type(&read_attribute(attributes, &RESPONSE_CONTENT_TYPE_KEYS)),
        client_reading: Some(client_reading),
        ..AccessLogRequest::default()
    }
}

/// How far either side of an attack marker its payload is read, in JavaScript's characters.
pub const MAX_PAYLOAD_REACH: usize = 2000;

/// `endsPayload`, for one UTF-16 code unit; none past the text's end (JavaScript's `undefined`).
fn ends_payload(unit: Option<u16>) -> bool {
    matches!(
        unit,
        Some(0x20 | 0x09 | 0x0a | 0x0d | 0x22 | 0x3c | 0x3e | 0x60)
    )
}

/// `readAttackPayload`: the word that carries the attack.
///
/// Node finds the marker in the lowered text and reads the text itself at that place, up to
/// 2,000 of JavaScript's characters either side, so this counts in UTF-16 code units the same
/// way. Half of an astral character cut off at the limit, which JavaScript keeps, is U+FFFD.
pub fn read_attack_payload(text: &str, kind: WebAttackKind) -> String {
    let Some((_, markers)) = WEB_ATTACK_MARKERS
        .iter()
        .find(|(candidate, _)| *candidate == kind)
    else {
        return String::new();
    };
    let lower = js_lower(text);
    let Some((marker_start, marker_end)) = find_web_attack_marker(&lower, kind, markers) else {
        return String::new();
    };
    let marker_start = js_len(lower.get(..marker_start).unwrap_or(""));
    let marker_end = js_len(lower.get(..marker_end).unwrap_or(""));
    let units: Vec<u16> = text.encode_utf16().collect();
    let unit_at = |index: usize| units.get(index).copied();
    let mut start = marker_start;

    while start > 0 && marker_start - start < MAX_PAYLOAD_REACH && !ends_payload(unit_at(start - 1))
    {
        start -= 1;
    }

    let mut end = marker_end;

    while end < units.len() && end - marker_end < MAX_PAYLOAD_REACH && !ends_payload(unit_at(end)) {
        end += 1;
    }

    // `text.slice(start, end)`.
    let (from, to) = (start.min(units.len()), end.min(units.len()));
    let payload = if from < to {
        String::from_utf16_lossy(&units[from..to])
    } else {
        String::new()
    };

    if js_len(&payload) > 2
        && payload.starts_with('\'')
        && payload.ends_with('\'')
        && marker_start > start
    {
        return payload[1..payload.len() - 1].to_owned();
    }

    payload
}

const JSON_MESSAGE_FIELDS: [&str; 5] = ["message", "msg", "error.message", "err.message", "error"];

fn read_payload(text: &str, kind: WebAttackKind) -> String {
    if let Some(record) = read_json_object(text) {
        for field in JSON_MESSAGE_FIELDS {
            let value = read_string(&record, field);
            let payload = if value.is_empty() {
                String::new()
            } else {
                read_attack_payload(&value, kind)
            };

            if !payload.is_empty() {
                return payload;
            }
        }
    }

    read_attack_payload(text, kind)
}

fn holds_attack_marker(value: &str) -> bool {
    !value.is_empty() && read_web_attack_kind(value).is_some()
}

fn is_url_like(value: &str) -> bool {
    value.starts_with('/') || value.starts_with("http://") || value.starts_with("https://")
}

/// The longest target a message names.
pub const MAX_MESSAGE_TARGET_LENGTH: usize = 400;

/// `buildWebAttackMessage`: "SQL injection attempt: GET /item?id=... → 200 · payload".
pub fn build_web_attack_message(
    kind: WebAttackKind,
    method: &str,
    target: &str,
    status_code: i32,
    payload: &str,
    is_served: bool,
) -> String {
    let target = cut_text(js_trim(target), MAX_MESSAGE_TARGET_LENGTH);
    let method = js_trim(method).to_uppercase();
    let request = [method.as_str(), target.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let label = if is_served && kind == WebAttackKind::SensitiveFile {
        SENSITIVE_FILE_SERVED_LABEL
    } else {
        kind.label()
    };
    let mut message = if request.is_empty() {
        label.to_owned()
    } else {
        format!("{label}: {request}")
    };

    if status_code != 0 {
        message = format!("{message} → {status_code}");
    }

    let payload = js_trim(payload);

    if !payload.is_empty() && !holds_attack_marker(&target) {
        message = format!(
            "{message} · {}",
            cut_text(payload, MAX_MESSAGE_TARGET_LENGTH)
        );
    }

    message
}

/// `severityForWebAttack`: how far the request got.
pub fn severity_for_web_attack(
    kind: WebAttackKind,
    outcome: Option<SecurityEventRequestOutcome>,
) -> OcsfSeverity {
    if outcome == Some(SecurityEventRequestOutcome::ReachedDatabase) {
        return OcsfSeverity::Critical;
    }

    if kind == WebAttackKind::Log4Shell {
        return OcsfSeverity::High;
    }

    match outcome {
        Some(SecurityEventRequestOutcome::Rejected) => OcsfSeverity::Low,
        Some(SecurityEventRequestOutcome::Errored) => OcsfSeverity::High,
        _ => OcsfSeverity::Medium,
    }
}

/// `severityForSensitiveFile`.
pub fn severity_for_sensitive_file(answer: SensitiveFileAnswer) -> OcsfSeverity {
    match answer {
        SensitiveFileAnswer::File => OcsfSeverity::Critical,
        SensitiveFileAnswer::Unconfirmed => OcsfSeverity::Medium,
        _ => OcsfSeverity::Low,
    }
}

/// `outcomeForSensitiveFile`: the site's own page and nothing are a refusal.
pub fn outcome_for_sensitive_file(
    answer: SensitiveFileAnswer,
    outcome: Option<SecurityEventRequestOutcome>,
) -> Option<SecurityEventRequestOutcome> {
    if answer == SensitiveFileAnswer::OwnPage || answer == SensitiveFileAnswer::Empty {
        return Some(SecurityEventRequestOutcome::Rejected);
    }

    outcome
}

fn read_line_response(
    access_log: Option<&AccessLogRequest>,
    from_attributes: &AccessLogRequest,
) -> (Option<f64>, String) {
    let body_size = access_log
        .and_then(|log| log.body_size)
        .or(from_attributes.body_size);
    let content_type = access_log
        .map(|log| log.content_type.clone())
        .filter(|content_type| !content_type.is_empty())
        .unwrap_or_else(|| from_attributes.content_type.clone());

    (body_size, content_type)
}

/// `markSensitiveFileRequest`: the path, the answer, and what the answer carried.
pub fn mark_sensitive_file_request(
    attributes: &mut Map<String, Value>,
    sensitive: &SensitiveFileRequest,
    body_size: Option<f64>,
    content_type: &str,
) {
    attributes.insert(
        WEB_SENSITIVE_FILE_PATH_ATTRIBUTE.to_owned(),
        Value::String(sensitive.path.to_owned()),
    );
    attributes.insert(
        WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE.to_owned(),
        Value::String(sensitive.answer.as_str().to_owned()),
    );

    if sensitive.answer == SensitiveFileAnswer::Refused {
        return;
    }

    if let Some(body_size) = body_size {
        attributes.insert(
            request_attributes::RESPONSE_BODY_SIZE.to_owned(),
            Value::String(js_number_to_string(body_size)),
        );
    }

    if !content_type.is_empty() {
        attributes.insert(
            request_attributes::RESPONSE_CONTENT_TYPE.to_owned(),
            Value::String(content_type.to_owned()),
        );
    }
}

/// `WebAttackLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let body = js_trim(&line.body);

    if body.is_empty() {
        return Vec::new();
    }

    let text = js_prefix(body, MAX_TEXT_LINE_LENGTH);
    let attack_kind = read_web_attack_kind(text);
    let lower = js_lower(text);

    if attack_kind.is_none()
        && !SENSITIVE_FILE_PROBE_WORDS
            .iter()
            .any(|word| lower.contains(word))
    {
        return Vec::new();
    }

    let is_cut = text.len() < body.len();
    let proxies = line.trusted_proxies.as_ref();
    let format = proxies.and_then(|proxies| proxies.access_log_format.as_ref());
    let access_log = read_json_access_log(text)
        .or_else(|| {
            format
                .filter(|_| !is_cut)
                .and_then(|format| read_access_log_by_format(text, format))
        })
        .or_else(|| {
            if is_cut {
                None
            } else {
                read_haproxy_access_log(text)
            }
        })
        .or_else(|| read_common_log_format(text, is_cut));
    let from_attributes = read_request_from_attributes(&line.attributes, proxies);
    let (body_size, content_type) = read_line_response(access_log.as_ref(), &from_attributes);
    let access_target = access_log
        .as_ref()
        .map(|log| log.target.clone())
        .unwrap_or_default();
    let access_status = access_log.as_ref().map_or(0, |log| log.status);
    let sensitive = if attack_kind.is_some() {
        None
    } else {
        read_sensitive_file_request(
            if access_target.is_empty() {
                &from_attributes.target
            } else {
                &access_target
            },
            if access_status != 0 {
                access_status
            } else {
                from_attributes.status
            },
            &content_type,
            body_size,
        )
    };

    if attack_kind.is_none() && sensitive.is_none() {
        return Vec::new();
    }

    let kind = attack_kind.unwrap_or(WebAttackKind::SensitiveFile);
    let payload = attack_kind
        .map(|kind| read_payload(text, kind))
        .unwrap_or_default();
    let target = match &access_log {
        Some(log) => log.target.clone(),
        None if sensitive.is_some() || holds_attack_marker(&from_attributes.target) => {
            from_attributes.target.clone()
        }
        None if !payload.is_empty() => payload.clone(),
        None => text.to_owned(),
    };
    let url = [access_target.as_str(), from_attributes.target.as_str()]
        .into_iter()
        .find(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if is_url_like(&target) {
                target.clone()
            } else {
                String::new()
            }
        });
    let method = access_log
        .as_ref()
        .map(|log| log.method.clone())
        .filter(|method| !method.is_empty())
        .unwrap_or_else(|| from_attributes.method.clone());
    let status_code = if access_status != 0 {
        access_status
    } else {
        from_attributes.status
    };
    let user_agent = access_log
        .as_ref()
        .map(|log| log.user_agent.clone())
        .filter(|agent| !agent.is_empty())
        .unwrap_or_else(|| from_attributes.user_agent.clone());
    let client = read_line_client(text, access_log.as_ref(), &from_attributes, proxies);
    let outcome = request_outcome_from_status_code(status_code);

    let mut attributes = Map::new();
    attributes.insert(
        WEB_ATTACK_KIND_ATTRIBUTE.to_owned(),
        Value::String(kind.as_str().to_owned()),
    );

    if let Some(sensitive) = &sensitive {
        mark_sensitive_file_request(&mut attributes, sensitive, body_size, &content_type);
    }

    if let Some((scrubbed, place)) = &client.scrubbed {
        mark_address_scrubbed(
            &mut attributes,
            ScrubbedAddressRole::Principal,
            scrubbed,
            *place,
        );
    }

    if let Some(reading) = &client.reading {
        mark_client_address_trust(&mut attributes, reading);
    }

    if !payload.is_empty() && !holds_attack_marker(if url.is_empty() { &target } else { &url }) {
        attributes.insert(
            WEB_ATTACK_PAYLOAD_ATTRIBUTE.to_owned(),
            Value::String(cut_text(&payload, 1000)),
        );
    }

    if !method.is_empty() {
        attributes.insert(
            request_attributes::METHOD.to_owned(),
            Value::String(method.clone()),
        );
    }

    if is_url_like(&url) {
        attributes.insert(
            request_attributes::URL.to_owned(),
            Value::String(cut_text(&url, 2000)),
        );
    }

    if status_code != 0 {
        attributes.insert(
            request_attributes::STATUS_CODE.to_owned(),
            Value::String(status_code.to_string()),
        );
    }

    if !user_agent.is_empty() {
        attributes.insert(
            request_attributes::USER_AGENT.to_owned(),
            Value::String(cut_text(&user_agent, 1000)),
        );
    }

    if let Some(route) = access_log.as_ref().and_then(|log| log.haproxy.as_ref()) {
        attributes.insert(
            HAPROXY_FRONTEND_ATTRIBUTE.to_owned(),
            Value::String(route.frontend.clone()),
        );
        attributes.insert(
            HAPROXY_BACKEND_ATTRIBUTE.to_owned(),
            Value::String(route.backend.clone()),
        );
        attributes.insert(
            HAPROXY_SERVER_ATTRIBUTE.to_owned(),
            Value::String(route.server.clone()),
        );
    }

    let status_name = match status_code {
        0 => "",
        400.. => "Failure",
        _ => "Success",
    };

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::WebAttack,
        WEB_HTTP_ACTIVITY_CLASS_UID,
        match &sensitive {
            Some(sensitive) => severity_for_sensitive_file(sensitive.answer),
            None => severity_for_web_attack(kind, outcome),
        },
    );
    input.activity_name = method.clone();
    input.status_name = status_name.to_owned();
    input.message = build_web_attack_message(
        kind,
        &method,
        if url.is_empty() { &target } else { &url },
        status_code,
        &payload,
        sensitive.is_some_and(|sensitive| sensitive.answer == SensitiveFileAnswer::File),
    );
    input.principal_ip = client.ip;
    input.target_resource = cut_text(&target, 2000);
    input.attributes = attributes;

    let mut event = build_log_security_event(input);
    let request_outcome = match &sensitive {
        Some(sensitive) => outcome_for_sensitive_file(sensitive.answer, outcome),
        None => outcome,
    };

    if let Some(request_outcome) = request_outcome {
        event.request_outcome = Some(request_outcome.as_str().to_owned());
    }

    vec![event]
}
