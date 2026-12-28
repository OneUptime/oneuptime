//! The way every uptime tool's web check becomes a monitor
//! (`ToolImportMonitorMapping`), and the rules of `ToolImportMonitorRules`
//! the monitor builder does not hold itself: the status codes a tool counts as
//! up, the headers and the body a check sends, and the form fields a tool
//! keeps as names and values.
//!
//! UptimeRobot, Pingdom, Better Stack, StatusCake and Uptime Kuma all have a
//! check that loads a web address and looks at the answer. Each adapter reads
//! its tool's fields into an [`HttpCheckInput`], and [`to_http_monitor`]
//! decides the rest the same way for all of them:
//!
//! - A plain GET (or HEAD) with no headers and no body is a Website monitor;
//!   anything more - another method, headers, a body, or an answer read as
//!   JSON - is an API monitor, which sends them.
//! - Headers that may hold a secret are left out and named. A body is sent as
//!   JSON when it is JSON, and otherwise as the tool sends it, as text byte
//!   for byte (#10787): XML, form fields, plain text. A form the tool sends
//!   under a form's Content-Type is sent under it too, so it stays a form.
//! - Passwords are never copied: a check that signs in says so.
//! - The interval and timeout OneUptime cannot match exactly are said.
//!
//! Each tool spells the same few ideas its own way (the status codes that
//! count as up: "2xx", "200-299", [200, 201]), and these read every spelling
//! into one shape, so every adapter makes the same decisions. Text is read as
//! JavaScript reads it - its white space, its `JSON.parse` and
//! `JSON.stringify` - so each decision is the one Node made. Pure.

use super::json_text::{self, in_key_order};
use super::monitors::{
    merge_status_code_ranges, to_monitoring_interval, HIGHEST_STATUS_CODE, LOWEST_STATUS_CODE,
    TOOL_IMPORT_MAX_TIMEOUT_SECONDS,
};
use super::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, ImportedStatusCodeRange, NoteCode,
    NoteValue, ToolImportNote, TOOL_IMPORT_MAX_NAME_LENGTH,
};
use ou_config::js::{is_whitespace, trim, utf16_len};
use ou_monitor::json::js_number_text;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// The status codes that count as up.
// ---------------------------------------------------------------------------

/// `readStatusCodeRanges`: the status codes a tool counts as up, as merged,
/// sorted ranges - "2xx", "200-299", "201" and 418 all read. Anything else (a
/// code outside 100 to 599, a range back to front, a word) is ignored. None at
/// all means the tool named nothing readable, and the caller keeps
/// OneUptime's default.
pub fn read_status_code_ranges(values: &[Value]) -> Vec<ImportedStatusCodeRange> {
    let ranges: Vec<ImportedStatusCodeRange> =
        values.iter().filter_map(read_status_code_range).collect();
    merge_status_code_ranges(&ranges)
}

fn read_status_code_range(value: &Value) -> Option<ImportedStatusCodeRange> {
    match value {
        Value::Number(number) => {
            let code = status_code_of(number.as_f64()?)?;
            Some(ImportedStatusCodeRange {
                from: code,
                to: code,
            })
        }
        Value::String(text) => read_status_code_text(trim(text)),
        _ => None,
    }
}

/// `isStatusCode`: a whole number from 100 to 599.
fn status_code_of(value: f64) -> Option<i64> {
    #[allow(clippy::cast_precision_loss)]
    let (lowest, highest) = (LOWEST_STATUS_CODE as f64, HIGHEST_STATUS_CODE as f64);
    // A fraction - or no number at all - is no status code.
    if value.fract() != 0.0 || value < lowest || value > highest {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let code = value as i64;
    Some(code)
}

/// Exactly three digits (`\d{3}`).
fn is_three_digits(text: &str) -> bool {
    text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A class (`^([1-5])xx$`, in any case), a range (`^(\d{3})\s*-\s*(\d{3})$`)
/// or a code (`^\d{3}$`), already trimmed.
fn read_status_code_text(text: &str) -> Option<ImportedStatusCodeRange> {
    if let [class @ b'1'..=b'5', second, third] = text.as_bytes() {
        if second.eq_ignore_ascii_case(&b'x') && third.eq_ignore_ascii_case(&b'x') {
            let hundred = i64::from(class - b'0') * 100;
            return Some(ImportedStatusCodeRange {
                from: hundred,
                to: hundred + 99,
            });
        }
    }
    if let Some((from, to)) = text.split_once('-') {
        let from = from.trim_end_matches(is_whitespace);
        let to = to.trim_start_matches(is_whitespace);
        if is_three_digits(from) && is_three_digits(to) {
            let from = status_code_of(from.parse::<f64>().ok()?)?;
            let to = status_code_of(to.parse::<f64>().ok()?)?;
            return (from <= to).then_some(ImportedStatusCodeRange { from, to });
        }
    }
    if is_three_digits(text) {
        let code = status_code_of(text.parse::<f64>().ok()?)?;
        return Some(ImportedStatusCodeRange {
            from: code,
            to: code,
        });
    }
    None
}

/// `invertStatusCodeRanges`: the codes left over when `alerting` - the codes
/// a tool raises an alert on, as StatusCake lists them - are taken out of
/// every code there is: the codes that count as up.
pub fn invert_status_code_ranges(
    alerting: &[ImportedStatusCodeRange],
) -> Vec<ImportedStatusCodeRange> {
    let mut up = Vec::new();
    let mut next = LOWEST_STATUS_CODE;
    for range in merge_status_code_ranges(alerting) {
        if range.from > next {
            up.push(ImportedStatusCodeRange {
                from: next,
                to: range.from.saturating_sub(1),
            });
        }
        next = next.max(range.to.saturating_add(1));
    }
    if next <= HIGHEST_STATUS_CODE {
        up.push(ImportedStatusCodeRange {
            from: next,
            to: HIGHEST_STATUS_CODE,
        });
    }
    up
}

// ---------------------------------------------------------------------------
// The headers and the body a check sends.
// ---------------------------------------------------------------------------

/// Headers that may carry a secret, by their whole name (`SECRET_HEADER_NAMES`).
const SECRET_HEADER_NAMES: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];

/// Words in a header's name that say it may carry a secret (`SECRET_HEADER_WORDS`).
const SECRET_HEADER_WORDS: [&str; 9] = [
    "token",
    "secret",
    "password",
    "passwd",
    "key",
    "auth",
    "session",
    "signature",
    "credential",
];

/// `isSecretHeader`: whether a header may carry a secret - a token, a
/// password, a session. Such a header is not copied onto the monitor, where
/// every member who may read monitors would see it; the preview names it, so
/// the person can add it with a monitor secret.
pub fn is_secret_header(name: &str) -> bool {
    let lower = trim(name).to_lowercase();
    SECRET_HEADER_NAMES.contains(&lower.as_str())
        || SECRET_HEADER_WORDS.iter().any(|word| lower.contains(word))
}

/// Names that are an object's own machinery rather than a header or a field
/// (`OBJECT_KEYS`): never written as a key, so a list read from a file can
/// never reach an object's prototype.
pub const OBJECT_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// The longest header name kept.
const MAX_HEADER_NAME_LENGTH: usize = 128;

/// The longest header value kept, in UTF-16 code units as JavaScript counts.
const MAX_HEADER_VALUE_LENGTH: usize = 4096;

/// A header name (`HEADER_NAME`): letters, digits and the punctuation RFC
/// 9110 allows, 1 to 128 of them.
fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_HEADER_NAME_LENGTH
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&byte))
}

