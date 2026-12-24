//! StatusCake (`StatusCakeAdapter`): reads, with an API key from StatusCake's
//! account panel (an import never writes to StatusCake), through StatusCake's
//! API v1 (<https://developers.statuscake.com/api/>):
//!
//! - `GET /v1/uptime?page=&limit=`: uptime checks, an overview each;
//! - `GET /v1/uptime/{id}`: one uptime check's settings (not for a ping
//!   check: its overview is all there is to it);
//! - `GET /v1/ssl?page=&limit=`: SSL certificate checks;
//! - `GET /v1/heartbeat?page=&limit=`: heartbeat checks;
//! - `GET /v1/maintenance-windows?page=&limit=`: maintenance windows, only
//!   counted.
//!
//! Auth is `Authorization: Bearer <key>` against api.statuscake.com. Lists
//! are paged with `page` (from 1) and `limit` (at most 100), and
//! `metadata.page_count` says how many pages there are. A Free account may
//! make 60 requests a minute, so reads are paced at one a second (the
//! catalog).
//!
//! How StatusCake's checks map:
//!
//! - HTTP and HEAD checks are Website monitors (API monitors when they post
//!   data or send headers), with the text the page should (or should not)
//!   contain. StatusCake lists the status codes that raise an alert; every
//!   other code counts as up. One that alerts before its certificate
//!   expires also gets an SSL Certificate monitor.
//! - TCP is Port, PING is Ping, DNS is DNS (without the addresses it
//!   expects, which the preview names); SMTP and SSH are Port monitors on
//!   their port (the preview says OneUptime checks the port only).
//! - SSL checks are SSL Certificate monitors, warning as far ahead as the
//!   first alert; heartbeat checks are Incoming Request monitors.
//!
//! SSL checks, heartbeats and maintenance windows the key or the account's
//! plan may not read are read as none, and a note names each.

use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::monitor_mapping::{
    certificate_monitor_name, headers_of_json, interval_notes, invert_status_code_ranges,
    read_status_code_ranges, to_certificate_monitor, to_http_monitor, to_unsupported_monitor,
    CertificateCheckInput, HttpCheckHeader, HttpCheckInput, UnsupportedCheckInput,
};
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_name, could_not_read,
    create_client, encode_component, field, is_list_not_available, non_zero_number,
    to_fatal_read_error, whole_port, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, NoteCode, NoteValue, ToolImportNote,
    ToolImportOtherList as List, ToolImportResourceKind as Kind, ToolImportSnapshot,
    ToolImportSource, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use ou_config::js::trim;
use serde_json::{Map, Value};

/// The most records one page holds.
const PAGE_SIZE: usize = 100;

const KEY_ADVICE: &str = "Check that you copied the whole key, and that it is an API key from your StatusCake account panel.";

/// What an uptime check's source id starts with: each kind of check is
/// numbered on its own, so their ids may meet.
pub const STATUSCAKE_UPTIME_PREFIX: &str = "uptime-";
/// What an SSL check's source id starts with.
pub const STATUSCAKE_SSL_PREFIX: &str = "ssl-";
/// What a heartbeat check's source id starts with.
pub const STATUSCAKE_HEARTBEAT_PREFIX: &str = "heartbeat-";

/// A check rate of 0 checks constantly: as often as OneUptime can.
const CONSTANT_CHECK_SECONDS: f64 = 60.0;

/// The port a check of `test_type` that names none listens on (`DEFAULT_PORTS`).
fn default_port(test_type: &str) -> Option<i64> {
    match test_type {
        "SMTP" => Some(25),
        "SSH" => Some(22),
        _ => None,
    }
}

/// Reads a StatusCake account.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::StatusCake, String::new());
    let result: Result<(), ReadError> = async {
        context.reading(Kind::Monitor).await;
        let (records, has_more) = read_paged(&mut client, "/v1/uptime").await?;
        let mut monitors: Vec<ImportedMonitor> = Vec::new();
        let mut certificates: Vec<ImportedMonitor> = Vec::new();
        for overview in cap_records(Kind::Monitor, records, &mut snapshot.notes, has_more) {
            let Some(test) = read_uptime_test(&mut client, overview).await? else {
                continue;
            };
            let monitor = to_uptime_monitor(&test);
            if let Some(certificate) = to_certificate(&test, &monitor) {
                certificates.push(certificate);
            }
            monitors.push(monitor);
        }
        let notes = &mut snapshot.notes;
        let ssl_tests = read_optional(&mut client, "/v1/ssl", List::SslCheck, notes).await?;
        let heartbeats =
            read_optional(&mut client, "/v1/heartbeat", List::HeartbeatCheck, notes).await?;
        // The uptime checks, then the heartbeats, then the SSL checks, then
        // the certificates the uptime checks watch.
        monitors.extend(heartbeats.iter().filter_map(to_heartbeat_monitor));
        monitors.extend(ssl_tests.iter().filter_map(to_ssl_monitor));
        monitors.extend(certificates);
        snapshot.monitors = monitors;
        let path = "/v1/maintenance-windows";
        let windows = read_optional(&mut client, path, List::MaintenanceWindow, notes)
            .await?
            .len();
        if windows > 0 {
            notes.push(note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(windows))],
            ));
        }
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "StatusCake", KEY_ADVICE))?;
    snapshot.read_at = crate::tool_import::schedule_rules::iso(
        DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now),
    );
    Ok(snapshot)
}

