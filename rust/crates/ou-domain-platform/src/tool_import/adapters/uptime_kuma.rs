//! Uptime Kuma (`UptimeKumaAdapter`): read from a file the person uploads,
//! not over an API. Uptime Kuma runs on the person's own machines and has no
//! API that lists monitors, so either of the two files Uptime Kuma itself
//! gives is read, at once, into a snapshot:
//!
//! - its JSON backup (Uptime Kuma 1.x: Settings > Backup > Export): every
//!   monitor with all its settings. Uptime Kuma 2.0 removed this export.
//! - its metrics page (any version with an API key: `/metrics`, saved as a
//!   text file): every monitor's name, type and address, without how often
//!   it is checked or what it looks for - so they come over checked every
//!   five minutes, and the preview says to check them.
//!
//! The file is the person's, so it is read as untrusted text:
//! - at most `TOOL_IMPORT_MAX_UPLOAD_BYTES`, refused before it is read;
//! - JSON nested at most [`MAX_JSON_DEPTH`] deep, checked in one pass before
//!   it is parsed, then parsed with every `__proto__`, `constructor` and
//!   `prototype` key dropped, and read only through the shape readers -
//!   nothing in it is run or used as a pattern;
//! - the metrics page read line by line, by hand, with no pattern over a
//!   whole line;
//! - anything that is neither file is refused with a plain message.
//!
//! Passwords, tokens and push keys in the backup are never copied, and the
//! file itself is never stored (`runs::read_upload`).
//!
//! How Uptime Kuma's monitors map:
//! - HTTP and keyword monitors are Website monitors (API monitors when they
//!   send headers or a body), with the same status codes for "up", the
//!   keyword where it should be, and an SSL Certificate monitor when Uptime
//!   Kuma warns before the certificate expires. JSON query monitors are API
//!   monitors, without the query (named in the preview).
//! - Port, ping and DNS monitors are Port, Ping and DNS monitors; push
//!   monitors are Incoming Request monitors, down once no push has come for
//!   the interval and its retries; manual monitors are manual monitors.
//! - Upside down monitors (up when the check fails) and the types OneUptime
//!   has no monitor for - Docker, databases, game servers, MQTT and the rest -
//!   are named as left out. Groups are folders, not checks: their monitors
//!   come over on their own.

use crate::tool_import::monitor_mapping::{
    headers_of_json, interval_notes, read_status_code_ranges, timeout_notes,
    to_certificate_monitor, to_http_monitor, to_unsupported_monitor, CertificateCheckInput,
    HttpCheckHeader, HttpCheckInput, UnsupportedCheckInput, FORM_BODY_CONTENT_TYPE, OBJECT_KEYS,
    XML_BODY_CONTENT_TYPE,
};
use crate::tool_import::schedule_rules::iso;
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_description, clean_name, field,
    non_zero_number, whole_port,
};
use crate::tool_import::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, NoteCode, NoteValue, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_FILE_NAME_LENGTH, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
    TOOL_IMPORT_MAX_UPLOAD_BYTES,
};
use chrono::{DateTime, Utc};
use ou_config::js::trim;
use regex_automata::meta::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

/// How Uptime Kuma sends an HTTP monitor's body, by its `httpBodyEncoding`
/// (`UPTIME_KUMA_BODY_CONTENT_TYPES`): JSON when it is unset or "json"
/// (parsed, and sent as application/json); "form" and "xml" as written, under
/// a form's or XML's Content-Type, which the monitor's own headers override
/// (Uptime Kuma's server/model/monitor.js). The import sends the same: JSON as
/// JSON, a form or XML as text, byte for byte, under the same Content-Type
/// (#10787).
pub const UPTIME_KUMA_BODY_CONTENT_TYPES: [(&str, &str); 2] = [
    ("form", FORM_BODY_CONTENT_TYPE),
    ("xml", XML_BODY_CONTENT_TYPE),
];

/// The deepest a backup's JSON is ever nested (`MAX_JSON_DEPTH`): well below this.
pub const MAX_JSON_DEPTH: usize = 32;

/// The most lines a metrics page is read for (`MAX_METRICS_LINES`).
pub const MAX_METRICS_LINES: usize = 200_000;

/// What a person reads when the file is larger than an import reads.
pub const FILE_TOO_LARGE_MESSAGE: &str =
    "This file is larger than 10 MB, which is more than an import reads.";

/// What a person reads when the file is neither of Uptime Kuma's.
pub const NOT_A_KUMA_FILE_MESSAGE: &str = "This is not an Uptime Kuma backup or metrics file. Upload the JSON file Settings > Backup > Export gives, or the page /metrics shows.";

const NO_MONITORS_MESSAGE: &str = "This Uptime Kuma file has no monitors in it.";
const NO_MONITOR_LIST_MESSAGE: &str =
    "This file is not an Uptime Kuma backup: it has no list of monitors.";
const METRICS_TOO_LONG_MESSAGE: &str =
    "This metrics file is longer than an Uptime Kuma metrics page can be.";
const NESTED_TOO_DEEP_MESSAGE: &str =
    "This file is not an Uptime Kuma backup: it is nested deeper than a backup is.";
const NOT_VALID_JSON_MESSAGE: &str =
    "This file is not an Uptime Kuma backup: it is not valid JSON.";

/// How a line of the metric whose lines name the monitors (`monitor_status`)
/// starts: its name, then the brace of its labels.
const METRIC_LINE_START: &str = "monitor_status{";

/// How many of the page's first lines are looked at for one of it.
const METRICS_PAGE_SNIFF_LINES: usize = 2000;

/// A file saved by some editors starts with a byte order mark.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// A push monitor read from the metrics page waits this long: its interval is not on it.
const UNKNOWN_HEARTBEAT_SECONDS: f64 = 60.0 * 60.0;

/// The DNS record types a DNS monitor looks up (`DnsRecordType`).
const DNS_RECORD_TYPES: [&str; 10] = [
    "A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "PTR", "SRV", "CAA",
];

/// The ways an HTTP monitor signs in with a secret that is never copied.
const SIGN_IN_METHODS: [&str; 4] = ["basic", "ntlm", "mtls", "oauth2-cc"];