/// `hasControlCharacter`: a line break or another control character, which
/// no header holds. A tab is the one a header value may hold.
fn has_control_character(value: &str) -> bool {
    value
        .chars()
        .any(|c| (c < ' ' && c != '\t') || c == '\u{7f}')
}

/// A header a check sends, as the tool spells it (`HttpCheckHeader`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HttpCheckHeader {
    /// Its name.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// The headers a tool keeps as a JSON object in a string, in the object's
/// order. Text that is not JSON, or JSON that is not an object, holds none.
pub fn headers_of_json(text: &str) -> Vec<HttpCheckHeader> {
    json_text::object_entries(text)
        .into_iter()
        .map(|(name, value)| HttpCheckHeader { name, value })
        .collect()
}

/// A tool's request headers, as the monitor will send them
/// (`ToolImportHeaderSplit`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderSplit {
    /// The headers the monitor sends.
    pub kept: BTreeMap<String, String>,
    /// The names of the headers left out because they may hold a secret, each
    /// once, in the tool's order.
    pub left_out: Vec<String>,
}

/// `splitRequestHeaders`: a tool's request headers, as the monitor will send
/// them - each a valid name with a one-line value (both trimmed), the ones
/// that may hold a secret left out and named.
pub fn split_request_headers(headers: &[HttpCheckHeader]) -> HeaderSplit {
    let mut split = HeaderSplit::default();
    for header in headers {
        let name = trim(&header.name);
        let value = trim(&header.value);
        if !is_header_name(name)
            || OBJECT_KEYS.contains(&name.to_lowercase().as_str())
            || utf16_len(value) > MAX_HEADER_VALUE_LENGTH
            || has_control_character(value)
        {
            continue;
        }
        if is_secret_header(name) {
            let name = name.to_string();
            if !split.left_out.contains(&name) {
                split.left_out.push(name);
            }
            continue;
        }
        split.kept.insert(name.to_string(), value.to_string());
    }
    split
}

/// `readJsonBody`: a request body as an API monitor sends it as JSON - any
/// JSON value, an object, an array or a single value (#9737) - written back
/// compactly as `JSON.stringify(JSON.parse(text))` writes it: an object's keys
/// in their order (a key given twice in its first place, with its last
/// value), numbers as JavaScript writes them. None for anything else - a
/// form's fields, plain text, XML - which an API monitor sends as text, byte
/// for byte (#10787, [`read_request_body`]).
///
/// Only a body the monitor's own check reads as JSON is JSON here, so a body
/// called JSON is always one its monitor can be made with: one JavaScript
/// reads but that check does not (a lone surrogate, arrays nested past 127, a
/// number past the largest) is sent as text, as written.
pub fn read_json_body(text: &str) -> Option<String> {
    if trim(text).is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(text).ok()?;
    json_text::parse(text).map(|node| json_text::stringify(&node))
}

/// The Content-Type a tool sends a form's fields under (`FORM_BODY_CONTENT_TYPE`),
/// a body that is not JSON (#10787).
pub const FORM_BODY_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

/// The Content-Type a tool sends XML under (`XML_BODY_CONTENT_TYPE`).
pub const XML_BODY_CONTENT_TYPE: &str = "text/xml; charset=utf-8";

/// A request body as the API monitor sends what the tool sends
/// (`ToolImportRequestBody`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestBody {
    /// The body.
    pub body: String,
    /// True for text, sent byte for byte; JSON is the step's default, and
    /// goes unsaid.
    pub is_text: bool,
}

/// `readRequestBody`: the body a tool's check sends, as an API monitor sends
/// it (#10787) - JSON when it is JSON, unless the tool sends it as written
/// whatever it holds (`is_sent_as_written`: Uptime Kuma's form and XML
/// bodies), and otherwise the text as the tool has it, byte for byte, so XML,
/// form fields and plain text arrive as the tool sent them. None for no body:
/// none, or nothing but space.
pub fn read_request_body(text: Option<&str>, is_sent_as_written: bool) -> Option<RequestBody> {
    let text = text.filter(|text| !trim(text).is_empty())?;
    let json = if is_sent_as_written {
        None
    } else {
        read_json_body(text)
    };
    Some(match json {
        Some(body) => RequestBody {
            body,
            is_text: false,
        },
        None => RequestBody {
            body: text.to_string(),
            is_text: true,
        },
    })
}

/// `namesContentType`: whether headers name a Content-Type, in any case.
pub fn names_content_type(headers: &BTreeMap<String, String>) -> bool {
    headers
        .keys()
        .any(|name| trim(name).to_lowercase() == "content-type")
}

/// One field of a form (`writeFormFields`' `add`): a name that is text, and
/// its value as a form writes it - none for a value no form field holds.
fn form_field(name: Option<&Value>, value: Option<&Value>) -> Option<(String, String)> {
    let Some(Value::String(name)) = name else {
        return None;
    };
    if name.is_empty() {
        return None;
    }
    let value = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => js_number_text(number.as_f64()?),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(_) => return None,
    };
    Some((name.clone(), value))
}