/// `asRecord`: an object as it is, anything else an empty one.
fn as_record(value: &Value) -> Value {
    if value.is_object() {
        value.clone()
    } else {
        Value::Object(Map::new())
    }
}

/// `readPaged`: every record of a list - `page` (from 1) and `limit` in,
/// `data` and `metadata.page_count` out. It stops at the last page, at an
/// empty one, and once it holds the records one read collects: the flag then
/// says there were more, for `cap_records`' note.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut page: u32 = 1;
    loop {
        let body = client
            .get_json(
                path,
                &[("page", page.to_string()), ("limit", PAGE_SIZE.to_string())],
            )
            .await?;
        let data = as_array(field(&body, "data"));
        records.extend(data.iter().map(as_record));
        // No page count (or 0) is one page.
        let page_count = as_number(field(field(&body, "metadata"), "page_count"))
            .filter(|count| *count != 0.0)
            .unwrap_or(1.0);
        if data.is_empty() || f64::from(page) >= page_count {
            return Ok((records, false));
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            return Ok((records, true));
        }
        page = page.saturating_add(1);
    }
}

/// `readUptimeTest`: one uptime check with its settings. A ping check's
/// overview says all there is to it; any other check's settings are read on
/// their own, one request each, and laid over its overview. None for a check
/// without an id, or one deleted since the list was read.
async fn read_uptime_test(
    client: &mut ToolImportHttpClient,
    overview: Value,
) -> Result<Option<Value>, ReadError> {
    let id = as_string(field(&overview, "id"));
    if id.is_empty() {
        return Ok(None);
    }
    if as_string(field(&overview, "test_type")).to_uppercase() == "PING" {
        return Ok(Some(overview));
    }
    let body = match client
        .get_json(&format!("/v1/uptime/{}", encode_component(&id)), &[])
        .await
    {
        Ok(body) => body,
        Err(error) if error.kind == HttpErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::Http(error)),
    };
    let mut test = overview;
    if let (Value::Object(test_fields), Value::Object(own_settings)) =
        (&mut test, field(&body, "data"))
    {
        for (key, value) in own_settings {
            test_fields.insert(key.clone(), value.clone());
        }
    }
    Ok(Some(test))
}