/// Uptime Kuma's words for the types OneUptime has no monitor for
/// (`UNSUPPORTED_TYPE_NAMES`).
fn unsupported_type_name(source_type: &str) -> Option<&'static str> {
    Some(match source_type {
        "docker" => "Docker",
        "real-browser" => "real browser",
        "steam" => "Steam game server",
        "gamedig" => "game server",
        "mqtt" => "MQTT",
        "kafka-producer" => "Kafka producer",
        "sqlserver" => "SQL Server",
        "postgres" => "PostgreSQL",
        "mysql" => "MySQL",
        "mongodb" => "MongoDB",
        "radius" => "RADIUS",
        "redis" => "Redis",
        "grpc-keyword" => "gRPC",
        "tailscale-ping" => "Tailscale ping",
        "rabbitmq" => "RabbitMQ",
        "snmp" => "SNMP",
        "smtp" => "SMTP",
        "system-service" => "system service",
        "pm2" => "PM2",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The file.
// ---------------------------------------------------------------------------

/// `readFile`: what an Uptime Kuma backup or metrics page holds, read at
/// `now`, the file's name standing for the account - or, as `Err`, the words
/// the person reads when the file is refused (`BadDataException`).
pub fn read_file(
    content: &str,
    file_name: &str,
    now: DateTime<Utc>,
) -> Result<ToolImportSnapshot, String> {
    // A Rust string is UTF-8: its length is the file's size in bytes.
    if content.len() > TOOL_IMPORT_MAX_UPLOAD_BYTES {
        return Err(FILE_TOO_LARGE_MESSAGE.to_string());
    }
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::UptimeKuma, iso(now));
    if !file_name.is_empty() {
        snapshot.account_name = Some(file_name.to_string());
    }
    let text = trim(content.strip_prefix(BYTE_ORDER_MARK).unwrap_or(content));
    if text.starts_with('{') {
        snapshot.monitors = read_backup(text, &mut snapshot.notes)?;
    } else if is_metrics_page(text) {
        snapshot.monitors = read_metrics(text, &mut snapshot.notes)?;
        snapshot.notes.push(note(NoteCode::MonitorsFromMetricsFile));
    } else {
        return Err(NOT_A_KUMA_FILE_MESSAGE.to_string());
    }
    if snapshot.monitors.is_empty() {
        return Err(NO_MONITORS_MESSAGE.to_string());
    }
    Ok(snapshot)
}

// ---------------------------------------------------------------------------
// The JSON backup.
// ---------------------------------------------------------------------------

/// `readBackup`: the monitors of Uptime Kuma's JSON backup - each once, in the
/// backup's order, then an SSL Certificate monitor for each web monitor that
/// warns before its certificate expires. Groups, and records that are not
/// monitors, are left out; a backup with more monitors than one read keeps is
/// cut, with a note in `notes`.
pub fn read_backup(
    text: &str,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedMonitor>, String> {
    let backup = parse_untrusted_json(text)?;
    let list = field(&backup, "monitorList");
    if !backup.is_object() || !list.is_array() {
        return Err(NO_MONITOR_LIST_MESSAGE.to_string());
    }
    let records: Vec<&Value> = as_array(list)
        .iter()
        .filter(|value| value.is_object())
        // Groups are folders, not checks.
        .filter(|monitor| as_string(field(monitor, "type")).to_lowercase() != "group")
        .collect();
    let mut monitors: Vec<ImportedMonitor> = Vec::new();
    let mut certificates: Vec<ImportedMonitor> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in cap_records(Kind::Monitor, records, notes, false) {
        let Some(monitor) = to_monitor(raw) else {
            continue;
        };
        if !seen.insert(monitor.source_id.clone()) {
            continue;
        }
        let destination = monitor.destination.clone().unwrap_or_default();
        let is_web = matches!(monitor.monitor_type.as_deref(), Some("Website" | "API"));
        if field(raw, "expiryNotification").as_bool() == Some(true)
            && !destination.is_empty()
            && is_web
        {
            if let Some(certificate) = to_certificate_monitor(CertificateCheckInput {
                source_id: monitor.source_id.clone(),
                name: monitor.name.clone(),
                url: destination,
                warning_days: None,
                interval_seconds: monitor.interval_seconds,
                is_paused: monitor.is_paused,
            }) {
                certificates.push(certificate);
            }
        }
        monitors.push(monitor);
    }
    monitors.extend(certificates);
    Ok(monitors)
}

/// `asString(url) || asString(hostname) || undefined`: what a monitor checks,
/// when it says.
fn address_of(raw: &Value) -> Option<String> {
    [
        as_string(field(raw, "url")),
        as_string(field(raw, "hostname")),
    ]
    .into_iter()
    .find(|address| !address.is_empty())
}

/// `active === false || active === 0 || active === "0"`: paused in Uptime Kuma.
fn is_inactive(active: &Value) -> bool {
    active.as_bool() == Some(false) || active.as_f64() == Some(0.0) || active.as_str() == Some("0")
}

/// The Content-Type Uptime Kuma sends a body of `encoding` under, when it
/// sends it as written (`UPTIME_KUMA_BODY_CONTENT_TYPES.get`).
fn content_type_of_encoding(encoding: &str) -> Option<&'static str> {
    UPTIME_KUMA_BODY_CONTENT_TYPES
        .iter()
        .find(|(name, _)| *name == encoding)
        .map(|(_, content_type)| *content_type)
}

/// `toMonitor`: what one of Uptime Kuma's monitors becomes - a record of the
/// backup, or the one the metrics page's labels make - or none for a record
/// without an id or a type.
pub fn to_monitor(raw: &Value) -> Option<ImportedMonitor> {
    let id = as_string(field(raw, "id"));
    let source_type = as_string(field(raw, "type")).to_lowercase();
    if id.is_empty() || source_type.is_empty() {
        return None;
    }
    let name = clean_name(field(raw, "name"), &format!("Monitor {id}"));
    let description = clean_description(field(raw, "description"));
    let interval_seconds = non_zero_number(field(raw, "interval"));
    let timeout_seconds = non_zero_number(field(raw, "timeout"));
    let is_paused = is_inactive(field(raw, "active"));

    if as_boolean(field(raw, "upsideDown"), false) {
        return Some(to_unsupported_monitor(UnsupportedCheckInput {
            source_id: id,
            name,
            source_type,
            destination: address_of(raw),
            skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
        }));
    }

    let kind = source_type.clone();
    if matches!(kind.as_str(), "http" | "keyword" | "json-query") {
        let reads_json = kind == "json-query";
        let mut notes = Vec::new();
        if reads_json {
            notes.push(note(NoteCode::MonitorAssertionsLeftOut));
        }
        let keyword = as_string(field(raw, "keyword"));
        let keyword = (kind == "keyword" && !keyword.is_empty()).then(|| ImportedKeyword {
            value: keyword,
            is_present: !as_boolean(field(raw, "invertKeyword"), false),
            is_case_sensitive: true,
        });
        // A form or XML is sent as written, under its Content-Type.
        let content_type =
            content_type_of_encoding(&as_string(field(raw, "httpBodyEncoding")).to_lowercase());
        let method = as_string(field(raw, "method"));
        let body = as_string(field(raw, "body"));
        let auth_method = as_string(field(raw, "authMethod")).to_lowercase();
        return Some(to_http_monitor(HttpCheckInput {
            source_id: id,
            name,
            description,
            source_type,
            url: as_string(field(raw, "url")),
            method: Some(if method.is_empty() {
                "GET".to_string()
            } else {
                method
            }),
            headers: read_json_headers(field(raw, "headers")),
            body: (!body.is_empty()).then_some(body),
            is_body_sent_as_written: content_type.is_some(),
            body_content_type: content_type.map(ToString::to_string),
            follow_redirects: (as_number(field(raw, "maxredirects")) == Some(0.0)).then_some(false),
            timeout_seconds,
            interval_seconds,
            accepted_status_codes: read_status_code_ranges(as_array(field(
                raw,
                "accepted_statuscodes",
            ))),
            keyword,
            signs_in: !as_string(field(raw, "basic_auth_user")).is_empty()
                || SIGN_IN_METHODS.contains(&auth_method.as_str()),
            reads_json,
            is_paused,
            notes,
        }));
    }

    if !matches!(kind.as_str(), "ping" | "port" | "dns" | "push" | "manual") {
        return Some(to_unsupported_monitor(UnsupportedCheckInput {
            source_id: id,
            name,
            source_type: unsupported_type_name(&kind).map_or(source_type, ToString::to_string),
            destination: address_of(raw),
            skip_reason: None,
        }));
    }

    let mut notes = interval_notes(interval_seconds);
    notes.extend(timeout_notes(timeout_seconds));
    if is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    let hostname = as_string(field(raw, "hostname"));
    let base = ImportedMonitor {
        source_id: id,
        name,
        description,
        source_type,
        monitor_type: None,
        interval_seconds,
        is_paused,
        notes,
        ..ImportedMonitor::default()
    };
    Some(match kind.as_str() {
        "ping" => ImportedMonitor {
            monitor_type: Some("Ping".to_string()),
            destination: Some(hostname),
            ..base
        },
        "port" => ImportedMonitor {
            monitor_type: Some("Port".to_string()),
            destination: Some(hostname),
            port: non_zero_number(field(raw, "port")).and_then(whole_port),
            timeout_seconds,
            ..base
        },
        "dns" => {
            let record_type = as_string(field(raw, "dns_resolve_type")).to_uppercase();
            let server = as_string(field(raw, "dns_resolve_server"));
            ImportedMonitor {
                monitor_type: Some("DNS".to_string()),
                destination: Some(hostname),
                dns_record_type: Some(if DNS_RECORD_TYPES.contains(&record_type.as_str()) {
                    record_type
                } else {
                    "A".to_string()
                }),
                dns_server: (!server.is_empty()).then_some(server),
                ..base
            }
        }
        "push" => {
            let retries = non_zero_number(field(raw, "maxretries")).unwrap_or(0.0);
            let retry_interval = non_zero_number(field(raw, "retryInterval"))
                .or(interval_seconds)
                .unwrap_or(0.0);
            // Not checked on an interval: it waits to be pushed to.
            let mut notes: Vec<ToolImportNote> = base
                .notes
                .iter()
                .filter(|item| item.code != NoteCode::MonitorIntervalChanged)
                .cloned()
                .collect();
            notes.push(note(NoteCode::MonitorNewHeartbeatAddress));
            ImportedMonitor {
                monitor_type: Some("Incoming Request".to_string()),
                notes,
                heartbeat_timeout_seconds: Some(
                    interval_seconds.unwrap_or(60.0) + retries * retry_interval,
                ),
                ..base
            }
        }
        // A manual monitor, the one type left.
        _ => ImportedMonitor {
            monitor_type: Some("Manual".to_string()),
            notes: Vec::new(),
            ..base
        },
    })
}

// ---------------------------------------------------------------------------
// JSON the person uploads.
// ---------------------------------------------------------------------------

/// `parseUntrustedJson`: JSON from a file the person uploads - refused when
/// it is nested deeper than a backup ever is (checked in one pass before it
/// is parsed, so a file of ten million "[" costs nothing), and parsed with
/// every key that names an object's machinery (`__proto__`, `constructor`,
/// `prototype`) dropped, at every depth.
pub fn parse_untrusted_json(text: &str) -> Result<Value, String> {
    if get_json_depth(text) > MAX_JSON_DEPTH {
        return Err(NESTED_TOO_DEEP_MESSAGE.to_string());
    }
    let mut value: Value =
        serde_json::from_str(text).map_err(|_| NOT_VALID_JSON_MESSAGE.to_string())?;
    drop_object_keys(&mut value);
    Ok(value)
}

/// The keys `OBJECT_KEYS` names, taken out of every object in `value`.
fn drop_object_keys(value: &mut Value) {
    match value {
        Value::Object(record) => {
            for key in OBJECT_KEYS {
                record.remove(key);
            }
            record.values_mut().for_each(drop_object_keys);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_object_keys),
        _ => {}
    }
}

/// `getJsonDepth`: how deep the objects and arrays of a JSON text are nested,
/// what is inside strings aside. Read byte by byte: every byte that matters
/// is ASCII, and no byte of a character written in more than one is.
pub fn get_json_depth(text: &str) -> usize {
    let mut depth: i64 = 0;
    let mut deepest: i64 = 0;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth -= 1,
            _ => {}
        }
    }
    usize::try_from(deepest).unwrap_or(0)
}