/// `writeFormFields`: form fields a tool holds as names and values - an
/// object, or a list of `{ key | name, value }` - written as a form sends
/// them: `a=1&b=2`. None when a value is not text, a number or a boolean,
/// which no form field is.
///
/// An object's fields come in the order JavaScript lists its keys, of the
/// keys as the object holds them.
pub fn write_form_fields(fields: &Value) -> Option<String> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    match fields {
        Value::Array(items) => {
            for item in items {
                let record: Option<&Map<String, Value>> = item.as_object();
                let name = record.and_then(|record| match record.get("key") {
                    None | Some(Value::Null) => record.get("name"),
                    key => key,
                });
                let value = record.and_then(|record| record.get("value"));
                pairs.push(form_field(name, value)?);
            }
        }
        Value::Object(record) => {
            for (name, value) in in_key_order(record.iter().map(|entry| (entry.0.as_str(), entry)))
            {
                if OBJECT_KEYS.contains(&name.as_str()) {
                    return None;
                }
                pairs.push(form_field(Some(&Value::String(name.clone())), Some(value))?);
            }
        }
        _ => return None,
    }
    if pairs.is_empty() {
        return None;
    }
    Some(
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish(),
    )
}

// ---------------------------------------------------------------------------
// What a check becomes.
// ---------------------------------------------------------------------------

/// The methods a check may send, as OneUptime names them (`KNOWN_METHODS`).
const KNOWN_METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

/// `readHttpMethod`: the tool's method, in any case; GET for none, or for one
/// OneUptime does not send.
pub fn read_http_method(value: Option<&str>) -> &'static str {
    let upper = value
        .map(|value| trim(value).to_uppercase())
        .unwrap_or_default();
    KNOWN_METHODS
        .into_iter()
        .find(|method| *method == upper)
        .unwrap_or("GET")
}

/// What an adapter reads of its tool's web check (`HttpCheckInput`), for
/// [`to_http_monitor`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HttpCheckInput {
    /// The tool's id of the check.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// Its description, when it has one.
    pub description: Option<String>,
    /// The tool's word for its type.
    pub source_type: String,
    /// The address it loads.
    pub url: String,
    /// The tool's method, in any case; none: GET.
    pub method: Option<String>,
    /// The headers it sends.
    pub headers: Vec<HttpCheckHeader>,
    /// The body it sends.
    pub body: Option<String>,
    /// The tool sends the body as written, whatever it holds, never as JSON
    /// (Uptime Kuma's form and XML bodies): it is kept as text, byte for byte.
    pub is_body_sent_as_written: bool,
    /// The Content-Type the tool sends the body under when the check's own
    /// headers name none - a form's, XML's: the monitor names it too, so a
    /// form stays a form.
    pub body_content_type: Option<String>,
    /// Whether it follows redirects.
    pub follow_redirects: Option<bool>,
    /// How long it waits for an answer.
    pub timeout_seconds: Option<f64>,
    /// How often it runs.
    pub interval_seconds: Option<f64>,
    /// The status codes that count as up; none: OneUptime's default.
    pub accepted_status_codes: Vec<ImportedStatusCodeRange>,
    /// A keyword the page must, or must not, contain.
    pub keyword: Option<ImportedKeyword>,
    /// The check signs in with a user name and password (never copied).
    pub signs_in: bool,
    /// The check reads the answer as JSON (an API check with assertions, a
    /// JSON query): an API monitor, whatever its method, so the criteria that
    /// replace its assertions read the same JSON.
    pub reads_json: bool,
    /// True when it is paused in the tool.
    pub is_paused: bool,
    /// Notes the adapter adds about its tool's own settings.
    pub notes: Vec<ToolImportNote>,
}

/// `toHttpMonitor`: the Website or API monitor of a web check, with what it
/// sends, the status codes and keyword it looks for, and the notes of what it
/// cannot keep.
pub fn to_http_monitor(input: HttpCheckInput) -> ImportedMonitor {
    let mut notes = input.notes;
    let method = read_http_method(input.method.as_deref());
    let mut headers = split_request_headers(&input.headers);
    for name in &headers.left_out {
        notes.push(note_with(
            NoteCode::MonitorHeaderLeftOut,
            [("header", NoteValue::from(name))],
        ));
    }
    if input.signs_in {
        notes.push(note(NoteCode::MonitorSignInLeftOut));
    }
    // The body, as the API monitor sends what the tool sends: JSON when it
    // is, the tool's text byte for byte when it is not. A GET or a HEAD sends
    // none.
    let is_load = method == "GET" || method == "HEAD";
    let body = if is_load {
        None
    } else {
        read_request_body(input.body.as_deref(), input.is_body_sent_as_written)
    };
    let content_type = input.body_content_type.filter(|content_type| {
        body.is_some() && !content_type.is_empty() && !names_content_type(&headers.kept)
    });
    if let Some(content_type) = content_type {
        headers
            .kept
            .insert("Content-Type".to_string(), content_type);
    }
    let has_headers = !headers.kept.is_empty();
    let is_plain_load = is_load && !has_headers && body.is_none();
    notes.extend(interval_notes(input.interval_seconds));
    notes.extend(timeout_notes(input.timeout_seconds));
    if input.is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    let monitor_type = if is_plain_load && !input.reads_json {
        "Website"
    } else {
        "API"
    };
    let mut monitor = ImportedMonitor {
        source_id: input.source_id,
        name: input.name,
        description: input
            .description
            .filter(|description| !description.is_empty()),
        source_type: input.source_type,
        monitor_type: Some(monitor_type.to_string()),
        destination: Some(input.url),
        http_method: Some(method.to_string()),
        follow_redirects: input.follow_redirects,
        timeout_seconds: input.timeout_seconds,
        interval_seconds: input.interval_seconds,
        is_paused: input.is_paused,
        notes,
        ..ImportedMonitor::default()
    };
    if !is_plain_load {
        if has_headers {
            monitor.request_headers = Some(headers.kept);
        }
        if let Some(body) = body {
            monitor.request_body_format = body.is_text.then(|| "text".to_string());
            monitor.request_body = Some(body.body);
        }
    }
    if !input.accepted_status_codes.is_empty() {
        monitor.accepted_status_codes = Some(input.accepted_status_codes);
    }
    if let Some(keyword) = input.keyword.filter(|keyword| !keyword.value.is_empty()) {
        monitor.keyword = Some(keyword);
        // A keyword needs the page itself: HEAD brings no body to look in.
        if monitor.http_method.as_deref() == Some("HEAD") {
            monitor.http_method = Some("GET".to_string());
        }
    }
    monitor
}

/// What an adapter knows of a web check whose tool also warns before its
/// certificate expires (`toCertificateMonitor`'s data).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CertificateCheckInput {
    /// The tool's id of the web check.
    pub source_id: String,
    /// The web check's name.
    pub name: String,
    /// The address it loads.
    pub url: String,
    /// How many days before the expiry the tool warns.
    pub warning_days: Option<f64>,
    /// How often the web check runs.
    pub interval_seconds: Option<f64>,
    /// True when the web check is paused in the tool.
    pub is_paused: bool,
}