/// `readOptional`: a list the key or the account's plan may not read (a 402,
/// 403 or 404) is an empty one, and a note says that it was left out. Anything
/// else stops the read.
async fn read_optional(
    client: &mut ToolImportHttpClient,
    path: &str,
    list: List,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<Value>, ReadError> {
    match read_paged(client, path).await {
        Ok((records, _)) => Ok(records),
        Err(error) if is_list_not_available(&error) => {
            notes.push(could_not_read(list.as_str()));
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

/// What every uptime check has, whatever its type.
#[derive(Debug)]
struct Check {
    source_id: String,
    name: String,
    source_type: String,
    interval_seconds: Option<f64>,
    is_paused: bool,
}

/// `toUptimeMonitor`: what an uptime check - its overview, with its own
/// settings laid over it - becomes.
pub fn to_uptime_monitor(test: &Value) -> ImportedMonitor {
    let id = as_string(field(test, "id"));
    let test_type = as_string(field(test, "test_type")).to_uppercase();
    let address = as_string(field(test, "website_url"));
    let fallback_name = if address.is_empty() {
        format!("Check {id}")
    } else {
        address.clone()
    };
    let interval_seconds = match as_number(field(test, "check_rate")) {
        Some(0.0) => Some(CONSTANT_CHECK_SECONDS),
        rate => rate,
    };
    let check = Check {
        source_id: format!("{STATUSCAKE_UPTIME_PREFIX}{id}"),
        name: clean_name(field(test, "name"), &fallback_name),
        source_type: test_type.clone(),
        interval_seconds,
        is_paused: as_boolean(field(test, "paused"), false),
    };
    match test_type.as_str() {
        "HTTP" | "HEAD" => to_web_monitor(test, check, address),
        "PING" => plain_monitor(check, "Ping", to_host(&address)),
        "TCP" | "SMTP" | "SSH" => {
            let mut monitor = plain_monitor(check, "Port", to_host(&address));
            monitor.port = read_port(field(test, "port"), &test_type);
            monitor.timeout_seconds = non_zero_number(field(test, "timeout"));
            if test_type != "TCP" {
                monitor.notes.push(note_with(
                    NoteCode::MonitorChecksPortOnly,
                    [("protocol", NoteValue::from(&test_type))],
                ));
            }
            monitor
        }
        "DNS" => {
            let mut monitor = plain_monitor(check, "DNS", to_host(&address));
            let server = as_string(field(test, "dns_server"));
            if !server.is_empty() {
                monitor.dns_server = Some(server);
            }
            if !as_array(field(test, "dns_ips")).is_empty() {
                monitor.notes.push(note(NoteCode::MonitorDnsAnswersLeftOut));
            }
            monitor
        }
        _ => {
            let source_type = if check.source_type.is_empty() {
                "unknown".to_string()
            } else {
                check.source_type
            };
            to_unsupported_monitor(UnsupportedCheckInput {
                source_id: check.source_id,
                name: check.name,
                source_type,
                destination: (!address.is_empty()).then_some(address),
                skip_reason: None,
            })
        }
    }
}

/// `toWebMonitor`: an HTTP or HEAD check, as a Website or API monitor up on
/// every status code StatusCake does not alert on.
fn to_web_monitor(test: &Value, check: Check, url: String) -> ImportedMonitor {
    let post_body = as_string(field(test, "post_body"));
    let post_raw = as_string(field(test, "post_raw"));
    let find_string = as_string(field(test, "find_string"));
    // The codes that raise an alert; every other code counts as up.
    let alerting = read_status_code_ranges(as_array(field(test, "status_codes")));
    let body = [post_body, post_raw]
        .into_iter()
        .find(|text| !text.is_empty());
    let method = if check.source_type == "HEAD" {
        "HEAD"
    } else if body.is_some() {
        "POST"
    } else {
        "GET"
    };
    let keyword = (!find_string.is_empty()).then(|| ImportedKeyword {
        value: find_string,
        is_present: !as_boolean(field(test, "do_not_find"), false),
        is_case_sensitive: true,
    });
    to_http_monitor(HttpCheckInput {
        source_id: check.source_id,
        name: check.name,
        source_type: check.source_type,
        url,
        method: Some(method.to_string()),
        headers: read_headers(field(test, "custom_header")),
        body,
        follow_redirects: Some(as_boolean(field(test, "follow_redirects"), false)),
        timeout_seconds: non_zero_number(field(test, "timeout")),
        interval_seconds: check.interval_seconds,
        accepted_status_codes: if alerting.is_empty() {
            Vec::new()
        } else {
            invert_status_code_ranges(&alerting)
        },
        keyword,
        is_paused: check.is_paused,
        ..HttpCheckInput::default()
    })
}

/// `readHeaders`: `custom_header` - a JSON object, written as a string (or
/// the object itself) - as the headers a check sends, in the order its JSON
/// gives them, each value as text. Text that is not JSON, or JSON that is not
/// an object, sends none.
fn read_headers(value: &Value) -> Vec<HttpCheckHeader> {
    match value {
        Value::String(text) => headers_of_json(text),
        Value::Object(record) => record
            .iter()
            .map(|(name, header_value)| HttpCheckHeader {
                name: name.clone(),
                value: as_string(header_value),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `plainMonitor`: a check OneUptime makes with its type, its host and its
/// pace, and nothing else of the check's.
fn plain_monitor(check: Check, monitor_type: &str, destination: String) -> ImportedMonitor {
    let mut notes = interval_notes(check.interval_seconds);
    if check.is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    ImportedMonitor {
        source_id: check.source_id,
        name: check.name,
        source_type: check.source_type,
        monitor_type: Some(monitor_type.to_string()),
        destination: Some(destination),
        interval_seconds: check.interval_seconds,
        is_paused: check.is_paused,
        notes,
        ..ImportedMonitor::default()
    }
}

/// The port a TCP, SMTP or SSH check checks: its own (`asNumber(port) ||`),
/// else the one its protocol listens on. A port that is not a whole number
/// is none - not its protocol's.
fn read_port(value: &Value, test_type: &str) -> Option<i64> {
    match non_zero_number(value) {
        Some(port) => whole_port(port),
        None => default_port(test_type),
    }
}

/// `toCertificate`: an SSL Certificate monitor for an HTTP check that alerts
/// before its certificate expires.
fn to_certificate(test: &Value, monitor: &ImportedMonitor) -> Option<ImportedMonitor> {
    let destination = monitor
        .destination
        .as_deref()
        .filter(|destination| !destination.is_empty())?;
    // `enable_ssl_alert` itself true, not a word for it.
    let alerts_before_expiry = matches!(field(test, "enable_ssl_alert"), Value::Bool(true));
    let is_web_monitor = matches!(monitor.monitor_type.as_deref(), Some("Website" | "API"));
    if !(alerts_before_expiry && is_web_monitor) {
        return None;
    }
    to_certificate_monitor(CertificateCheckInput {
        source_id: monitor.source_id.clone(),
        name: monitor.name.clone(),
        url: destination.to_string(),
        warning_days: None,
        interval_seconds: monitor.interval_seconds,
        is_paused: monitor.is_paused,
    })
}

/// `toSslMonitor`: an SSL check, as an SSL Certificate monitor warning as far
/// ahead as its first alert. None for a check without an id.
pub fn to_ssl_monitor(test: &Value) -> Option<ImportedMonitor> {
    let id = as_string(field(test, "id"));
    let address = as_string(field(test, "website_url"));
    // A certificate is read over https, whether or not the address says so.
    let url = if address.is_empty() || url_scheme_length(&address).is_some() {
        address
    } else {
        format!("https://{address}")
    };
    if id.is_empty() {
        return None;
    }
    let is_paused = as_boolean(field(test, "paused"), false);
    let interval_seconds = non_zero_number(field(test, "check_rate"));
    let mut notes = interval_notes(interval_seconds);
    if is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    let host = to_host(&url);
    let label = if host.is_empty() {
        format!("SSL check {id}")
    } else {
        host
    };
    Some(ImportedMonitor {
        source_id: format!("{STATUSCAKE_SSL_PREFIX}{id}"),
        name: certificate_monitor_name(&label),
        source_type: "SSL".to_string(),
        monitor_type: Some("SSL Certificate".to_string()),
        destination: Some(url),
        interval_seconds,
        certificate_expiry_warning_days: as_array(field(test, "alert_at"))
            .iter()
            .filter_map(as_number)
            .filter(|days| *days > 0.0)
            .reduce(f64::max),
        is_paused,
        notes,
        ..ImportedMonitor::default()
    })
}

/// `toHeartbeatMonitor`: a heartbeat check, as an Incoming Request monitor
/// that waits its period. None for a check without an id.
pub fn to_heartbeat_monitor(test: &Value) -> Option<ImportedMonitor> {
    let id = as_string(field(test, "id"));
    if id.is_empty() {
        return None;
    }
    let is_paused = as_boolean(field(test, "paused"), false);
    let period = non_zero_number(field(test, "period"));
    let mut notes = vec![note(NoteCode::MonitorNewHeartbeatAddress)];
    if is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    Some(ImportedMonitor {
        source_id: format!("{STATUSCAKE_HEARTBEAT_PREFIX}{id}"),
        name: clean_name(field(test, "name"), &format!("Heartbeat {id}")),
        source_type: "heartbeat".to_string(),
        monitor_type: Some("Incoming Request".to_string()),
        interval_seconds: period,
        heartbeat_timeout_seconds: period,
        is_paused,
        notes,
        ..ImportedMonitor::default()
    })
}

/// `toHost`: the host of a check's address, whether it was written as a URL
/// or not: no scheme, path or port ("ssh://bastion.example.com:22/" is
/// "bastion.example.com"). An IPv6 address keeps its colons.
pub fn to_host(address: &str) -> String {
    let host = without_path_and_after(without_url_scheme(trim(address)));
    // "host:port" with one colon (`^([^:]+):\d{1,5}$`): an IPv6 address has more.
    match host.split_once(':') {
        Some((name, port))
            if !name.is_empty()
                && (1..=5).contains(&port.len())
                && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name.to_string()
        }
        _ => host.to_string(),
    }
}

/// How long the scheme a text starts with is, with its "://" (`URL_SCHEME`:
/// `^[a-z][a-z0-9+.-]*:\/\/`, in any case); none when it starts with none.
fn url_scheme_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if !bytes.first()?.is_ascii_alphabetic() {
        return None;
    }
    let scheme = 1 + bytes
        .iter()
        .skip(1)
        .take_while(|&&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
        .count();
    text.get(scheme..)?.starts_with("://").then_some(scheme + 3)
}

/// `text` without the scheme it starts with.
fn without_url_scheme(text: &str) -> &str {
    url_scheme_length(text)
        .and_then(|length| text.get(length..))
        .unwrap_or(text)
}

/// `text` up to its first "/", "?" or "#" with no line break after it
/// (`PATH_AND_AFTER`: `[/?#].*$`, whose `.` crosses no line break): the
/// address without its path, query and fragment.
fn without_path_and_after(text: &str) -> &str {
    text.char_indices()
        .find(|&(index, c)| {
            matches!(c, '/' | '?' | '#')
                && text
                    .get(index + 1..)
                    .is_some_and(|rest| !rest.contains(is_js_line_terminator))
        })
        .and_then(|(index, _)| text.get(..index))
        .unwrap_or(text)
}

/// JavaScript's line terminators: what a regular expression's `.` never matches.
fn is_js_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    //! The adapter against a fixture StatusCake account in API v1's
    //! documented shapes (Node's `StatusCakeAdapter.test.ts`): what each
    //! uptime test type, SSL check and heartbeat becomes - the status codes
    //! StatusCake alerts on turned into the codes that count as up - and how
    //! it reads: only api.statuscake.com, a second apart, page by page, a
    //! check's settings read only where the overview is not all of it.
    //! Nothing here reaches a real StatusCake.

    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        self, json_status, json_with_headers, FixtureApi, RecordingPacer,
    };
    use crate::tool_import::adapters::status_cake_fixtures::{
        status_cake_api, status_cake_error, status_cake_page, status_cake_uptime,
        BACKUP_HEARTBEAT_ID, BASTION_ID, CERTIFICATE_ID, DATABASE_ID, DOCS_ID, ERROR_FREE_ID,
        GATEWAY_ID, HOME_ID, MAIL_ID, NAMES_ID, ORDERS_ID, PUSH_ID, SHOP_CERTIFICATE_ID,
        STATUSCAKE_KEY,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, STATUSCAKE_HOST};
    use crate::tool_import::types::ImportedStatusCodeRange;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `Date.parse("2026-10-08T12:00:00Z")`.
    const NOW_MS: i64 = 1_791_460_800_000;

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::StatusCake,
            credentials: ToolImportCredentials {
                api_key: STATUSCAKE_KEY.to_string(),
                ..ToolImportCredentials::default()
            },
            region: String::new(),
        }
    }

    /// Reads `api`, and hands back what was read and the clock it waited on.
    async fn read_with(
        api: &Arc<FixtureApi>,
    ) -> Result<(ToolImportSnapshot, Arc<RecordingPacer>), String> {
        let (context, pacer) = fixture_api::context(api, NOW_MS);
        let snapshot = read(&settings(), &context)
            .await
            .map_err(|error| error.message().to_string())?;
        Ok((snapshot, pacer))
    }

    /// Reads the whole fixture account.
    async fn read_account() -> Result<ToolImportSnapshot, String> {
        Ok(read_with(&status_cake_api()).await?.0)
    }

    fn monitor_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> Result<&'a ImportedMonitor, String> {
        snapshot
            .monitors
            .iter()
            .find(|monitor| monitor.source_id == id)
            .ok_or_else(|| format!("No monitor {id}"))
    }

    fn ids_of(monitors: &[ImportedMonitor]) -> Vec<String> {
        monitors
            .iter()
            .map(|monitor| monitor.source_id.clone())
            .collect()
    }

    fn uptime(id: &str) -> String {
        format!("uptime-{id}")
    }

    fn range(from: i64, to: i64) -> ImportedStatusCodeRange {
        ImportedStatusCodeRange { from, to }
    }

    fn header_left_out(name: &str) -> ToolImportNote {
        note_with(
            NoteCode::MonitorHeaderLeftOut,
            [("header", NoteValue::from(name))],
        )
    }

    fn checks_port_only(protocol: &str) -> ToolImportNote {
        note_with(
            NoteCode::MonitorChecksPortOnly,
            [("protocol", NoteValue::from(protocol))],
        )
    }

    // ---- What a StatusCake account becomes.

    #[tokio::test]
    async fn uptime_checks_then_heartbeats_then_ssl_checks_then_the_certificates_uptime_checks_watch(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(snapshot.source, ToolImportSource::StatusCake);
        let mut expected: Vec<String> = status_cake_uptime()
            .iter()
            .map(|test| uptime(&as_string(field(test, "id"))))
            .collect();
        expected.extend([
            format!("heartbeat-{BACKUP_HEARTBEAT_ID}"),
            format!("ssl-{CERTIFICATE_ID}"),
            format!("ssl-{SHOP_CERTIFICATE_ID}"),
            format!("{}:certificate", uptime(HOME_ID)),
        ]);
        assert_eq!(ids_of(&snapshot.monitors), expected);
        assert_eq!(
            snapshot.notes,
            vec![note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(1_usize))],
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_http_check_is_a_website_monitor_up_on_every_code_statuscake_does_not_alert_on(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(
            monitor_of(&snapshot, &uptime(HOME_ID))?,
            &ImportedMonitor {
                source_id: uptime(HOME_ID),
                name: "Home page".into(),
                source_type: "HTTP".into(),
                monitor_type: Some("Website".into()),
                destination: Some("https://example.com".into()),
                http_method: Some("GET".into()),
                follow_redirects: Some(true),
                timeout_seconds: Some(15.0),
                interval_seconds: Some(300.0),
                accepted_status_codes: Some(vec![
                    range(100, 403),
                    range(405, 499),
                    range(501, 501),
                    range(505, 599),
                ]),
                keyword: Some(ImportedKeyword {
                    value: "Welcome".into(),
                    is_present: true,
                    is_case_sensitive: true,
                }),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_http_check_that_alerts_before_its_certificate_expires_also_gets_an_ssl_certificate_monitor(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let id = format!("{}:certificate", uptime(HOME_ID));
        assert_eq!(
            monitor_of(&snapshot, &id)?,
            &ImportedMonitor {
                source_id: id.clone(),
                name: "Home page certificate".into(),
                source_type: "certificate".into(),
                monitor_type: Some("SSL Certificate".into()),
                destination: Some("https://example.com".into()),
                interval_seconds: Some(3600.0),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_posts_raw_json_is_an_api_monitor_its_custom_headers_read_from_their_json_a_secret_one_left_out(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let orders = monitor_of(&snapshot, &uptime(ORDERS_ID))?;
        assert_eq!(orders.monitor_type.as_deref(), Some("API"));
        assert_eq!(orders.http_method.as_deref(), Some("POST"));
        assert_eq!(
            orders.request_headers,
            Some(BTreeMap::from([("X-Team".to_string(), "shop".to_string())]))
        );
        assert_eq!(orders.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert_eq!(orders.follow_redirects, Some(false));
        assert_eq!(orders.interval_seconds, Some(60.0));
        // No status codes listed: OneUptime's own every 2xx and 3xx.
        assert_eq!(orders.accepted_status_codes, None);
        assert_eq!(orders.notes, vec![header_left_out("X-Auth-Token")]);
        assert!(!serde_json::to_string(orders)?.contains("orders-secret"));
        Ok(())
    }

    #[tokio::test]
    async fn a_head_check_stays_a_head_a_check_rate_of_0_is_as_often_as_oneuptime_checks_paused_stays_paused(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let docs = monitor_of(&snapshot, &uptime(DOCS_ID))?;
        assert_eq!(docs.source_type, "HEAD");
        assert_eq!(docs.monitor_type.as_deref(), Some("Website"));
        assert_eq!(docs.http_method.as_deref(), Some("HEAD"));
        assert_eq!(docs.interval_seconds, Some(60.0));
        assert!(docs.is_paused);
        assert_eq!(docs.notes, vec![note(NoteCode::MonitorPaused)]);
        Ok(())
    }

    #[tokio::test]
    async fn text_the_page_must_not_contain_is_looked_for_missing() -> TestResult {
        let snapshot = read_account().await?;
        let error_free = monitor_of(&snapshot, &uptime(ERROR_FREE_ID))?;
        assert_eq!(
            error_free.keyword,
            Some(ImportedKeyword {
                value: "Exception".into(),
                is_present: false,
                is_case_sensitive: true,
            })
        );
        assert_eq!(error_free.interval_seconds, Some(1800.0));
        assert!(error_free.notes.is_empty(), "{:?}", error_free.notes);
        Ok(())
    }

    #[tokio::test]
    async fn ping_tcp_smtp_and_ssh_checks_keep_their_host_and_port_the_mail_and_shell_protocols_are_checked_as_a_port(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let gateway = monitor_of(&snapshot, &uptime(GATEWAY_ID))?;
        assert_eq!(gateway.monitor_type.as_deref(), Some("Ping"));
        assert_eq!(gateway.destination.as_deref(), Some("10.0.0.1"));
        assert_eq!(
            gateway.notes,
            vec![note_with(
                NoteCode::MonitorIntervalChanged,
                [
                    ("every", NoteValue::from(30_i64)),
                    ("oneUptimeEvery", NoteValue::from(60_i64)),
                ],
            )]
        );
        let database = monitor_of(&snapshot, &uptime(DATABASE_ID))?;
        assert_eq!(database.source_type, "TCP");
        assert_eq!(database.monitor_type.as_deref(), Some("Port"));
        assert_eq!(database.destination.as_deref(), Some("db.example.com"));
        assert_eq!(database.port, Some(5432));
        assert_eq!(database.timeout_seconds, Some(10.0));
        assert!(database.notes.is_empty(), "{:?}", database.notes);
        let mail = monitor_of(&snapshot, &uptime(MAIL_ID))?;
        assert_eq!(mail.source_type, "SMTP");
        assert_eq!(mail.port, Some(25));
        assert_eq!(mail.notes, vec![checks_port_only("SMTP")]);
        let bastion = monitor_of(&snapshot, &uptime(BASTION_ID))?;
        assert_eq!(bastion.source_type, "SSH");
        assert_eq!(bastion.destination.as_deref(), Some("bastion.example.com"));
        assert_eq!(bastion.port, Some(2222));
        assert_eq!(bastion.notes, vec![checks_port_only("SSH")]);
        Ok(())
    }

    #[tokio::test]
    async fn a_dns_check_asks_the_server_it_names_and_says_its_expected_addresses_stay_behind(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let names = monitor_of(&snapshot, &uptime(NAMES_ID))?;
        assert_eq!(names.monitor_type.as_deref(), Some("DNS"));
        assert_eq!(names.destination.as_deref(), Some("example.com"));
        assert_eq!(names.dns_server.as_deref(), Some("8.8.8.8"));
        assert_eq!(names.notes, vec![note(NoteCode::MonitorDnsAnswersLeftOut)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_test_type_the_import_does_not_know_is_named_as_left_out() -> TestResult {
        let snapshot = read_account().await?;
        let push = monitor_of(&snapshot, &uptime(PUSH_ID))?;
        assert_eq!(push.source_type, "PUSH");
        assert_eq!(push.monitor_type, None);
        Ok(())
    }

    #[tokio::test]
    async fn an_ssl_check_warns_as_far_ahead_as_its_first_alert_one_written_without_https_is_read_over_https(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let certificate = format!("ssl-{CERTIFICATE_ID}");
        assert_eq!(
            monitor_of(&snapshot, &certificate)?,
            &ImportedMonitor {
                source_id: certificate.clone(),
                name: "example.com certificate".into(),
                source_type: "SSL".into(),
                monitor_type: Some("SSL Certificate".into()),
                destination: Some("https://example.com".into()),
                interval_seconds: Some(86_400.0),
                certificate_expiry_warning_days: Some(30.0),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        let shop = format!("ssl-{SHOP_CERTIFICATE_ID}");
        assert_eq!(
            monitor_of(&snapshot, &shop)?,
            &ImportedMonitor {
                source_id: shop.clone(),
                name: "shop.example.com certificate".into(),
                source_type: "SSL".into(),
                monitor_type: Some("SSL Certificate".into()),
                destination: Some("https://shop.example.com".into()),
                interval_seconds: Some(3600.0),
                is_paused: true,
                notes: vec![note(NoteCode::MonitorPaused)],
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_heartbeat_waits_its_period_and_says_it_gets_a_new_address() -> TestResult {
        let snapshot = read_account().await?;
        let backup = format!("heartbeat-{BACKUP_HEARTBEAT_ID}");
        assert_eq!(
            monitor_of(&snapshot, &backup)?,
            &ImportedMonitor {
                source_id: backup.clone(),
                name: "Nightly backup".into(),
                source_type: "heartbeat".into(),
                monitor_type: Some("Incoming Request".into()),
                interval_seconds: Some(86_400.0),
                heartbeat_timeout_seconds: Some(86_400.0),
                is_paused: false,
                notes: vec![note(NoteCode::MonitorNewHeartbeatAddress)],
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[test]
    fn a_host_is_read_out_of_an_address_written_any_way() {
        assert_eq!(
            to_host("ssh://bastion.example.com:2222/"),
            "bastion.example.com"
        );
        assert_eq!(to_host(" db.example.com:5432 "), "db.example.com");
        assert_eq!(to_host("https://example.com/path?x=1#y"), "example.com");
        assert_eq!(to_host("10.0.0.1"), "10.0.0.1");
        // An IPv6 address keeps its colons.
        assert_eq!(to_host("2001:db8::1"), "2001:db8::1");
    }

    // ---- How it reads.

    #[tokio::test]
    async fn only_api_statuscake_com_the_key_as_a_bearer_header_one_request_a_second() -> TestResult
    {
        let api = status_cake_api();
        let (_, pacer) = read_with(&api).await?;
        let urls = api.urls();
        assert!(!urls.is_empty());
        assert!(
            urls.iter()
                .all(|url| url.host_str() == Some(STATUSCAKE_HOST)),
            "{urls:?}"
        );
        let bearer = format!("Bearer {STATUSCAKE_KEY}");
        let requests = api.requests();
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && *value == bearer)));
        assert_eq!(pacer.waits(), vec![1000; requests.len().saturating_sub(1)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_checks_overview_is_all_of_it_every_other_checks_settings_are_read_once(
    ) -> TestResult {
        let api = status_cake_api();
        read_with(&api).await?;
        assert!(api.calls_to(&format!("/v1/uptime/{GATEWAY_ID}")).is_empty());
        for id in [HOME_ID, ORDERS_ID, DATABASE_ID, NAMES_ID] {
            assert_eq!(api.calls_to(&format!("/v1/uptime/{id}")).len(), 1, "{id}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn lists_are_read_page_by_page_up_to_the_page_count() -> TestResult {
        let api = status_cake_api();
        let tests = status_cake_uptime();
        api.route_with_query(
            "/v1/uptime",
            &[("page", "1")],
            vec![fixture_api::json(status_cake_page(&tests[..2], 2, 1))],
        )
        .route_with_query(
            "/v1/uptime",
            &[("page", "2")],
            vec![fixture_api::json(status_cake_page(&tests[4..5], 2, 2))],
        );
        let (snapshot, _) = read_with(&api).await?;
        let pages: Vec<(Option<String>, Option<String>)> = api
            .calls_to("/v1/uptime")
            .iter()
            .map(|url| {
                (
                    FixtureApi::query_of(url, "page"),
                    FixtureApi::query_of(url, "limit"),
                )
            })
            .collect();
        assert_eq!(
            pages,
            vec![
                (Some("1".to_string()), Some("100".to_string())),
                (Some("2".to_string()), Some("100".to_string())),
            ]
        );
        let uptime_checks: Vec<String> = ids_of(&snapshot.monitors)
            .into_iter()
            .filter(|id| id.starts_with("uptime-"))
            .collect();
        assert_eq!(
            uptime_checks,
            vec![
                uptime(HOME_ID),
                uptime(ORDERS_ID),
                uptime(GATEWAY_ID),
                format!("{}:certificate", uptime(HOME_ID)),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_deleted_while_reading_is_left_out_and_the_rest_still_come() -> TestResult {
        let api = status_cake_api();
        api.route(
            &format!("/v1/uptime/{DATABASE_ID}"),
            vec![json_status(status_cake_error("Not found"), 404)],
        );
        let (snapshot, _) = read_with(&api).await?;
        let ids = ids_of(&snapshot.monitors);
        assert!(!ids.contains(&uptime(DATABASE_ID)), "{ids:?}");
        assert!(ids.contains(&uptime(MAIL_ID)), "{ids:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_key_stops_the_read_with_what_to_check() -> TestResult {
        let api = status_cake_api();
        api.route(
            "/v1/uptime",
            vec![json_status(status_cake_error("Unauthorized"), 401)],
        );
        let (context, _) = fixture_api::context(&api, NOW_MS);
        let Err(error) = read(&settings(), &context).await else {
            return Err("a refused key should stop the read".into());
        };
        assert!(matches!(error, ReadError::Read(_)), "{error:?}");
        assert_eq!(
            error.message(),
            "StatusCake did not accept the API key. Check that you copied the whole key, and that it is an API key from your StatusCake account panel."
        );
        Ok(())
    }

    #[tokio::test]
    async fn ssl_checks_heartbeats_and_maintenance_windows_the_plan_does_not_have_are_named(
    ) -> TestResult {
        let api = status_cake_api();
        api.route(
            "/v1/ssl",
            vec![json_status(status_cake_error("Forbidden"), 403)],
        )
        .route(
            "/v1/heartbeat",
            vec![json_status(status_cake_error("Not found"), 404)],
        )
        .route(
            "/v1/maintenance-windows",
            vec![json_status(status_cake_error("Forbidden"), 403)],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert_eq!(
            snapshot.notes,
            [
                List::SslCheck,
                List::HeartbeatCheck,
                List::MaintenanceWindow,
            ]
            .map(|list| could_not_read(list.as_str()))
        );
        // The uptime checks, and the certificate one of them watches.
        assert_eq!(snapshot.monitors.len(), status_cake_uptime().len() + 1);
        Ok(())
    }

    #[tokio::test]
    async fn told_to_slow_down_it_waits_as_long_as_asked_and_tries_again() -> TestResult {
        let api = status_cake_api();
        api.route(
            "/v1/ssl",
            vec![
                json_with_headers(
                    status_cake_error("Too many requests"),
                    429,
                    &[("retry-after", "20")],
                ),
                fixture_api::json(status_cake_page(&[], 1, 1)),
            ],
        );
        let (_, pacer) = read_with(&api).await?;
        assert_eq!(api.calls_to("/v1/ssl").len(), 2);
        assert!(pacer.waits().contains(&20_000), "{:?}", pacer.waits());
        Ok(())
    }

    // ---- What Node's JavaScript decided, kept.

    #[test]
    fn custom_headers_keep_the_order_their_json_gives_them_and_text_that_is_no_object_sends_none() {
        let header = |name: &str, value: &str| HttpCheckHeader {
            name: name.to_string(),
            value: value.to_string(),
        };
        // A key given twice keeps its first place and its last value.
        assert_eq!(
            read_headers(&json!(
                r#"{"X-Session":"a","Authorization":"b","X-Team":"c","X-Session":"d"}"#
            )),
            vec![
                header("X-Session", "d"),
                header("Authorization", "b"),
                header("X-Team", "c"),
            ]
        );
        // A value that is not text is sent as JSON writes it.
        assert_eq!(
            read_headers(&json!({ "X-Retries": 3 })),
            vec![header("X-Retries", "3")]
        );
        for nothing in [json!(""), json!("not json"), json!("[1, 2]"), json!(7)] {
            assert!(read_headers(&nothing).is_empty(), "{nothing}");
        }
        // So the headers left out are named in the check's own order.
        let monitor = to_uptime_monitor(&json!({
            "id": "1",
            "test_type": "HTTP",
            "website_url": "https://example.com",
            "custom_header": r#"{"X-Session":"a","Authorization":"b"}"#,
        }));
        assert_eq!(
            monitor.notes,
            vec![
                header_left_out("X-Session"),
                header_left_out("Authorization"),
            ]
        );
    }

    #[test]
    fn a_port_is_the_checks_own_else_its_protocols_and_one_that_is_no_whole_number_is_none() {
        let port_of = |test: Value| to_uptime_monitor(&test).port;
        assert_eq!(
            port_of(json!({ "id": "1", "test_type": "SSH", "website_url": "h", "port": "2200" })),
            Some(2200)
        );
        assert_eq!(
            port_of(json!({ "id": "1", "test_type": "SSH", "website_url": "h", "port": 0 })),
            Some(22)
        );
        assert_eq!(
            port_of(json!({ "id": "1", "test_type": "TCP", "website_url": "h" })),
            None
        );
        assert_eq!(
            port_of(json!({ "id": "1", "test_type": "SMTP", "website_url": "h", "port": 25.5 })),
            None
        );
    }

    #[test]
    fn a_check_without_a_name_address_or_id_is_named_as_node_named_it() {
        let check = to_uptime_monitor(&json!({ "id": 9, "test_type": "tcp" }));
        assert_eq!(check.name, "Check 9");
        assert_eq!(check.source_type, "TCP");
        assert_eq!(check.destination.as_deref(), Some(""));
        let unknown =
            to_uptime_monitor(&json!({ "id": "10", "website_url": "https://example.com" }));
        assert_eq!(unknown.source_type, "unknown");
        assert_eq!(unknown.monitor_type, None);
        assert_eq!(unknown.destination.as_deref(), Some("https://example.com"));
        let certificate = to_ssl_monitor(&json!({ "id": "6003" }));
        assert_eq!(
            certificate.as_ref().map(|monitor| monitor.name.as_str()),
            Some("SSL check 6003 certificate")
        );
        assert_eq!(
            certificate.and_then(|monitor| monitor.destination),
            Some(String::new())
        );
        assert_eq!(
            to_ssl_monitor(&json!({ "website_url": "example.com" })),
            None
        );
        assert_eq!(to_heartbeat_monitor(&json!({ "name": "Ghost" })), None);
        assert_eq!(
            to_heartbeat_monitor(&json!({ "id": 7002 })).map(|monitor| monitor.name),
            Some("Heartbeat 7002".to_string())
        );
    }
}