/// `readJsonHeaders`: a backup writes a monitor's headers as a JSON object
/// inside a string. Anything else - not text, not JSON, nested too deep, not
/// an object - is no headers.
fn read_json_headers(value: &Value) -> Vec<HttpCheckHeader> {
    match value {
        Value::String(text) if get_json_depth(text) <= MAX_JSON_DEPTH => headers_of_json(text),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// The metrics page.
// ---------------------------------------------------------------------------

/// `isMetricsPage`: whether a text is Prometheus' exposition of Uptime Kuma's
/// monitors - one of its first lines a status line.
fn is_metrics_page(text: &str) -> bool {
    text.split('\n')
        .take(METRICS_PAGE_SNIFF_LINES)
        .any(|line| trim(line).starts_with(METRIC_LINE_START))
}

/// `nullable`: "null" is how the metrics page writes a label that has no value.
fn nullable(value: &str) -> String {
    if value.is_empty() || value == "null" {
        String::new()
    } else {
        value.to_string()
    }
}

/// `readMetrics`: the monitors of Uptime Kuma's metrics page - each once, from
/// its status lines only, groups left out, checked at OneUptime's default
/// pace, and a push monitor waiting an hour (the page says neither how often
/// nor how long). A page with more monitors than one read keeps stops there,
/// with a note in `notes`.
pub fn read_metrics(
    text: &str,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedMonitor>, String> {
    if text.split('\n').count() > MAX_METRICS_LINES {
        return Err(METRICS_TOO_LONG_MESSAGE.to_string());
    }
    let mut monitors: Vec<ImportedMonitor> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in text.split('\n') {
        let Some(labels) = read_metric_labels(line) else {
            continue;
        };
        let label = |key: &str| labels.get(key).cloned().unwrap_or_default();
        let name = clean_name(&Value::String(label("monitor_name")), "");
        if name.is_empty() {
            continue;
        }
        // 2.x names each monitor's id; 1.x only its name.
        let monitor_id = label("monitor_id");
        let source_id = if monitor_id.is_empty() {
            format!("name:{}", name.to_lowercase())
        } else {
            monitor_id
        };
        if !seen.insert(source_id.clone()) {
            continue;
        }
        let raw = json!({
            "id": source_id,
            "name": name,
            "type": label("monitor_type"),
            "url": nullable(&label("monitor_url")),
            "hostname": nullable(&label("monitor_hostname")),
            "port": nullable(&label("monitor_port"))
        });
        if as_string(field(&raw, "type")).to_lowercase() == "group" {
            continue;
        }
        let Some(mut monitor) = to_monitor(&raw) else {
            continue;
        };
        if monitor.monitor_type.as_deref() == Some("Incoming Request") {
            monitor.heartbeat_timeout_seconds = Some(UNKNOWN_HEARTBEAT_SECONDS);
        }
        monitors.push(monitor);
        if monitors.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            notes.push(note_with(
                NoteCode::ReadLimitReached,
                [
                    ("kind", NoteValue::from(Kind::Monitor.as_str())),
                    ("limit", NoteValue::from(TOOL_IMPORT_MAX_RECORDS_PER_KIND)),
                ],
            ));
            break;
        }
    }
    Ok(monitors)
}

/// `readMetricLabels`: the labels of one `monitor_status{...} value` line,
/// read character by character (a label value may hold an escaped quote, a
/// comma or a brace), or none for any other line, or one that is not whole.
/// A label named after an object's machinery is dropped.
pub fn read_metric_labels(line: &str) -> Option<BTreeMap<String, String>> {
    let rest = trim(line).strip_prefix(METRIC_LINE_START)?;
    let text: Vec<char> = rest.chars().collect();
    let at = |index: usize| text.get(index).copied();
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut index: usize = 0;
    while index < text.len() {
        // The label's name, up to "=".
        let mut name = String::new();
        while let Some(c) = at(index).filter(|c| *c != '=' && *c != '}') {
            name.push(c);
            index += 1;
        }
        if at(index) == Some('}') {
            return Some(labels);
        }
        // The "=".
        index += 1;
        if at(index) != Some('"') {
            return None;
        }
        // The opening quote.
        index += 1;
        let mut value = String::new();
        let mut is_closed = false;
        while let Some(c) = at(index) {
            if c == '\\' {
                if let Some(next) = at(index + 1) {
                    value.push(if next == 'n' { '\n' } else { next });
                    index += 2;
                    continue;
                }
            }
            if c == '"' {
                is_closed = true;
                index += 1;
                break;
            }
            value.push(c);
            index += 1;
        }
        if !is_closed {
            return None;
        }
        // What is left of the comma between two labels.
        let trimmed = trim(&name);
        let key = trim(trimmed.strip_prefix(',').unwrap_or(trimmed));
        if !key.is_empty() && !OBJECT_KEYS.contains(&key) {
            labels.insert(key.to_string(), value);
        }
        // A comma before the next label, or the closing brace.
        while matches!(at(index), Some(',' | ' ')) {
            index += 1;
        }
        if at(index) == Some('}') {
            return Some(labels);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The uploaded file's name.
// ---------------------------------------------------------------------------

/// `cleanUploadFileName` (`ToolImportRunExecutor`): the name of an uploaded
/// file, as the page shows it back - without the folders a browser may put
/// before it, without anything that is not a printable character, and cut to
/// `TOOL_IMPORT_MAX_FILE_NAME_LENGTH`, counted in UTF-16 code units as
/// JavaScript counts them. A character the cut would halve is left out whole,
/// where JavaScript keeps half of it. A value that is not text is "".
pub fn clean_upload_file_name(value: &str) -> String {
    let name = without_folders(value);
    let printable: String = PRINTABLE
        .as_ref()
        .map(|printable| {
            printable
                .find_iter(name)
                .map(|run| &name[run.range()])
                .collect()
        })
        .unwrap_or_default();
    let mut units: usize = 0;
    let cut: String = trim(&printable)
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= TOOL_IMPORT_MAX_FILE_NAME_LENGTH
        })
        .collect();
    trim(&cut).to_string()
}

/// `value.replace(/^.*[\\/]/, "")`: everything up to the last slash or
/// backslash taken off, when one comes before the first line break -
/// JavaScript's `.` stops at one, and the match must start at the beginning.
fn without_folders(value: &str) -> &str {
    let first_line = value
        .find(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map_or(value, |end| &value[..end]);
    first_line
        .rfind(['/', '\\'])
        .map_or(value, |at| &value[at + 1..])
}

/// What `NOT_PRINTABLE` (`/[^\p{L}\p{N}\p{P}\p{Zs}\p{S}]+/gu`) leaves of an
/// uploaded file's name: letters, numbers, punctuation, spaces and symbols of
/// any script. Controls, format characters, marks, line breaks, private use
/// and unassigned characters go.
static PRINTABLE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}\p{P}\p{Zs}\p{S}]+").ok());

#[cfg(test)]
mod tests {
    //! Node's `UptimeKumaAdapter.test.ts`, case by case, against its recorded
    //! files (`uptime_kuma_fixtures`): what each monitor type becomes, that no
    //! secret in the backup comes out, and that a file that is too big, too
    //! deep, malformed, not Uptime Kuma's, or shaped to reach an object's
    //! machinery is refused or read harmlessly. Then `cleanUploadFileName`'s
    //! cases of `ToolImportRunExecutor.test.ts`.

    use super::*;
    use crate::tool_import::adapters::uptime_kuma_fixtures::{
        kuma_backup, kuma_backup_text, kuma_id, kuma_monitors, with_fields, KUMA_METRICS_1,
        KUMA_METRICS_2, KUMA_SECRETS,
    };
    use crate::tool_import::types::ImportedStatusCodeRange;
    use std::error::Error;

    type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    fn now() -> TestResult<DateTime<Utc>> {
        Ok(DateTime::parse_from_rfc3339("2026-10-08T12:00:00Z")?.with_timezone(&Utc))
    }

    fn read_named(content: &str, file_name: &str) -> TestResult<ToolImportSnapshot> {
        Ok(read_file(content, file_name, now()?)?)
    }

    fn read(content: &str) -> TestResult<ToolImportSnapshot> {
        read_named(content, "backup.json")
    }

    /// The words a refused file is refused with.
    fn refusal(content: &str) -> TestResult<String> {
        match read_file(content, "backup.json", now()?) {
            Ok(_) => Err("The file was read, not refused.".into()),
            Err(message) => Ok(message),
        }
    }

    fn monitor_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> TestResult<&'a ImportedMonitor> {
        snapshot
            .monitors
            .iter()
            .find(|monitor| monitor.source_id == id)
            .ok_or_else(|| format!("No monitor {id}").into())
    }

    /// The recorded backup, as Uptime Kuma writes it.
    fn backup_text() -> TestResult<String> {
        Ok(kuma_backup_text(kuma_monitors())?)
    }

    fn range(from: i64, to: i64) -> ImportedStatusCodeRange {
        ImportedStatusCodeRange { from, to }
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    fn labels(pairs: &[(&str, &str)]) -> Option<BTreeMap<String, String>> {
        Some(headers(pairs))
    }

    // ---- A backup.

    #[test]
    fn every_monitor_once_in_the_backups_order_then_the_certificate_monitors_groups_and_records_that_are_not_monitors_left_out(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        assert_eq!(snapshot.source, ToolImportSource::UptimeKuma);
        assert_eq!(snapshot.read_at, "2026-10-08T12:00:00.000Z");
        // The file's name stands for the account.
        assert_eq!(snapshot.account_name.as_deref(), Some("backup.json"));
        let ids: Vec<&str> = snapshot
            .monitors
            .iter()
            .map(|monitor| monitor.source_id.as_str())
            .collect();
        let mut expected: Vec<String> = [
            "home",
            "orders",
            "checkout",
            "errorFree",
            "health",
            "database",
            "gateway",
            "mail",
            "backup",
            "support",
            "container",
            "inverted",
            "paused",
            "admin",
        ]
        .into_iter()
        .map(kuma_id)
        .collect();
        expected.push(format!("{}:certificate", kuma_id("home")));
        assert_eq!(ids, expected);
        assert_eq!(snapshot.notes, Vec::new());
        Ok(())
    }

    #[test]
    fn an_http_monitor_keeps_its_codes_its_description_and_that_it_does_not_follow_redirects_a_faster_pace_is_said(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let expected = ImportedMonitor {
            source_id: kuma_id("home"),
            name: "Home page".to_string(),
            description: Some("The front page".to_string()),
            source_type: "http".to_string(),
            monitor_type: Some("Website".to_string()),
            destination: Some("https://example.com".to_string()),
            http_method: Some("GET".to_string()),
            follow_redirects: Some(false),
            timeout_seconds: Some(48.0),
            interval_seconds: Some(30.0),
            accepted_status_codes: Some(vec![range(200, 299), range(301, 301)]),
            is_paused: false,
            notes: vec![note_with(
                NoteCode::MonitorIntervalChanged,
                [
                    ("every", NoteValue::from(30_i64)),
                    ("oneUptimeEvery", NoteValue::from(60_i64)),
                ],
            )],
            ..ImportedMonitor::default()
        };
        assert_eq!(monitor_of(&snapshot, &kuma_id("home"))?, &expected);
        Ok(())
    }

    #[test]
    fn a_monitor_that_warns_before_its_certificate_expires_gets_an_ssl_certificate_monitor(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let certificate = monitor_of(&snapshot, &format!("{}:certificate", kuma_id("home")))?;
        assert_eq!(certificate.name, "Home page certificate");
        assert_eq!(certificate.monitor_type.as_deref(), Some("SSL Certificate"));
        assert_eq!(
            certificate.destination.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(certificate.interval_seconds, Some(3600.0));
        Ok(())
    }

    #[test]
    fn a_post_with_headers_is_an_api_monitor_its_secret_header_left_out_and_its_long_wait_said(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let orders = monitor_of(&snapshot, &kuma_id("orders"))?;
        assert_eq!(orders.monitor_type.as_deref(), Some("API"));
        assert_eq!(orders.http_method.as_deref(), Some("POST"));
        assert_eq!(orders.request_headers, Some(headers(&[("X-Team", "shop")])));
        assert_eq!(orders.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert_eq!(
            orders.notes,
            vec![
                note_with(
                    NoteCode::MonitorHeaderLeftOut,
                    [("header", NoteValue::from("Authorization"))],
                ),
                note_with(
                    NoteCode::MonitorTimeoutShortened,
                    [("timeout", NoteValue::from(90_i64))],
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_body_comes_over_as_uptime_kuma_sends_it_json_as_json_a_form_and_xml_as_written_under_their_content_type(
    ) -> TestResult {
        let base = json!({
            "type": "http",
            "url": "https://api.example.com/submit",
            "method": "POST",
            "active": true,
            "interval": 60,
            "retryInterval": 60,
            "maxretries": 0,
            "timeout": 48,
            "upsideDown": false,
            "maxredirects": 10,
            "accepted_statuscodes": ["200-299"],
            "headers": null,
            "tags": [],
            "notificationIDList": {}
        });
        let snapshot = read(&kuma_backup_text(vec![
            with_fields(
                base.clone(),
                json!({ "id": 101, "name": "Form", "body": "user=ops&remember=1", "httpBodyEncoding": "form" }),
            ),
            with_fields(
                base.clone(),
                json!({
                    "id": 102,
                    "name": "SOAP",
                    "body": "<soap:Envelope><soap:Body><Ping/></soap:Body></soap:Envelope>",
                    "httpBodyEncoding": "xml"
                }),
            ),
            // Its own Content-Type is the one Uptime Kuma sends: its headers win.
            with_fields(
                base.clone(),
                json!({
                    "id": 103,
                    "name": "SOAP 1.2",
                    "body": "<Ping/>",
                    "httpBodyEncoding": "XML",
                    "headers": r#"{"content-type":"application/soap+xml"}"#
                }),
            ),
            // A form that reads as JSON is still sent as written.
            with_fields(
                base.clone(),
                json!({ "id": 104, "name": "Form of JSON", "body": r#"{"a": 1}"#, "httpBodyEncoding": "form" }),
            ),
            with_fields(
                base.clone(),
                json!({ "id": 105, "name": "JSON", "body": r#"{"a": 1}"#, "httpBodyEncoding": "json" }),
            ),
            with_fields(
                base.clone(),
                json!({ "id": 106, "name": "Unset", "body": "[1, 2]", "httpBodyEncoding": null }),
            ),
            // An encoding Uptime Kuma does not know: read as any body is.
            with_fields(
                base,
                json!({ "id": 107, "name": "Other", "body": "plain", "httpBodyEncoding": "constructor" }),
            ),
        ])?)?;

        let form = monitor_of(&snapshot, "101")?;
        assert_eq!(form.monitor_type.as_deref(), Some("API"));
        assert_eq!(form.request_body.as_deref(), Some("user=ops&remember=1"));
        assert_eq!(form.request_body_format.as_deref(), Some("text"));
        assert_eq!(
            form.request_headers,
            Some(headers(&[(
                "Content-Type",
                "application/x-www-form-urlencoded"
            )]))
        );
        let soap = monitor_of(&snapshot, "102")?;
        assert_eq!(
            soap.request_body.as_deref(),
            Some("<soap:Envelope><soap:Body><Ping/></soap:Body></soap:Envelope>")
        );
        assert_eq!(soap.request_body_format.as_deref(), Some("text"));
        assert_eq!(
            soap.request_headers,
            Some(headers(&[("Content-Type", "text/xml; charset=utf-8")]))
        );
        assert_eq!(
            monitor_of(&snapshot, "103")?.request_headers,
            Some(headers(&[("content-type", "application/soap+xml")]))
        );
        let form_of_json = monitor_of(&snapshot, "104")?;
        assert_eq!(form_of_json.request_body.as_deref(), Some(r#"{"a": 1}"#));
        assert_eq!(form_of_json.request_body_format.as_deref(), Some("text"));
        let as_json = monitor_of(&snapshot, "105")?;
        assert_eq!(as_json.request_body.as_deref(), Some(r#"{"a":1}"#));
        assert_eq!(as_json.request_body_format, None);
        assert_eq!(
            monitor_of(&snapshot, "106")?.request_body.as_deref(),
            Some("[1,2]")
        );
        let other = monitor_of(&snapshot, "107")?;
        assert_eq!(other.request_body.as_deref(), Some("plain"));
        assert_eq!(other.request_body_format.as_deref(), Some("text"));
        assert_eq!(other.request_headers, None);

        for source_id in ["101", "102", "103", "104", "105", "106", "107"] {
            assert_eq!(
                monitor_of(&snapshot, source_id)?.notes,
                Vec::new(),
                "{source_id}"
            );
        }
        Ok(())
    }

    #[test]
    fn keyword_monitors_look_for_the_word_or_for_it_missing_a_json_query_is_an_api_monitor_without_its_query(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        assert_eq!(
            monitor_of(&snapshot, &kuma_id("checkout"))?.keyword,
            Some(ImportedKeyword {
                value: "Pay now".to_string(),
                is_present: true,
                is_case_sensitive: true,
            })
        );
        assert_eq!(
            monitor_of(&snapshot, &kuma_id("errorFree"))?.keyword,
            Some(ImportedKeyword {
                value: "Exception".to_string(),
                is_present: false,
                is_case_sensitive: true,
            })
        );
        let health = monitor_of(&snapshot, &kuma_id("health"))?;
        assert_eq!(health.source_type, "json-query");
        assert_eq!(health.monitor_type.as_deref(), Some("API"));
        assert_eq!(health.notes, vec![note(NoteCode::MonitorAssertionsLeftOut)]);
        Ok(())
    }

    #[test]
    fn port_ping_and_dns_monitors_keep_their_host_port_record_type_and_server() -> TestResult {
        let snapshot = read(&backup_text()?)?;
        assert_eq!(
            monitor_of(&snapshot, &kuma_id("database"))?,
            &ImportedMonitor {
                source_id: kuma_id("database"),
                name: "Database".to_string(),
                source_type: "port".to_string(),
                monitor_type: Some("Port".to_string()),
                destination: Some("db.example.com".to_string()),
                port: Some(5432),
                timeout_seconds: Some(10.0),
                interval_seconds: Some(300.0),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        let gateway = monitor_of(&snapshot, &kuma_id("gateway"))?;
        assert_eq!(gateway.monitor_type.as_deref(), Some("Ping"));
        assert_eq!(gateway.destination.as_deref(), Some("10.0.0.1"));
        assert_eq!(gateway.interval_seconds, Some(60.0));
        let mail = monitor_of(&snapshot, &kuma_id("mail"))?;
        assert_eq!(mail.monitor_type.as_deref(), Some("DNS"));
        assert_eq!(mail.destination.as_deref(), Some("example.com"));
        assert_eq!(mail.dns_record_type.as_deref(), Some("MX"));
        assert_eq!(mail.dns_server.as_deref(), Some("1.1.1.1"));
        Ok(())
    }

    #[test]
    fn a_push_monitor_waits_its_interval_and_every_retry_and_gets_a_new_address_a_manual_monitor_stays_manual(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let backup = monitor_of(&snapshot, &kuma_id("backup"))?;
        assert_eq!(backup.monitor_type.as_deref(), Some("Incoming Request"));
        // A day, then two retries ten minutes apart.
        assert_eq!(
            backup.heartbeat_timeout_seconds,
            Some(86400.0 + 2.0 * 600.0)
        );
        assert_eq!(
            backup.notes,
            vec![note(NoteCode::MonitorNewHeartbeatAddress)]
        );
        let support = monitor_of(&snapshot, &kuma_id("support"))?;
        assert_eq!(support.monitor_type.as_deref(), Some("Manual"));
        assert_eq!(support.notes, Vec::new());
        Ok(())
    }

    #[test]
    fn docker_and_upside_down_monitors_are_named_as_left_out_a_paused_one_comes_over_paused(
    ) -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let container = monitor_of(&snapshot, &kuma_id("container"))?;
        assert_eq!(container.source_type, "Docker");
        assert_eq!(container.monitor_type, None);
        let inverted = monitor_of(&snapshot, &kuma_id("inverted"))?;
        assert_eq!(inverted.monitor_type, None);
        assert_eq!(
            inverted.destination.as_deref(),
            Some("https://old.example.com")
        );
        assert_eq!(
            inverted.skip_reason,
            Some(note(NoteCode::MonitorUpsideDown))
        );
        let paused = monitor_of(&snapshot, &kuma_id("paused"))?;
        assert!(paused.is_paused);
        assert_eq!(paused.notes, vec![note(NoteCode::MonitorPaused)]);
        Ok(())
    }

    #[test]
    fn no_password_token_or_push_key_in_the_backup_comes_out_a_sign_in_is_said() -> TestResult {
        let snapshot = read(&backup_text()?)?;
        let everything = serde_json::to_string(&snapshot)?;
        for secret in KUMA_SECRETS {
            assert!(!everything.contains(secret), "{secret}");
        }
        assert_eq!(
            monitor_of(&snapshot, &kuma_id("admin"))?.notes,
            vec![note(NoteCode::MonitorSignInLeftOut)]
        );
        Ok(())
    }

    #[test]
    fn a_file_saved_with_a_byte_order_mark_reads_the_same() -> TestResult {
        let plain = read(&backup_text()?)?;
        let marked = read(&format!("\u{feff}{}", backup_text()?))?;
        assert_eq!(marked.monitors, plain.monitors);
        Ok(())
    }

    #[test]
    fn a_backup_with_more_monitors_than_one_read_collects_stops_at_the_limit_and_says_so(
    ) -> TestResult {
        let many: Vec<Value> = (0..TOOL_IMPORT_MAX_RECORDS_PER_KIND + 5)
            .map(|index| {
                json!({
                    "id": index + 1,
                    "name": format!("Site {}", index + 1),
                    "type": "ping",
                    "hostname": format!("10.0.{}.{}", index / 250, index % 250),
                    "interval": 60,
                    "active": true
                })
            })
            .collect();
        let snapshot = read(&serde_json::to_string(&kuma_backup(many))?)?;
        assert_eq!(snapshot.monitors.len(), TOOL_IMPORT_MAX_RECORDS_PER_KIND);
        assert_eq!(
            snapshot.notes,
            vec![note_with(
                NoteCode::ReadLimitReached,
                [
                    ("kind", NoteValue::from("Monitor")),
                    ("limit", NoteValue::from(TOOL_IMPORT_MAX_RECORDS_PER_KIND)),
                ],
            )]
        );
        Ok(())
    }

    // ---- A file it must not trust.

    #[test]
    fn a_file_larger_than_an_import_reads_is_refused_before_it_is_read() -> TestResult {
        let padding = " ".repeat(TOOL_IMPORT_MAX_UPLOAD_BYTES);
        assert_eq!(
            refusal(&format!("{}{padding}", backup_text()?))?,
            "This file is larger than 10 MB, which is more than an import reads."
        );
        Ok(())
    }

    #[test]
    fn the_size_is_counted_in_bytes_not_characters() -> TestResult {
        // Three bytes each in UTF-8: just over the limit in bytes, a third of it in characters.
        let wide = "\u{20ac}".repeat(TOOL_IMPORT_MAX_UPLOAD_BYTES.div_ceil(3) + 1);
        assert_eq!(
            refusal(&format!(r#"{{"monitorList":[],"pad":"{wide}"}}"#))?,
            "This file is larger than 10 MB, which is more than an import reads."
        );
        Ok(())
    }

    #[test]
    fn json_that_is_not_valid_is_refused_with_a_plain_message() -> TestResult {
        assert_eq!(
            refusal(r#"{"monitorList": [ {"id": 1, "#)?,
            "This file is not an Uptime Kuma backup: it is not valid JSON."
        );
        Ok(())
    }

    #[test]
    fn json_nested_deeper_than_a_backup_ever_is_is_refused_before_it_is_parsed() -> TestResult {
        let deep = format!(
            r#"{{"monitorList":{}{}}}"#,
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert_eq!(
            refusal(&deep)?,
            "This file is not an Uptime Kuma backup: it is nested deeper than a backup is."
        );
        // A million brackets cost one pass, not a stack.
        assert_eq!(
            refusal(&format!(r#"{{"a":{}"#, "[".repeat(1_000_000)))?,
            "This file is not an Uptime Kuma backup: it is nested deeper than a backup is."
        );
        Ok(())
    }

    #[test]
    fn brackets_inside_strings_do_not_count_as_nesting() {
        assert_eq!(get_json_depth(r#"{"a":"[[[[[[{{{{\"]]]"}"#), 1);
        assert_eq!(get_json_depth(r#"[{"a":[1,2]}]"#), 3);
        assert_eq!(get_json_depth(""), 0);
    }

    #[test]
    fn a_json_file_that_is_not_a_backup_is_refused() -> TestResult {
        assert_eq!(
            refusal(r#"{"version":"1.23.0","notificationList":[]}"#)?,
            "This file is not an Uptime Kuma backup: it has no list of monitors."
        );
        assert_eq!(
            refusal(r#"{"monitorList":{"0":{"id":1}}}"#)?,
            "This file is not an Uptime Kuma backup: it has no list of monitors."
        );
        Ok(())
    }

    #[test]
    fn a_file_that_is_neither_a_backup_nor_a_metrics_page_is_refused() -> TestResult {
        for content in [
            "id,name,url\n1,Home,https://example.com",
            r#"[{"id":1,"type":"http"}]"#,
            "<html><body>Uptime Kuma</body></html>",
            "monitor_status 1",
        ] {
            assert_eq!(
                refusal(content)?,
                "This is not an Uptime Kuma backup or metrics file. Upload the JSON file Settings > Backup > Export gives, or the page /metrics shows.",
                "{content}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_backup_with_no_monitors_or_only_groups_is_refused() -> TestResult {
        assert_eq!(
            refusal(&serde_json::to_string(&kuma_backup(Vec::new()))?)?,
            "This Uptime Kuma file has no monitors in it."
        );
        assert_eq!(
            refusal(&serde_json::to_string(&kuma_backup(vec![json!({
                "id": 1,
                "name": "Production",
                "type": "group"
            })]))?)?,
            "This Uptime Kuma file has no monitors in it."
        );
        Ok(())
    }

    #[test]
    fn keys_that_name_an_objects_machinery_are_dropped_and_nothing_reaches_a_prototype(
    ) -> TestResult {
        let hostile = r#"{
          "__proto__": { "polluted": "top" },
          "constructor": { "prototype": { "polluted": "constructor" } },
          "monitorList": [
            {
              "id": 1,
              "name": "Home page",
              "type": "http",
              "url": "https://example.com",
              "__proto__": { "polluted": "monitor", "type": "docker" },
              "headers": "{\"__proto__\": {\"polluted\": \"header\"}, \"X-Team\": \"shop\"}"
            }
          ]
        }"#;
        let snapshot = read(hostile)?;
        let monitor = monitor_of(&snapshot, "1")?;
        assert_eq!(monitor.source_type, "http");
        assert_eq!(monitor.monitor_type.as_deref(), Some("API"));
        // Only the header itself: nothing of the machinery's.
        assert_eq!(
            monitor.request_headers,
            Some(headers(&[("X-Team", "shop")]))
        );

        // Nothing but the keys that are data is kept, at any depth.
        assert_eq!(
            parse_untrusted_json(
                r#"{"__proto__":{"a":1},"constructor":1,"prototype":2,"kept":3}"#
            )?,
            json!({ "kept": 3 })
        );
        assert_eq!(
            parse_untrusted_json(r#"[{"kept":{"prototype":{"a":1},"b":2}}]"#)?,
            json!([{ "kept": { "b": 2 } }])
        );
        Ok(())
    }

    #[test]
    fn headers_that_are_not_a_json_object_or_nested_too_deep_are_read_as_none() -> TestResult {
        let snapshot = read(&serde_json::to_string(&kuma_backup(vec![
            json!({
                "id": 1,
                "name": "Broken headers",
                "type": "http",
                "url": "https://example.com",
                "headers": "X-Team: shop"
            }),
            json!({
                "id": 2,
                "name": "Deep headers",
                "type": "http",
                "url": "https://example.com",
                "headers": format!(
                    r#"{{"a":{}{}}}"#,
                    "[".repeat(MAX_JSON_DEPTH + 2),
                    "]".repeat(MAX_JSON_DEPTH + 2)
                )
            }),
        ]))?)?;
        for source_id in ["1", "2"] {
            let monitor = monitor_of(&snapshot, source_id)?;
            assert_eq!(
                monitor.monitor_type.as_deref(),
                Some("Website"),
                "{source_id}"
            );
            assert_eq!(monitor.request_headers, None, "{source_id}");
        }
        Ok(())
    }

    #[test]
    fn names_are_one_line_and_cut_to_the_column_descriptions_are_cut_too() -> TestResult {
        let snapshot = read(&serde_json::to_string(&kuma_backup(vec![json!({
            "id": 1,
            "name": format!("Line one\nline two\t{}", "x".repeat(300)),
            "description": "d".repeat(2000),
            "type": "ping",
            "hostname": "10.0.0.1"
        })]))?)?;
        let monitor = monitor_of(&snapshot, "1")?;
        assert!(
            monitor.name.starts_with("Line one line two x"),
            "{}",
            monitor.name
        );
        assert_eq!(monitor.name.chars().count(), 100);
        assert_eq!(
            monitor
                .description
                .as_deref()
                .map(|description| description.chars().count()),
            Some(500)
        );
        Ok(())
    }

    // ---- A metrics page.

    #[test]
    fn every_monitor_once_by_name_from_the_status_lines_only_groups_left_out_checked_at_oneuptimes_default_pace(
    ) -> TestResult {
        let snapshot = read_named(KUMA_METRICS_1, "metrics.txt")?;
        let found: Vec<(&str, &str, Option<&str>)> = snapshot
            .monitors
            .iter()
            .map(|monitor| {
                (
                    monitor.source_id.as_str(),
                    monitor.name.as_str(),
                    monitor.monitor_type.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                ("name:home page", "Home page", Some("Website")),
                ("name:database", "Database", Some("Port")),
                ("name:gateway", "Gateway", Some("Ping")),
                (
                    "name:nightly backup",
                    "Nightly backup",
                    Some("Incoming Request")
                ),
                (
                    r#"name:shop "eu", {main}"#,
                    r#"Shop "EU", {main}"#,
                    Some("Website")
                ),
                ("name:worker container", "Worker container", None),
            ]
        );
        assert_eq!(
            snapshot.notes,
            vec![note(NoteCode::MonitorsFromMetricsFile)]
        );
        assert_eq!(snapshot.account_name.as_deref(), Some("metrics.txt"));
        Ok(())
    }

    #[test]
    fn addresses_hosts_and_ports_are_read_null_is_no_value() -> TestResult {
        let snapshot = read(KUMA_METRICS_1)?;
        let home = monitor_of(&snapshot, "name:home page")?;
        assert_eq!(home.destination.as_deref(), Some("https://example.com"));
        // The page does not say how often: OneUptime's default pace.
        assert_eq!(home.interval_seconds, None);
        let database = monitor_of(&snapshot, "name:database")?;
        assert_eq!(database.destination.as_deref(), Some("db.example.com"));
        assert_eq!(database.port, Some(5432));
        // A push monitor's interval is not on the page: it waits an hour.
        assert_eq!(
            monitor_of(&snapshot, "name:nightly backup")?.heartbeat_timeout_seconds,
            Some(3600.0)
        );
        Ok(())
    }

    #[test]
    fn uptime_kuma_2_names_each_monitors_id_so_two_monitors_with_one_name_both_come() -> TestResult
    {
        let snapshot = read(KUMA_METRICS_2)?;
        let found: Vec<(&str, Option<&str>)> = snapshot
            .monitors
            .iter()
            .map(|monitor| (monitor.source_id.as_str(), monitor.destination.as_deref()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("1", Some("https://example.com")),
                ("2", Some("https://example.com/copy")),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_metrics_page_longer_than_uptime_kuma_ever_writes_is_refused() -> TestResult {
        // Well under the size limit: one monitor line, then empty lines.
        let long = format!(
            r#"monitor_status{{monitor_name="A",monitor_type="ping",monitor_hostname="10.0.0.1"}} 1{}x"#,
            "\n".repeat(MAX_METRICS_LINES)
        );
        assert_eq!(
            refusal(&long)?,
            "This metrics file is longer than an Uptime Kuma metrics page can be."
        );
        Ok(())
    }

    #[test]
    fn a_metrics_page_with_no_monitor_lines_in_reach_is_refused() -> TestResult {
        assert_eq!(
            refusal("# HELP monitor_status Monitor Status\n# TYPE monitor_status gauge\n")?,
            "This is not an Uptime Kuma backup or metrics file. Upload the JSON file Settings > Backup > Export gives, or the page /metrics shows."
        );
        Ok(())
    }

    // ---- `readMetricLabels`.

    #[test]
    fn reads_each_label_unescaping_quotes_backslashes_and_line_breaks() {
        assert_eq!(
            read_metric_labels(
                r#"monitor_status{monitor_name="A \"quoted\" \\ name\nnext",monitor_type="http"} 1"#
            ),
            labels(&[
                ("monitor_name", "A \"quoted\" \\ name\nnext"),
                ("monitor_type", "http"),
            ])
        );
    }

    #[test]
    fn a_comma_or_brace_inside_a_value_is_part_of_it() {
        assert_eq!(
            read_metric_labels(r#"monitor_status{monitor_name="a,b}c",monitor_type="ping"} 0"#),
            labels(&[("monitor_name", "a,b}c"), ("monitor_type", "ping")])
        );
    }

    #[test]
    fn other_metrics_and_lines_that_are_not_whole_are_not_read() {
        for line in [
            r#"monitor_response_time{monitor_name="A"} 1"#,
            "# TYPE monitor_status gauge",
            r#"monitor_status{monitor_name="unclosed"#,
            "monitor_status{monitor_name=unquoted} 1",
            r#"monitor_status{monitor_name="A""#,
            "monitor_status{monitor_name",
        ] {
            assert_eq!(read_metric_labels(line), None, "{line}");
        }
    }

    #[test]
    fn an_empty_label_set_is_read_as_none() {
        assert_eq!(read_metric_labels("monitor_status{} 1"), labels(&[]));
    }

    #[test]
    fn a_label_named_after_an_objects_machinery_is_dropped_and_the_labels_have_no_prototype_to_reach(
    ) {
        assert_eq!(
            read_metric_labels(
                r#"monitor_status{__proto__="x",constructor="y",monitor_name="A"} 1"#
            ),
            labels(&[("monitor_name", "A")])
        );
    }

    // ---- `cleanUploadFileName`.

    #[test]
    fn a_files_name_keeps_only_its_name_no_folders_nothing_unprintable_cut_to_length() {
        assert_eq!(
            clean_upload_file_name("C:\\Users\\me\\Downloads\\backup.json"),
            "backup.json"
        );
        assert_eq!(
            clean_upload_file_name("/home/me/kuma\u{0}\u{7}backup.json"),
            "kumabackup.json"
        );
        assert_eq!(
            clean_upload_file_name(&format!("{}.json", "a".repeat(500)))
                .chars()
                .count(),
            TOOL_IMPORT_MAX_FILE_NAME_LENGTH
        );
        // A name that is not text is read as "" by the server.
        assert_eq!(clean_upload_file_name(""), "");
        assert_eq!(
            clean_upload_file_name("../../etc/backup.json"),
            "backup.json"
        );
    }

    #[test]
    fn a_files_name_loses_exactly_what_javascript_does_not_print() {
        // Each as Node's own `cleanUploadFileName` cleans it.
        for (name, cleaned) in [
            // A right-to-left override, a combining mark, a zero-width space.
            ("kuma\u{202e}nosj.json", "kumanosj.json"),
            ("cafe\u{301} backup.json", "cafe backup.json"),
            ("a\u{200b}b.json", "ab.json"),
            // A symbol, letters of any script, a no-break space are printable.
            ("\u{1f4e6} backup.json", "\u{1f4e6} backup.json"),
            (
                "\u{30d0}\u{30c3}\u{30af}\u{30a2}\u{30c3}\u{30d7}.json",
                "\u{30d0}\u{30c3}\u{30af}\u{30a2}\u{30c3}\u{30d7}.json",
            ),
            ("\tmy\u{a0}backup.json ", "my\u{a0}backup.json"),
            // Space of another script is trimmed; private use is not printable.
            ("\u{3000}name.json\u{3000}", "name.json"),
            ("x\u{e000}y.json", "xy.json"),
            // JavaScript's `.` stops at a line break: the folders after one stay.
            ("dir\n/x/y.json", "dir/x/y.json"),
        ] {
            assert_eq!(clean_upload_file_name(name), cleaned, "{name:?}");
        }
        // Cut in UTF-16 code units, as JavaScript counts: 100 emoji of two each.
        assert_eq!(
            clean_upload_file_name(&"\u{1f600}".repeat(150))
                .chars()
                .count(),
            100
        );
        // A character the cut would halve is left out whole.
        let halved = clean_upload_file_name(&format!("a{}", "\u{1f600}".repeat(150)));
        assert_eq!(halved.chars().count(), 100);
        assert_eq!(halved.encode_utf16().count(), 199);
    }

    #[test]
    fn all_unsupported_kuma_types_return_human_readable_names() {
        for (raw, expected) in [
            ("docker", "Docker"),
            ("real-browser", "real browser"),
            ("steam", "Steam game server"),
            ("gamedig", "game server"),
            ("mqtt", "MQTT"),
            ("kafka-producer", "Kafka producer"),
            ("sqlserver", "SQL Server"),
            ("postgres", "PostgreSQL"),
            ("mysql", "MySQL"),
            ("mongodb", "MongoDB"),
            ("radius", "RADIUS"),
            ("redis", "Redis"),
            ("grpc-keyword", "gRPC"),
            ("tailscale-ping", "Tailscale ping"),
            ("rabbitmq", "RabbitMQ"),
            ("snmp", "SNMP"),
            ("smtp", "SMTP"),
            ("system-service", "system service"),
            ("pm2", "PM2"),
        ] {
            assert_eq!(unsupported_type_name(raw), Some(expected));
        }
        assert_eq!(unsupported_type_name("http"), None);
    }
}