/// `toCertificateMonitor`: an SSL Certificate monitor for a web check whose
/// tool also warns before its certificate expires - OneUptime watches
/// certificates with a monitor of their own. None for an address that is not
/// https.
pub fn to_certificate_monitor(input: CertificateCheckInput) -> Option<ImportedMonitor> {
    if !trim(&input.url).to_lowercase().starts_with("https://") {
        return None;
    }
    Some(ImportedMonitor {
        source_id: format!("{}:certificate", input.source_id),
        name: certificate_monitor_name(&input.name),
        source_type: "certificate".to_string(),
        monitor_type: Some("SSL Certificate".to_string()),
        destination: Some(input.url),
        // A certificate changes rarely: no more often than the web check.
        interval_seconds: Some(input.interval_seconds.unwrap_or(0.0).max(60.0 * 60.0)),
        is_paused: input.is_paused,
        notes: if input.is_paused {
            vec![note(NoteCode::MonitorPaused)]
        } else {
            Vec::new()
        },
        certificate_expiry_warning_days: input.warning_days.filter(|days| *days > 0.0),
        ..ImportedMonitor::default()
    })
}

/// `certificateMonitorName`: "<name> certificate", the name cut so the whole
/// fits the column (counted in characters, as every name an import keeps).
pub fn certificate_monitor_name(name: &str) -> String {
    const SUFFIX: &str = " certificate";
    let room = TOOL_IMPORT_MAX_NAME_LENGTH - SUFFIX.len();
    if name.chars().count() > room {
        let cut: String = name.chars().take(room).collect();
        format!("{}{SUFFIX}", trim(&cut))
    } else {
        format!("{name}{SUFFIX}")
    }
}

/// `intervalNotes`: the note for a check OneUptime cannot run at the same
/// pace - faster than once a minute, or between two of the intervals
/// OneUptime offers.
pub fn interval_notes(seconds: Option<f64>) -> Vec<ToolImportNote> {
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) else {
        return Vec::new();
    };
    let one_uptime = to_monitoring_interval(Some(seconds)).seconds;
    let every = seconds.round();
    #[allow(clippy::cast_precision_loss)]
    let is_same_pace = one_uptime as f64 == every;
    if is_same_pace {
        return Vec::new();
    }
    vec![note_with(
        NoteCode::MonitorIntervalChanged,
        [
            ("every", NoteValue::from(every)),
            ("oneUptimeEvery", NoteValue::from(one_uptime)),
        ],
    )]
}

/// `timeoutNotes`: the note for a check that waits longer for an answer than
/// OneUptime does.
pub fn timeout_notes(seconds: Option<f64>) -> Vec<ToolImportNote> {
    seconds
        .filter(|seconds| *seconds > TOOL_IMPORT_MAX_TIMEOUT_SECONDS)
        .map(|seconds| {
            vec![note_with(
                NoteCode::MonitorTimeoutShortened,
                [("timeout", NoteValue::from(seconds.round()))],
            )]
        })
        .unwrap_or_default()
}

/// What an adapter knows of a check OneUptime has no monitor for
/// (`toUnsupportedMonitor`'s data).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnsupportedCheckInput {
    /// The tool's id of the check.
    pub source_id: String,
    /// Its name.
    pub name: String,
    /// The tool's word for its type, as the preview names it.
    pub source_type: String,
    /// What it checks, when it says.
    pub destination: Option<String>,
    /// Why it cannot come over, when the tool knows a reason of its own.
    pub skip_reason: Option<ToolImportNote>,
}

/// `toUnsupportedMonitor`: a check OneUptime has no monitor for, named so the
/// preview can say so.
pub fn to_unsupported_monitor(input: UnsupportedCheckInput) -> ImportedMonitor {
    ImportedMonitor {
        source_id: input.source_id,
        name: input.name,
        source_type: input.source_type,
        monitor_type: None,
        destination: input
            .destination
            .filter(|destination| !destination.is_empty()),
        is_paused: false,
        skip_reason: input.skip_reason,
        notes: Vec::new(),
        ..ImportedMonitor::default()
    }
}

#[cfg(test)]
mod tests {
    //! Node's `ToolImportMonitorRules.test.ts`, case by case, for the rules
    //! and the mapping (the monitor builder's own cases are its tests'): each
    //! rule on its own, and the decision every web check goes through.

    use super::*;
    use crate::tool_import::monitors::{
        is_default_status_code_ranges, to_heartbeat_minutes, TOOL_IMPORT_MONITORING_INTERVALS,
    };
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn range(from: i64, to: i64) -> ImportedStatusCodeRange {
        ImportedStatusCodeRange { from, to }
    }

    fn codes(notes: &[ToolImportNote]) -> Vec<NoteCode> {
        notes.iter().map(|note| note.code).collect()
    }

    fn header(name: &str, value: &str) -> HttpCheckHeader {
        HttpCheckHeader {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    /// A web check of `url`, with nothing else said.
    fn check(source_id: &str, name: &str, url: &str) -> HttpCheckInput {
        HttpCheckInput {
            source_id: source_id.to_string(),
            name: name.to_string(),
            source_type: "http".to_string(),
            url: url.to_string(),
            ..HttpCheckInput::default()
        }
    }

    fn is_default(ranges: &[ImportedStatusCodeRange]) -> bool {
        is_default_status_code_ranges(Some(ranges))
    }

    // ---- The status codes that count as up.

    #[test]
    fn every_spelling_a_tool_uses_reads_a_class_a_range_a_code_a_number() {
        assert_eq!(
            read_status_code_ranges(&[json!("2xx")]),
            vec![range(200, 299)]
        );
        assert_eq!(
            read_status_code_ranges(&[json!("200-299"), json!("3XX")]),
            vec![range(200, 399)]
        );
        assert_eq!(
            read_status_code_ranges(&[json!("201"), json!(418), json!(" 204 ")]),
            vec![range(201, 201), range(204, 204), range(418, 418)]
        );
        assert_eq!(
            read_status_code_ranges(&[json!("200 - 204")]),
            vec![range(200, 204)]
        );
    }

    #[test]
    fn what_is_not_a_status_code_is_ignored_never_guessed() {
        let values = [
            json!("ok"),
            json!("6xx"),
            json!("99"),
            json!(600),
            json!(200.5),
            json!("299-200"),
            Value::Null,
            json!({}),
            json!(""),
        ];
        assert_eq!(read_status_code_ranges(&values), Vec::new());
    }

    #[test]
    fn overlapping_and_touching_ranges_are_joined_and_the_result_is_sorted() {
        assert_eq!(
            merge_status_code_ranges(&[
                range(300, 302),
                range(200, 299),
                range(250, 260),
                range(404, 404),
            ]),
            vec![range(200, 302), range(404, 404)]
        );
    }

    #[test]
    fn the_codes_a_tool_alerts_on_turned_around_are_the_codes_that_count_as_up() {
        assert_eq!(
            invert_status_code_ranges(&[range(500, 599), range(404, 404)]),
            vec![range(100, 403), range(405, 499)]
        );
        assert_eq!(invert_status_code_ranges(&[]), vec![range(100, 599)]);
        assert_eq!(invert_status_code_ranges(&[range(100, 599)]), Vec::new());
    }

    #[test]
    fn two_xx_and_three_xx_or_nothing_said_is_oneuptimes_own_default() {
        // `DEFAULT_ACCEPTED_STATUS_CODES` is every 2xx and 3xx.
        assert!(is_default(&[range(200, 399)]));
        assert!(is_default_status_code_ranges(None));
        assert!(is_default(&[]));
        assert!(is_default(&[range(300, 399), range(200, 299)]));
        assert!(!is_default(&[range(200, 299)]));
    }

    // ---- How often a monitor is checked, and how long it waits.

    #[test]
    fn the_intervals_are_the_create_monitor_forms_shortest_first_and_five_minutes_is_the_default() {
        let seconds: Vec<i64> = TOOL_IMPORT_MONITORING_INTERVALS
            .iter()
            .map(|interval| interval.seconds)
            .collect();
        let mut sorted = seconds.clone();
        sorted.sort_unstable();
        assert_eq!(seconds, sorted);
        let default = to_monitoring_interval(None);
        assert_eq!((default.cron, default.seconds), ("*/5 * * * *", 300));
    }

    #[test]
    fn a_tools_pace_becomes_the_closest_oneuptime_offers_the_shorter_of_two_equally_close() {
        for (seconds, cron) in [
            (60.0, "* * * * *"),
            (30.0, "* * * * *"),
            (300.0, "*/5 * * * *"),
            (240.0, "*/5 * * * *"),
            // Halfway between 2 and 5 minutes is nearer 2; 3.5 minutes ties - shorter wins.
            (180.0, "*/2 * * * *"),
            (210.0, "*/2 * * * *"),
            (3600.0, "0 * * * *"),
            (86400.0 * 30.0, "0 0 * * 0"),
        ] {
            assert_eq!(
                to_monitoring_interval(Some(seconds)).cron,
                cron,
                "{seconds}"
            );
        }
    }

    #[test]
    fn a_pace_the_tool_does_not_say_is_checked_every_five_minutes() {
        for seconds in [None, Some(0.0), Some(-60.0), Some(f64::NAN)] {
            assert_eq!(
                to_monitoring_interval(seconds).cron,
                "*/5 * * * *",
                "{seconds:?}"
            );
        }
    }

    #[test]
    fn the_preview_says_when_the_pace_changes_and_only_then() {
        let changed = |every: i64, one_uptime_every: i64| {
            note_with(
                NoteCode::MonitorIntervalChanged,
                [
                    ("every", NoteValue::from(every)),
                    ("oneUptimeEvery", NoteValue::from(one_uptime_every)),
                ],
            )
        };
        assert_eq!(interval_notes(Some(300.0)), Vec::new());
        assert_eq!(interval_notes(None), Vec::new());
        assert_eq!(interval_notes(Some(30.0)), vec![changed(30, 60)]);
        assert_eq!(interval_notes(Some(240.0)), vec![changed(240, 300)]);
    }

    #[test]
    fn a_wait_longer_than_oneuptimes_longest_is_said() {
        // The longest OneUptime waits is a minute.
        assert_eq!(timeout_notes(Some(30.0)), Vec::new());
        assert_eq!(timeout_notes(Some(60.0)), Vec::new());
        assert_eq!(timeout_notes(None), Vec::new());
        assert_eq!(
            timeout_notes(Some(90.0)),
            vec![note_with(
                NoteCode::MonitorTimeoutShortened,
                [("timeout", NoteValue::from(90_i64))],
            )]
        );
        assert_eq!(
            codes(&timeout_notes(Some(60.5))),
            vec![NoteCode::MonitorTimeoutShortened]
        );
    }

    #[test]
    fn a_heartbeats_silence_is_whole_minutes_rounded_up_at_least_one() {
        for (seconds, minutes) in [(60.0, 1), (90.0, 2), (1.0, 1), (0.0, 1), (86400.0, 1440)] {
            assert_eq!(to_heartbeat_minutes(seconds), minutes, "{seconds}");
        }
    }

    // ---- The headers and the body a check sends.

    #[test]
    fn a_header_that_may_hold_a_secret_is_recognised_by_its_name() {
        for name in [
            "Authorization",
            "Proxy-Authorization",
            "Cookie",
            "X-API-Key",
            "X-Auth-Token",
            "x-session-id",
            "X-Hub-Signature",
            "Client-Secret",
            "X-Password",
        ] {
            assert!(is_secret_header(name), "{name}");
        }
        for name in ["Accept", "User-Agent", "Content-Type", "X-Request"] {
            assert!(!is_secret_header(name), "{name}");
        }
    }

    #[test]
    fn secret_headers_are_named_not_kept_the_rest_are_kept_as_they_are() {
        assert_eq!(
            split_request_headers(&[
                header("Accept", "application/json"),
                header("Authorization", "Bearer abc"),
                header(" X-Trace ", " on "),
                header("Authorization", "again"),
            ]),
            HeaderSplit {
                kept: headers(&[("Accept", "application/json"), ("X-Trace", "on")]),
                left_out: vec!["Authorization".to_string()],
            }
        );
    }

    #[test]
    fn a_header_that_is_not_a_header_is_dropped_a_bad_name_a_line_break_an_objects_machinery() {
        let long = "x".repeat(5000);
        let split = split_request_headers(&[
            header("Bad Name", "x"),
            header("X-Injected", "a\r\nSet-Cookie: evil=1"),
            header("X-Null", "a\u{0}b"),
            header("__proto__", "polluted"),
            header("constructor", "x"),
            header("X-Long", &long),
            header("", "x"),
            header("X-Tab", "a\tb"),
        ]);
        assert_eq!(split.kept, headers(&[("X-Tab", "a\tb")]));
        assert_eq!(split.left_out, Vec::<String>::new());
    }

    #[test]
    fn a_body_is_sent_as_any_json_value_written_compactly() {
        assert_eq!(
            read_json_body(r#"{ "a": 1, "b": [1, 2] }"#).as_deref(),
            Some(r#"{"a":1,"b":[1,2]}"#)
        );
        // #9737: an array or a single value is a body an API monitor sends too.
        assert_eq!(
            read_json_body(r#"[1, 2, {"id": 3}]"#).as_deref(),
            Some(r#"[1,2,{"id":3}]"#)
        );
        assert_eq!(read_json_body(r#" "text" "#).as_deref(), Some(r#""text""#));
        assert_eq!(read_json_body("42").as_deref(), Some("42"));
        assert_eq!(read_json_body("true").as_deref(), Some("true"));
        assert_eq!(read_json_body("null").as_deref(), Some("null"));
    }

    #[test]
    fn a_json_body_is_written_back_as_javascript_writes_it() {
        // An object's keys in their order, the array indexes first from the
        // lowest; a key given twice keeps its first place and its last value.
        assert_eq!(
            read_json_body(r#"{"b": 1, "a": 2, "10": 3, "2": 4}"#).as_deref(),
            Some(r#"{"2":4,"10":3,"b":1,"a":2}"#)
        );
        assert_eq!(
            read_json_body(r#"{"a": 1, "b": 2, "a": 3}"#).as_deref(),
            Some(r#"{"a":3,"b":2}"#)
        );
        // Numbers as JavaScript prints them.
        assert_eq!(
            read_json_body(
                "[1.0, -0, 1e2, 1.5e-7, 0.000001, 1e21, 123456789012345678901, 0.1, -2.50]"
            )
            .as_deref(),
            Some("[1,0,100,1.5e-7,0.000001,1e+21,123456789012345680000,0.1,-2.5]")
        );
        // Strings escaped as `JSON.stringify` escapes them.
        assert_eq!(
            read_json_body(r#""A\/\u001fé\t😀""#).as_deref(),
            Some("\"A/\\u001fé\\t😀\"")
        );
    }

    #[test]
    fn a_body_that_is_not_json_is_not_read_as_json_it_is_sent_as_text() {
        assert_eq!(read_json_body("a=1&b=2"), None);
        assert_eq!(read_json_body("<ping/>"), None);
        assert_eq!(read_json_body(r#"{"a": 1,}"#), None);
        assert_eq!(read_json_body(""), None);
        assert_eq!(read_json_body("   "), None);
        // Only text is a body: a check that sends none has none.
        assert_eq!(read_request_body(None, false), None);
    }

    #[test]
    fn headers_name_a_content_type_in_any_case() {
        assert!(names_content_type(&headers(&[(
            "Content-Type",
            "text/xml"
        )])));
        assert!(names_content_type(&headers(&[(" content-TYPE ", "a")])));
        assert!(!names_content_type(&headers(&[(
            "X-Content-Type-Options",
            "nosniff"
        )])));
        assert!(!names_content_type(&headers(&[])));
    }

    #[test]
    fn form_fields_held_as_names_and_values_are_written_as_a_form_sends_them() -> TestResult {
        // An object's fields in the order it holds its keys: serde_json holds
        // them sorted, where Node kept the order they were written in
        // ("user=ops&remember=1&debug=true"); a list keeps its order.
        assert_eq!(
            write_form_fields(&json!({ "user": "ops", "remember": 1, "debug": true })).as_deref(),
            Some("debug=true&remember=1&user=ops")
        );
        // Array indexes first, from the lowest, as JavaScript lists them.
        assert_eq!(
            write_form_fields(&json!({ "b": 1.5, "10": 1e21, "2": 2 })).as_deref(),
            Some("2=2&10=1e%2B21&b=1.5")
        );
        assert_eq!(
            write_form_fields(&json!([
                { "key": "q", "value": "a b&c=d" },
                { "name": "lang", "value": "日本" },
                { "key": "empty", "value": null },
            ]))
            .as_deref(),
            Some("q=a+b%26c%3Dd&lang=%E6%97%A5%E6%9C%AC&empty=")
        );
        // Read back as the server reads a form, each field is what it was.
        let written =
            write_form_fields(&json!({ "q": "a b&c=d", "x y": "1+1" })).ok_or("a form")?;
        let read: BTreeMap<String, String> = url::form_urlencoded::parse(written.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(read, headers(&[("q", "a b&c=d"), ("x y", "1+1")]));
        Ok(())
    }

    #[test]
    fn form_fields_that_are_not_names_and_plain_values_are_not_a_form() -> TestResult {
        for fields in [
            json!({ "nested": { "a": 1 } }),
            json!({ "list": [1, 2] }),
            json!([{ "value": "no name" }]),
            json!(["a=1"]),
            json!({}),
            json!([]),
            json!("a=1"),
            Value::Null,
        ] {
            assert_eq!(write_form_fields(&fields), None, "{fields}");
        }
        // An object's machinery is never a field.
        let machinery: Value = serde_json::from_str(r#"{"__proto__": "x", "a": "1"}"#)?;
        assert_eq!(write_form_fields(&machinery), None);
        Ok(())
    }

    // ---- What a web check becomes.

    #[test]
    fn a_method_is_any_case_and_anything_unknown_is_get() {
        assert_eq!(read_http_method(Some("post")), "POST");
        assert_eq!(read_http_method(Some(" Head ")), "HEAD");
        assert_eq!(read_http_method(Some("TRACE")), "GET");
        assert_eq!(read_http_method(None), "GET");
    }

    #[test]
    fn a_plain_load_is_a_website_monitor() {
        assert_eq!(
            to_http_monitor(check("1", "Home", "https://example.com")),
            ImportedMonitor {
                source_id: "1".into(),
                name: "Home".into(),
                source_type: "http".into(),
                monitor_type: Some("Website".into()),
                destination: Some("https://example.com".into()),
                http_method: Some("GET".into()),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
    }

    #[test]
    fn another_method_headers_or_a_json_body_make_it_an_api_monitor_which_sends_them() {
        let monitor = to_http_monitor(HttpCheckInput {
            method: Some("post".into()),
            headers: vec![
                header("Content-Type", "application/json"),
                header("X-Api-Key", "secret"),
            ],
            body: Some(r#"{"ping": true}"#.into()),
            ..check("2", "Orders", "https://api.example.com/orders")
        });
        assert_eq!(monitor.monitor_type.as_deref(), Some("API"));
        assert_eq!(monitor.http_method.as_deref(), Some("POST"));
        assert_eq!(
            monitor.request_headers,
            Some(headers(&[("Content-Type", "application/json")]))
        );
        assert_eq!(monitor.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert_eq!(
            monitor.notes,
            vec![note_with(
                NoteCode::MonitorHeaderLeftOut,
                [("header", NoteValue::from("X-Api-Key"))],
            )]
        );
    }

    #[test]
    fn an_array_body_is_kept_as_an_api_monitor_sends_one() {
        let monitor = to_http_monitor(HttpCheckInput {
            method: Some("POST".into()),
            body: Some(r#"[{"id": 1}, {"id": 2}]"#.into()),
            ..check("5", "Batch", "https://api.example.com/batch")
        });
        assert_eq!(monitor.monitor_type.as_deref(), Some("API"));
        assert_eq!(
            monitor.request_body.as_deref(),
            Some(r#"[{"id":1},{"id":2}]"#)
        );
        assert_eq!(codes(&monitor.notes), Vec::new());
    }

    #[test]
    fn a_body_that_is_not_json_comes_over_as_text_byte_for_byte_and_nothing_is_said() {
        for (what, body) in [
            (
                "XML for a SOAP endpoint",
                "<?xml version=\"1.0\"?>\n<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body><Ping/></soap:Body></soap:Envelope>",
            ),
            ("plain text", "ping\n"),
            ("form fields", "a=1&b=2"),
            ("JSON5, which is no JSON", "{a: 1, /* note */ b: [2,],}"),
            ("text that only starts like JSON", r#"{"a": 1} trailing"#),
        ] {
            let monitor = to_http_monitor(HttpCheckInput {
                method: Some("POST".into()),
                body: Some(body.into()),
                ..check("3", "Form", "https://example.com/form")
            });
            assert_eq!(monitor.monitor_type.as_deref(), Some("API"), "{what}");
            assert_eq!(monitor.request_body.as_deref(), Some(body), "{what}");
            assert_eq!(monitor.request_body_format.as_deref(), Some("text"), "{what}");
            assert_eq!(codes(&monitor.notes), Vec::new(), "{what}");
            // Its headers are the tool's: none named here, none added.
            assert_eq!(monitor.request_headers, None, "{what}");
        }
    }

    #[test]
    fn a_json_body_is_still_json_the_format_unsaid_as_every_monitors_was() {
        let monitor = to_http_monitor(HttpCheckInput {
            method: Some("PUT".into()),
            body: Some(r#"{"ping": true}"#.into()),
            ..check("3", "Orders", "https://example.com/orders")
        });
        assert_eq!(monitor.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert_eq!(monitor.request_body_format, None);
    }

    #[test]
    fn a_form_the_tool_sends_under_a_forms_content_type_stays_a_form_as_written() {
        let monitor = to_http_monitor(HttpCheckInput {
            method: Some("POST".into()),
            headers: vec![header("Content-Type", "application/x-www-form-urlencoded")],
            body: Some("user=ops&remember=1".into()),
            ..check("6", "Sign-in form", "https://example.com/login")
        });
        assert_eq!(monitor.request_body.as_deref(), Some("user=ops&remember=1"));
        assert_eq!(monitor.request_body_format.as_deref(), Some("text"));
        assert_eq!(
            monitor.request_headers,
            Some(headers(&[(
                "Content-Type",
                "application/x-www-form-urlencoded"
            )]))
        );
    }

    #[test]
    fn a_body_the_tool_sends_as_written_under_a_content_type_of_its_own_keeps_both() {
        // Uptime Kuma's form body: never read as JSON, however it reads.
        let form = to_http_monitor(HttpCheckInput {
            method: Some("POST".into()),
            body: Some(r#"{"looks": "like JSON"}"#.into()),
            is_body_sent_as_written: true,
            body_content_type: Some(FORM_BODY_CONTENT_TYPE.into()),
            ..check("7", "Form", "https://example.com/form")
        });
        assert_eq!(
            form.request_body.as_deref(),
            Some(r#"{"looks": "like JSON"}"#)
        );
        assert_eq!(form.request_body_format.as_deref(), Some("text"));
        assert_eq!(
            form.request_headers,
            Some(headers(&[(
                "Content-Type",
                "application/x-www-form-urlencoded"
            )]))
        );

        // The check's own Content-Type, in any case, is the one sent.
        let xml = to_http_monitor(HttpCheckInput {
            method: Some("POST".into()),
            headers: vec![header("content-type", "application/soap+xml")],
            body: Some("<Ping/>".into()),
            is_body_sent_as_written: true,
            body_content_type: Some(XML_BODY_CONTENT_TYPE.into()),
            ..check("8", "SOAP", "https://example.com/soap")
        });
        assert_eq!(
            xml.request_headers,
            Some(headers(&[("content-type", "application/soap+xml")]))
        );
    }

    #[test]
    fn a_get_or_a_head_sends_no_body_and_names_no_content_type_for_one() {
        for method in ["GET", "HEAD"] {
            let monitor = to_http_monitor(HttpCheckInput {
                method: Some(method.into()),
                body: Some("a=1".into()),
                body_content_type: Some(FORM_BODY_CONTENT_TYPE.into()),
                ..check("4", "Get", "https://example.com")
            });
            assert_eq!(monitor.monitor_type.as_deref(), Some("Website"), "{method}");
            assert_eq!(monitor.request_body, None, "{method}");
            assert_eq!(monitor.request_body_format, None, "{method}");
            assert_eq!(monitor.request_headers, None, "{method}");
        }
    }

    #[test]
    fn a_body_that_is_only_space_is_no_body() {
        assert_eq!(read_request_body(Some("  \n "), false), None);
        assert_eq!(read_request_body(Some(""), false), None);
        assert_eq!(read_request_body(None, false), None);
        assert_eq!(
            read_request_body(Some("<a/>"), false),
            Some(RequestBody {
                body: "<a/>".into(),
                is_text: true
            })
        );
        assert_eq!(
            read_request_body(Some(" [1, 2] "), false),
            Some(RequestBody {
                body: "[1,2]".into(),
                is_text: false
            })
        );
        assert_eq!(
            read_request_body(Some("[1, 2]"), true),
            Some(RequestBody {
                body: "[1, 2]".into(),
                is_text: true
            })
        );
    }

    /// Node's `seededRandom` (mulberry32): the same draws for the same seed,
    /// so the bodies below are the ones the Node test drew.
    struct SeededRandom {
        state: u32,
    }

    impl SeededRandom {
        fn new(seed: u32) -> Self {
            Self { state: seed }
        }

        /// A whole number from 0 up to, not including, `limit`.
        fn below(&mut self, limit: usize) -> usize {
            self.state = self.state.wrapping_add(0x6d2b_79f5);
            let state = self.state;
            let mut mixed = (state ^ (state >> 15)).wrapping_mul(state | 1);
            mixed ^= mixed.wrapping_add((mixed ^ (mixed >> 7)).wrapping_mul(mixed | 61));
            let fraction = f64::from(mixed ^ (mixed >> 14)) / 4_294_967_296.0;
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let drawn = (fraction * limit as f64).floor() as usize;
            drawn
        }
    }

    #[test]
    fn two_hundred_seeded_random_bodies_come_over_as_the_api_monitor_sends_them() -> TestResult {
        let mut random = SeededRandom::new(10787);
        let alphabet: Vec<char> = "ab=&<>/{}[]\":,0123 é日\n\t\\".chars().collect();
        for round in 0..200 {
            let mut body = String::new();
            let mut index = 0;
            // The length is drawn again at each step, as the Node test's loop does.
            while index < 1 + random.below(40) {
                body.push(
                    alphabet
                        .get(random.below(alphabet.len()))
                        .copied()
                        .unwrap_or('a'),
                );
                index += 1;
            }
            let monitor = to_http_monitor(HttpCheckInput {
                method: Some("POST".into()),
                body: Some(body.clone()),
                ..check(&round.to_string(), "Random", "https://example.com")
            });
            let json = read_json_body(&body);
            let is_blank = trim(&body).is_empty();
            let expected_body = (!is_blank).then(|| json.clone().unwrap_or_else(|| body.clone()));
            assert_eq!(
                monitor.request_body, expected_body,
                "round {round}: {body:?}"
            );
            let expected_format = (!is_blank && json.is_none()).then(|| "text".to_string());
            assert_eq!(
                monitor.request_body_format, expected_format,
                "round {round}"
            );
            assert_eq!(codes(&monitor.notes), Vec::new(), "round {round}");
            // JSON written compactly is still the same value.
            if let Some(json) = &json {
                assert_eq!(
                    serde_json::from_str::<Value>(json)?,
                    serde_json::from_str::<Value>(&body)?,
                    "round {round}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_check_that_signs_in_says_so_a_paused_one_too_with_the_pace_and_wait_it_keeps() {
        let monitor = to_http_monitor(HttpCheckInput {
            signs_in: true,
            interval_seconds: Some(30.0),
            timeout_seconds: Some(120.0),
            is_paused: true,
            notes: vec![note(NoteCode::MonitorAssertionsLeftOut)],
            ..check("5", "Admin", "https://example.com/admin")
        });
        assert_eq!(
            codes(&monitor.notes),
            vec![
                NoteCode::MonitorAssertionsLeftOut,
                NoteCode::MonitorSignInLeftOut,
                NoteCode::MonitorIntervalChanged,
                NoteCode::MonitorTimeoutShortened,
                NoteCode::MonitorPaused,
            ]
        );
    }

    #[test]
    fn a_check_that_reads_its_answer_as_json_is_an_api_monitor_even_a_plain_get() {
        let plain = to_http_monitor(HttpCheckInput {
            source_type: "json-query".into(),
            reads_json: true,
            ..check("6", "Health", "https://example.com/health")
        });
        assert_eq!(plain.monitor_type.as_deref(), Some("API"));
        assert_eq!(plain.http_method.as_deref(), Some("GET"));
        assert_eq!(plain.request_headers, None);
        assert_eq!(plain.request_body, None);
        assert_eq!(
            to_http_monitor(HttpCheckInput {
                reads_json: false,
                ..check("7", "Health", "https://example.com/health")
            })
            .monitor_type
            .as_deref(),
            Some("Website")
        );
    }

    #[test]
    fn a_keyword_needs_the_page_a_head_check_with_one_sends_get() {
        let keyword = ImportedKeyword {
            value: "Welcome".into(),
            is_present: true,
            is_case_sensitive: true,
        };
        let monitor = to_http_monitor(HttpCheckInput {
            source_type: "keyword".into(),
            method: Some("HEAD".into()),
            keyword: Some(keyword.clone()),
            accepted_status_codes: vec![range(200, 299)],
            ..check("6", "Head", "https://example.com")
        });
        assert_eq!(monitor.monitor_type.as_deref(), Some("Website"));
        assert_eq!(monitor.http_method.as_deref(), Some("GET"));
        assert_eq!(monitor.keyword, Some(keyword));
        assert_eq!(monitor.accepted_status_codes, Some(vec![range(200, 299)]));
    }

    #[test]
    fn a_certificate_monitor_is_made_for_https_only_named_after_its_check_checked_at_most_hourly() {
        assert_eq!(
            to_certificate_monitor(CertificateCheckInput {
                source_id: "7".into(),
                name: "Shop".into(),
                url: "http://example.com".into(),
                ..CertificateCheckInput::default()
            }),
            None
        );
        assert_eq!(
            to_certificate_monitor(CertificateCheckInput {
                source_id: "7".into(),
                name: "Shop".into(),
                url: "https://shop.example.com".into(),
                warning_days: Some(14.0),
                interval_seconds: Some(60.0),
                is_paused: true,
            }),
            Some(ImportedMonitor {
                source_id: "7:certificate".into(),
                name: "Shop certificate".into(),
                source_type: "certificate".into(),
                monitor_type: Some("SSL Certificate".into()),
                destination: Some("https://shop.example.com".into()),
                interval_seconds: Some(3600.0),
                certificate_expiry_warning_days: Some(14.0),
                is_paused: true,
                notes: vec![note(NoteCode::MonitorPaused)],
                ..ImportedMonitor::default()
            })
        );
    }

    #[test]
    fn a_long_name_is_cut_so_the_certificate_monitors_name_still_fits() {
        let name = certificate_monitor_name(&"x".repeat(150));
        assert!(name.chars().count() <= 100, "{name}");
        assert!(name.ends_with(" certificate"), "{name}");
    }

    #[test]
    fn a_check_oneuptime_has_no_monitor_for_is_named_with_the_reason_when_the_tool_knows_one() {
        assert_eq!(
            to_unsupported_monitor(UnsupportedCheckInput {
                source_id: "8".into(),
                name: "Game".into(),
                source_type: "steam".into(),
                destination: Some("game.example.com".into()),
                skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
            }),
            ImportedMonitor {
                source_id: "8".into(),
                name: "Game".into(),
                source_type: "steam".into(),
                monitor_type: None,
                destination: Some("game.example.com".into()),
                is_paused: false,
                skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
    }
}
