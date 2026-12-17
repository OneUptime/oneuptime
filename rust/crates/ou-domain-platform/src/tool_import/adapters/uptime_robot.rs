//! UptimeRobot (`UptimeRobotAdapter`): reads, with an API key from
//! Integrations & API > API (the Read-only API key is enough - an import never
//! writes to UptimeRobot), through UptimeRobot's v3 REST API
//! (<https://uptimerobot.com/api/v3/>):
//!
//! - `GET /v3/user/me`: the account, for the preview's title;
//! - `GET /v3/monitors?limit=&cursor=`: monitors;
//! - `GET /v3/psps?limit=&cursor=`: public status pages;
//! - `GET /v3/maintenance-windows?limit=&cursor=`: maintenance windows, only
//!   counted.
//!
//! Auth is `Authorization: Bearer <key>` against api.uptimerobot.com. Lists
//! are cursor paged: `limit` (at most 200) and `cursor` - the last item's id -
//! in, `nextLink` out (null on the last page). The next link itself is never
//! followed: the cursor is sent to the same fixed path. A Free account may
//! make ten requests a minute, so reads are paced at one every six seconds
//! (the catalog).
//!
//! How UptimeRobot's ideas map:
//!
//! - HTTP and Keyword monitors are Website monitors (API monitors when they
//!   send headers or a body), with the same status codes for "up" and the
//!   keyword where it should be. One that warns before its certificate
//!   expires also gets an SSL Certificate monitor.
//! - Ping and Port monitors are Ping and Port monitors; a Port monitor that
//!   alerts while its port is open is the other way round from OneUptime's,
//!   and is left out.
//! - Heartbeat monitors are Incoming Request monitors, down once no ping has
//!   come for the interval and its grace period.
//! - DNS and API monitors are DNS and API monitors, without the answers and
//!   assertions they check (named in the preview).
//! - UDP, visual comparison and dependency monitors have no OneUptime monitor
//!   that does the same, and are named as left out.
//! - A public status page shows the same monitors - all of them, those it
//!   names, or those carrying its tags.

use crate::tool_import::http::{ReadError, ToolImportHttpClient};
use crate::tool_import::monitor_mapping::{
    interval_notes, read_status_code_ranges, to_certificate_monitor, to_http_monitor,
    to_unsupported_monitor, write_form_fields, CertificateCheckInput, HttpCheckHeader,
    HttpCheckInput, UnsupportedCheckInput, FORM_BODY_CONTENT_TYPE,
};
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_name, create_client, field,
    non_zero_number, optional_list, to_fatal_read_error, whole_port, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, ImportedStatusPage,
    ImportedStatusPageResource, NoteCode, NoteValue, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use serde_json::Value;

/// The most records one page holds.
const PAGE_SIZE: usize = 200;

const KEY_ADVICE: &str = "Check that you copied the whole key, and that it is the account's Main or Read-only API key from Integrations & API, not a monitor-specific one.";

// UptimeRobot's monitor types.
const TYPE_HTTP: &str = "HTTP";
const TYPE_KEYWORD: &str = "KEYWORD";
const TYPE_PING: &str = "PING";
const TYPE_PORT: &str = "PORT";
const TYPE_HEARTBEAT: &str = "HEARTBEAT";
const TYPE_DNS: &str = "DNS";
const TYPE_API: &str = "API";

/// `keywordCaseType`: 0 is case sensitive, 1 is not.
const KEYWORD_CASE_INSENSITIVE: f64 = 1.0;

/// The record types a DNS monitor looks up (`DnsRecordType`).
const DNS_RECORD_TYPES: [&str; 10] = [
    "A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "PTR", "SRV", "CAA",
];

/// The words the preview uses for the types OneUptime has no monitor for
/// (`UNSUPPORTED_TYPE_NAMES`).
fn unsupported_type_name(monitor_type: &str) -> Option<&'static str> {
    match monitor_type {
        "UDP" => Some("UDP"),
        "VISUAL_COMPARISON" => Some("visual comparison"),
        "DEPENDENCY" => Some("dependency"),
        _ => None,
    }
}

/// Reads an UptimeRobot account.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::UptimeRobot, String::new());
    let result: Result<(), ReadError> = async {
        let user = client.get_json("/v3/user/me", &[]).await?;
        let email = as_string(field(&user, "email"));
        snapshot.account_name = (!email.is_empty()).then_some(email);

        context.reading(Kind::Monitor).await;
        let (records, has_more) = read_paged(&mut client, "/v3/monitors").await?;
        let raw_monitors = cap_records(Kind::Monitor, records, &mut snapshot.notes, has_more);
        snapshot.monitors = to_monitors(&raw_monitors);

        context.reading(Kind::StatusPage).await;
        let status_pages = read_status_pages(&mut client, &raw_monitors, &mut snapshot.notes).await;
        snapshot.status_pages = optional_list(Kind::StatusPage, &mut snapshot.notes, status_pages)?;

        let windows = count_maintenance_windows(&mut client).await;
        if windows > 0 {
            snapshot.notes.push(note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(windows))],
            ));
        }
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "UptimeRobot", KEY_ADVICE))?;
    snapshot.read_at = crate::tool_import::schedule_rules::iso(
        DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now),
    );
    Ok(snapshot)
}

/// `readPaged`: every record of a cursor-paged list - `limit` and `cursor`
/// (the last record's id) in, `data` and `nextLink` out. It stops at the last
/// page, at a page that comes back empty or does not move the cursor on, and
/// once it holds the records one read collects: the flag then says there were
/// more, for `cap_records`' note.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut query = vec![("limit", PAGE_SIZE.to_string())];
        if let Some(cursor) = &cursor {
            query.push(("cursor", cursor.clone()));
        }
        let body = client.get_json(path, &query).await?;
        let page = as_array(field(&body, "data"));
        records.extend(page.iter().cloned());
        let last_id = page
            .last()
            .map(|last| as_string(field(last, "id")))
            .unwrap_or_default();
        if page.is_empty()
            || as_string(field(&body, "nextLink")).is_empty()
            || last_id.is_empty()
            || cursor.as_deref() == Some(last_id.as_str())
        {
            return Ok((records, false));
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            return Ok((records, true));
        }
        cursor = Some(last_id);
    }
}

/// The public status pages, each with the monitors it shows.
async fn read_status_pages(
    client: &mut ToolImportHttpClient,
    raw_monitors: &[Value],
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedStatusPage>, ReadError> {
    let (records, has_more) = read_paged(client, "/v3/psps").await?;
    let pages: Vec<ImportedStatusPage> = records
        .iter()
        .map(|psp| to_status_page(psp, raw_monitors))
        .collect();
    Ok(cap_records(Kind::StatusPage, pages, notes, has_more))
}

/// `countMaintenanceWindows`: how many there are. Only a count, for a note: a
/// list the key may not read - or that fails in any other way - says nothing.
async fn count_maintenance_windows(client: &mut ToolImportHttpClient) -> usize {
    read_paged(client, "/v3/maintenance-windows")
        .await
        .map_or(0, |(records, _)| records.len())
}

/// `toMonitors`: every monitor, and an SSL Certificate monitor after the ones
/// that warn before their certificate expires - last, so the plan's room goes
/// to the checks first.
pub fn to_monitors(raw_monitors: &[Value]) -> Vec<ImportedMonitor> {
    let mut monitors = Vec::new();
    let mut certificates = Vec::new();
    for raw in raw_monitors {
        let Some(monitor) = to_monitor(raw) else {
            continue;
        };
        if let Some(certificate) = to_certificate(raw, &monitor) {
            certificates.push(certificate);
        }
        monitors.push(monitor);
    }
    monitors.extend(certificates);
    monitors
}

/// `toMonitor`: what one of UptimeRobot's monitors becomes; none for a
/// monitor with no id.
pub fn to_monitor(raw: &Value) -> Option<ImportedMonitor> {
    let source_id = as_string(field(raw, "id"));
    if source_id.is_empty() {
        return None;
    }
    let monitor_type = as_string(field(raw, "type")).to_uppercase();
    let name = clean_name(field(raw, "friendlyName"), &format!("Monitor {source_id}"));
    let url = as_string(field(raw, "url"));
    let interval_seconds = non_zero_number(field(raw, "interval"));
    let is_paused = as_string(field(raw, "status")).to_uppercase() == "PAUSED";
    let monitor = match monitor_type.as_str() {
        TYPE_HTTP | TYPE_KEYWORD | TYPE_API => to_web_monitor(WebCheck {
            raw,
            source_id,
            name,
            monitor_type: &monitor_type,
            url,
            interval_seconds,
            is_paused,
        }),
        TYPE_PING => simple_monitor(SimpleCheck {
            source_id,
            name,
            source_type: "ping",
            monitor_type: "Ping",
            destination: url,
            interval_seconds,
            is_paused,
            is_checked: true,
        }),
        TYPE_PORT => {
            if as_string(field(raw, "portAlertCondition")).to_uppercase() == "OPEN" {
                return Some(to_unsupported_monitor(UnsupportedCheckInput {
                    source_id,
                    name,
                    source_type: "port".to_string(),
                    destination: Some(url),
                    skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
                }));
            }
            let mut monitor = simple_monitor(SimpleCheck {
                source_id,
                name,
                source_type: "port",
                monitor_type: "Port",
                destination: url,
                interval_seconds,
                is_paused,
                is_checked: true,
            });
            monitor.port = non_zero_number(field(raw, "port")).and_then(whole_port);
            monitor.timeout_seconds = non_zero_number(field(raw, "timeout"));
            monitor
        }
        TYPE_HEARTBEAT => {
            let grace = as_number(field(raw, "gracePeriod")).unwrap_or(0.0);
            let mut monitor = simple_monitor(SimpleCheck {
                source_id,
                name,
                source_type: "heartbeat",
                monitor_type: "Incoming Request",
                destination: String::new(),
                interval_seconds,
                is_paused,
                // A heartbeat is not checked on an interval: it waits to be pinged.
                is_checked: false,
            });
            monitor.heartbeat_timeout_seconds = Some(interval_seconds.unwrap_or(0.0) + grace);
            monitor
                .notes
                .push(note(NoteCode::MonitorNewHeartbeatAddress));
            monitor
        }
        TYPE_DNS => {
            let record_type = field(field(raw, "config"), "dnsRecords")
                .as_object()
                .and_then(|records| {
                    records.iter().find(|(key, answers)| {
                        DNS_RECORD_TYPES.contains(&key.to_uppercase().as_str())
                            && !as_array(answers).is_empty()
                    })
                })
                .map(|(key, _)| key.to_uppercase());
            let mut monitor = simple_monitor(SimpleCheck {
                source_id,
                name,
                source_type: "DNS",
                monitor_type: "DNS",
                destination: url,
                interval_seconds,
                is_paused,
                is_checked: true,
            });
            if let Some(record_type) = record_type {
                monitor.dns_record_type = Some(record_type);
                monitor.notes.push(note(NoteCode::MonitorDnsAnswersLeftOut));
            }
            monitor
        }
        _ => {
            let source_type = match unsupported_type_name(&monitor_type) {
                Some(word) => word.to_string(),
                None if monitor_type.is_empty() => "unknown".to_string(),
                None => monitor_type.to_lowercase(),
            };
            to_unsupported_monitor(UnsupportedCheckInput {
                source_id,
                name,
                source_type,
                destination: Some(url),
                skip_reason: None,
            })
        }
    };
    Some(monitor)
}

/// What `toWebMonitor` is given.
#[derive(Debug)]
struct WebCheck<'a> {
    raw: &'a Value,
    source_id: String,
    name: String,
    /// UptimeRobot's type, upper case: HTTP, KEYWORD or API.
    monitor_type: &'a str,
    url: String,
    interval_seconds: Option<f64>,
    is_paused: bool,
}

/// `toWebMonitor`: an HTTP, Keyword or API monitor, as a Website or API
/// monitor.
fn to_web_monitor(check: WebCheck<'_>) -> ImportedMonitor {
    let raw = check.raw;
    let mut notes: Vec<ToolImportNote> = Vec::new();
    let headers: Vec<HttpCheckHeader> = field(raw, "customHttpHeaders")
        .as_object()
        .map(|headers| {
            headers
                .iter()
                .map(|(name, value)| HttpCheckHeader {
                    name: name.clone(),
                    value: as_string(value),
                })
                .collect()
        })
        .unwrap_or_default();

    // A request body: raw JSON is sent as JSON; key-value data as the form
    // UptimeRobot posts it (#10787), a=1&b=2 under a form's Content-Type, so
    // it stays a form. Form fields that are not names and plain values are
    // left out, and said.
    let mut body: Option<String> = None;
    let mut is_form = false;
    let post_value = field(raw, "postValueData");
    let is_empty_text = matches!(post_value, Value::String(text) if text.is_empty());
    if !post_value.is_null() && !is_empty_text {
        if as_string(field(raw, "postValueType")).to_uppercase() == "RAW_JSON" {
            body = Some(match post_value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            });
        } else {
            body = match post_value {
                Value::String(text) => Some(text.clone()),
                other => write_form_fields(other),
            }
            .filter(|text| !text.is_empty());
            is_form = true;
            if body.is_none() {
                notes.push(note(NoteCode::MonitorBodyLeftOut));
            }
        }
    }

    let auth_type = as_string(field(raw, "authType")).to_uppercase();
    let has_assertions = check.monitor_type == TYPE_API
        && !as_array(field(
            field(field(raw, "config"), "apiAssertions"),
            "checks",
        ))
        .is_empty();
    if has_assertions {
        notes.push(note(NoteCode::MonitorAssertionsLeftOut));
    }

    let keyword_value = as_string(field(raw, "keywordValue"));
    let is_keyword = check.monitor_type == TYPE_KEYWORD && !keyword_value.is_empty();
    let is_case_insensitive =
        as_number(field(raw, "keywordCaseType")) == Some(KEYWORD_CASE_INSENSITIVE);
    if is_keyword && is_case_insensitive {
        notes.push(note(NoteCode::MonitorKeywordCaseSensitive));
    }

    let method = as_string(field(raw, "httpMethodType"));
    to_http_monitor(HttpCheckInput {
        source_id: check.source_id,
        name: check.name,
        description: None,
        source_type: if check.monitor_type == TYPE_API {
            "API".to_string()
        } else {
            check.monitor_type.to_lowercase()
        },
        url: check.url,
        method: Some(if method.is_empty() {
            "GET".to_string()
        } else {
            method
        }),
        headers,
        body,
        is_body_sent_as_written: is_form,
        body_content_type: is_form.then(|| FORM_BODY_CONTENT_TYPE.to_string()),
        follow_redirects: Some(as_boolean(field(raw, "followRedirections"), true)),
        timeout_seconds: non_zero_number(field(raw, "timeout")),
        interval_seconds: check.interval_seconds,
        accepted_status_codes: read_status_code_ranges(as_array(field(
            raw,
            "successHttpResponseCodes",
        ))),
        keyword: is_keyword.then(|| ImportedKeyword {
            // UptimeRobot alerts when the keyword is (or is not) there.
            is_present: as_string(field(raw, "keywordType")).to_uppercase() == "ALERT_NOT_EXISTS",
            is_case_sensitive: !is_case_insensitive,
            value: keyword_value,
        }),
        signs_in: !as_string(field(raw, "httpUsername")).is_empty()
            || (!auth_type.is_empty() && auth_type != "NONE"),
        // An API monitor reads the answer as JSON for its assertions.
        reads_json: check.monitor_type == TYPE_API,
        is_paused: check.is_paused,
        notes,
    })
}

/// What `simpleMonitor` is given.
#[derive(Debug)]
struct SimpleCheck {
    source_id: String,
    name: String,
    source_type: &'static str,
    monitor_type: &'static str,
    /// What it checks; none when empty.
    destination: String,
    interval_seconds: Option<f64>,
    is_paused: bool,
    /// False for a monitor no probe checks on an interval (a heartbeat).
    is_checked: bool,
}

/// `simpleMonitor`: a Ping, Port, Incoming Request or DNS monitor.
fn simple_monitor(check: SimpleCheck) -> ImportedMonitor {
    let mut notes = if check.is_checked {
        interval_notes(check.interval_seconds)
    } else {
        Vec::new()
    };
    if check.is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    ImportedMonitor {
        source_id: check.source_id,
        name: check.name,
        source_type: check.source_type.to_string(),
        monitor_type: Some(check.monitor_type.to_string()),
        destination: Some(check.destination).filter(|destination| !destination.is_empty()),
        interval_seconds: check.interval_seconds,
        is_paused: check.is_paused,
        notes,
        ..ImportedMonitor::default()
    }
}

/// `toCertificate`: the SSL Certificate monitor of a web monitor that warns
/// before its certificate expires, as many days ahead as its furthest
/// reminder.
fn to_certificate(raw: &Value, monitor: &ImportedMonitor) -> Option<ImportedMonitor> {
    let is_web = matches!(monitor.monitor_type.as_deref(), Some("Website" | "API"));
    if !is_web || !matches!(field(raw, "sslExpirationReminder"), Value::Bool(true)) {
        return None;
    }
    let destination = monitor
        .destination
        .as_deref()
        .filter(|destination| !destination.is_empty())?;
    let warning_days = as_array(field(field(raw, "config"), "sslExpirationPeriodDays"))
        .iter()
        .filter_map(as_number)
        .filter(|days| *days > 0.0)
        .reduce(f64::max);
    to_certificate_monitor(CertificateCheckInput {
        source_id: monitor.source_id.clone(),
        name: monitor.name.clone(),
        url: destination.to_string(),
        warning_days,
        interval_seconds: monitor.interval_seconds,
        is_paused: monitor.is_paused,
    })
}

/// `toStatusPage`: a public status page, showing the monitors it names - or
/// those carrying its tags, or, naming neither, every monitor - in the order
/// the page names them, or the account's.
pub fn to_status_page(psp: &Value, raw_monitors: &[Value]) -> ImportedStatusPage {
    let source_id = as_string(field(psp, "id"));
    let name = clean_name(
        field(psp, "friendlyName"),
        &format!("Status page {source_id}"),
    );
    let named: Vec<String> = as_array(field(psp, "monitorIds"))
        .iter()
        .map(as_string)
        .filter(|id| !id.is_empty())
        .collect();
    let tag_ids: Vec<String> = as_array(field(psp, "tagIds"))
        .iter()
        .map(as_string)
        .filter(|id| !id.is_empty())
        .collect();
    let mut shown: Vec<&Value> = raw_monitors
        .iter()
        .filter(|monitor| {
            if !named.is_empty() {
                return named.contains(&as_string(field(monitor, "id")));
            }
            if !tag_ids.is_empty() {
                return as_array(field(monitor, "tags"))
                    .iter()
                    .any(|tag| tag_ids.contains(&as_string(field(tag, "id"))));
            }
            true
        })
        .collect();
    if !named.is_empty() {
        shown.sort_by_key(|monitor| {
            let id = as_string(field(monitor, "id"));
            named.iter().position(|candidate| *candidate == id)
        });
    }
    let features = field(field(psp, "customSettings"), "features");
    let resources: Vec<ImportedStatusPageResource> = shown
        .iter()
        .map(|monitor| {
            let monitor_id = as_string(field(monitor, "id"));
            ImportedStatusPageResource {
                key: monitor_id.clone(),
                display_name: clean_name(
                    field(monitor, "friendlyName"),
                    &format!("Monitor {monitor_id}"),
                ),
                monitor_source_id: monitor_id,
                group_key: None,
                display_description: None,
                // "true"/"false" in a page as read; true/false in one as written.
                show_uptime_percent: as_boolean(field(features, "showUptimePercentage"), true),
                show_status_history_chart: as_boolean(field(features, "showBars"), true),
            }
        })
        .collect();
    let mut notes = Vec::new();
    let is_password_set = matches!(field(psp, "isPasswordSet"), Value::Bool(true));
    let custom_domain = as_string(field(psp, "customDomain"));
    if is_password_set {
        notes.push(note(NoteCode::StatusPagePrivate));
    }
    if !custom_domain.is_empty() {
        notes.push(note_with(
            NoteCode::StatusPageCustomDomain,
            [("domain", NoteValue::from(custom_domain))],
        ));
    }
    if !as_string(field(psp, "logo")).is_empty() || !as_string(field(psp, "icon")).is_empty() {
        notes.push(note(NoteCode::StatusPageBrandingLeftOut));
    }
    ImportedStatusPage {
        source_id,
        page_title: Some(name.clone()),
        name,
        description: None,
        page_description: None,
        is_public: !is_password_set,
        history_days: None,
        allows_email_subscribers: Some(matches!(field(psp, "subscription"), Value::Bool(true))),
        allows_subscribers_to_choose_resources: None,
        is_hidden_from_search_engines: Some(matches!(field(psp, "noIndex"), Value::Bool(true))),
        groups: Vec::new(),
        resources,
        notes,
    }
}

#[cfg(test)]
mod tests {
    //! The adapter against a fixture UptimeRobot in the v3 API's documented
    //! shapes (Node's `UptimeRobotAdapter.test.ts`): what each kind of monitor
    //! becomes (and which are named as left out), what a public status page
    //! shows, and how the read behaves - the fixed host, the key in a Bearer
    //! header, one request every six seconds, cursor paging, and a refused key
    //! or list. Nothing here reaches a real UptimeRobot.

    use super::*;
    use crate::tool_import::adapters::fixture_api::{self, FixtureApi, RecordingPacer};
    use crate::tool_import::adapters::uptime_robot_fixtures::{
        uptime_robot_api, uptime_robot_error, uptime_robot_monitors, uptime_robot_page, ADMIN_ID,
        BACKUP_ID, CHECKOUT_ID, DATABASE_ID, EVERYTHING_PAGE_ID, GATEWAY_ID, HEALTH_ID, HOME_ID,
        INTERNAL_PAGE_ID, MX_ID, OPEN_PORT_ID, ORDERS_ID, PUBLIC_PAGE_ID, SYSLOG_ID,
        UPTIMEROBOT_KEY,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, UPTIMEROBOT_HOST};
    use crate::tool_import::types::ImportedStatusCodeRange;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `Date.parse("2026-10-08T12:00:00Z")`.
    const NOW_MS: i64 = 1_791_460_800_000;

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::UptimeRobot,
            credentials: ToolImportCredentials {
                api_key: UPTIMEROBOT_KEY.to_string(),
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
        Ok(read_with(&uptime_robot_api()).await?.0)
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

    fn page_of(snapshot: &ToolImportSnapshot, id: u64) -> Result<&ImportedStatusPage, String> {
        let id = id.to_string();
        snapshot
            .status_pages
            .iter()
            .find(|page| page.source_id == id)
            .ok_or_else(|| format!("No status page {id}"))
    }

    fn codes(notes: &[ToolImportNote]) -> Vec<NoteCode> {
        notes.iter().map(|note| note.code).collect()
    }

    fn ids_of(monitors: &[Value]) -> Vec<String> {
        monitors
            .iter()
            .map(|monitor| as_string(field(monitor, "id")))
            .collect()
    }

    fn range(from: i64, to: i64) -> ImportedStatusCodeRange {
        ImportedStatusCodeRange { from, to }
    }

    fn one_header(name: &str, value: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(name.to_string(), value.to_string())])
    }

    // ---- What an UptimeRobot account becomes.

    #[tokio::test]
    async fn every_monitor_comes_in_the_accounts_order_its_certificate_monitors_last_the_account_named_by_its_email(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(snapshot.source, ToolImportSource::UptimeRobot);
        assert_eq!(snapshot.account_name.as_deref(), Some("ops@acme.com"));
        let mut expected = ids_of(&uptime_robot_monitors());
        expected.push(format!("{HOME_ID}:certificate"));
        let ids: Vec<&str> = snapshot
            .monitors
            .iter()
            .map(|monitor| monitor.source_id.as_str())
            .collect();
        assert_eq!(ids, expected);
        // An uptime tool brings no people, teams or schedules.
        assert!(snapshot.people.is_empty());
        assert!(snapshot.schedules.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn an_http_monitor_is_a_website_monitor_with_its_status_codes_pace_and_wait() -> TestResult
    {
        let snapshot = read_account().await?;
        assert_eq!(
            monitor_of(&snapshot, &HOME_ID.to_string())?,
            &ImportedMonitor {
                source_id: HOME_ID.to_string(),
                name: "Home page".into(),
                source_type: "http".into(),
                monitor_type: Some("Website".into()),
                destination: Some("https://example.com".into()),
                http_method: Some("GET".into()),
                follow_redirects: Some(true),
                timeout_seconds: Some(30.0),
                interval_seconds: Some(300.0),
                accepted_status_codes: Some(vec![range(200, 399)]),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_monitor_that_warns_before_its_certificate_expires_also_gets_an_ssl_certificate_monitor_warning_as_far_ahead_as_its_last_reminder(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let certificate = monitor_of(&snapshot, &format!("{HOME_ID}:certificate"))?;
        assert_eq!(certificate.name, "Home page certificate");
        assert_eq!(certificate.monitor_type.as_deref(), Some("SSL Certificate"));
        assert_eq!(
            certificate.destination.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(certificate.certificate_expiry_warning_days, Some(30.0));
        assert_eq!(certificate.interval_seconds, Some(3600.0));
        assert!(!certificate.is_paused);
        Ok(())
    }

    #[tokio::test]
    async fn a_keyword_monitor_looks_for_its_keyword_where_uptimerobot_did_by_get_and_says_it_now_matches_case(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let checkout = monitor_of(&snapshot, &CHECKOUT_ID.to_string())?;
        assert_eq!(checkout.source_type, "keyword");
        assert_eq!(checkout.monitor_type.as_deref(), Some("Website"));
        assert_eq!(checkout.http_method.as_deref(), Some("GET"));
        assert_eq!(checkout.follow_redirects, Some(false));
        assert_eq!(checkout.interval_seconds, Some(60.0));
        assert_eq!(checkout.accepted_status_codes, Some(vec![range(200, 299)]));
        // Alert when it is missing: up while it is there.
        assert_eq!(
            checkout.keyword,
            Some(ImportedKeyword {
                value: "Pay now".into(),
                is_present: true,
                is_case_sensitive: false,
            })
        );
        assert_eq!(
            codes(&checkout.notes),
            vec![NoteCode::MonitorKeywordCaseSensitive]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_post_with_headers_and_a_json_body_is_an_api_monitor_without_its_secret_header_paused_as_it_was(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let orders = monitor_of(&snapshot, &ORDERS_ID.to_string())?;
        assert_eq!(orders.monitor_type.as_deref(), Some("API"));
        assert_eq!(orders.http_method.as_deref(), Some("POST"));
        assert_eq!(
            orders.request_headers,
            Some(one_header("Content-Type", "application/json"))
        );
        assert_eq!(orders.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert!(orders.is_paused);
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
                note(NoteCode::MonitorPaused),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn key_value_data_comes_over_as_the_form_uptimerobot_posts_under_a_forms_content_type_fields_it_cannot_read_are_left_out_and_said(
    ) -> TestResult {
        let form_monitor = |id: u64, data: Value, headers: Value| {
            json!({
                "id": id,
                "friendlyName": format!("Form {id}"),
                "url": "https://example.com/login",
                "type": "HTTP",
                "interval": 300,
                "timeout": 30,
                "status": "UP",
                "httpMethodType": "POST",
                "customHttpHeaders": headers,
                "postValueType": "KEY_VALUE",
                "postValueData": data,
                "tags": [],
            })
        };
        let api = FixtureApi::new();
        api.route(
            "/v3/user/me",
            vec![fixture_api::json(
                json!({ "email": "ops@acme.com", "fullName": "Ops" }),
            )],
        )
        .route(
            "/v3/monitors",
            vec![fixture_api::json(uptime_robot_page(
                &[
                    form_monitor(301, json!({ "user": "ops", "remember": 1 }), json!({})),
                    form_monitor(
                        302,
                        json!([{ "key": "q", "value": "a b&c" }, { "key": "lang", "value": "en" }]),
                        json!({}),
                    ),
                    form_monitor(303, json!("already=written&as=text"), json!({})),
                    form_monitor(
                        304,
                        json!({ "user": "ops" }),
                        json!({ "content-type": "multipart/form-data" }),
                    ),
                    form_monitor(305, json!({ "nested": { "a": 1 } }), json!({})),
                ],
                None,
            ))],
        )
        .route(
            "/v3/psps",
            vec![fixture_api::json(uptime_robot_page(&[], None))],
        )
        .route(
            "/v3/maintenance-windows",
            vec![fixture_api::json(uptime_robot_page(&[], None))],
        );
        let (snapshot, _) = read_with(&api).await?;

        let form = monitor_of(&snapshot, "301")?;
        assert_eq!(form.monitor_type.as_deref(), Some("API"));
        assert_eq!(form.http_method.as_deref(), Some("POST"));
        // The fields in the order the answer's object is read in: serde_json
        // holds an object's keys sorted, where Node kept UptimeRobot's order
        // ("user=ops&remember=1").
        assert_eq!(form.request_body.as_deref(), Some("remember=1&user=ops"));
        assert_eq!(form.request_body_format.as_deref(), Some("text"));
        assert_eq!(
            form.request_headers,
            Some(one_header(
                "Content-Type",
                "application/x-www-form-urlencoded"
            ))
        );
        assert_eq!(
            monitor_of(&snapshot, "302")?.request_body.as_deref(),
            Some("q=a+b%26c&lang=en")
        );
        let written = monitor_of(&snapshot, "303")?;
        assert_eq!(
            written.request_body.as_deref(),
            Some("already=written&as=text")
        );
        assert_eq!(written.request_body_format.as_deref(), Some("text"));
        // The monitor's own Content-Type is the one sent.
        assert_eq!(
            monitor_of(&snapshot, "304")?.request_headers,
            Some(one_header("content-type", "multipart/form-data"))
        );
        for id in ["301", "302", "303", "304"] {
            assert_eq!(codes(&monitor_of(&snapshot, id)?.notes), Vec::new(), "{id}");
        }

        let unreadable = monitor_of(&snapshot, "305")?;
        assert_eq!(unreadable.request_body, None);
        assert_eq!(unreadable.request_body_format, None);
        assert_eq!(codes(&unreadable.notes), vec![NoteCode::MonitorBodyLeftOut]);
        Ok(())
    }

    #[tokio::test]
    async fn ping_and_port_monitors_keep_their_host_port_and_wait_a_faster_pace_than_oneuptimes_is_said(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let gateway = monitor_of(&snapshot, &GATEWAY_ID.to_string())?;
        assert_eq!(gateway.source_type, "ping");
        assert_eq!(gateway.monitor_type.as_deref(), Some("Ping"));
        assert_eq!(gateway.destination.as_deref(), Some("10.0.0.1"));
        assert_eq!(gateway.interval_seconds, Some(30.0));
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
        let database = monitor_of(&snapshot, &DATABASE_ID.to_string())?;
        assert_eq!(database.monitor_type.as_deref(), Some("Port"));
        assert_eq!(database.destination.as_deref(), Some("db.example.com"));
        assert_eq!(database.port, Some(5432));
        assert_eq!(database.timeout_seconds, Some(10.0));
        assert_eq!(database.notes, Vec::new());
        Ok(())
    }

    #[tokio::test]
    async fn a_port_monitor_that_alerts_while_the_port_is_open_is_left_out_with_the_reason(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(
            monitor_of(&snapshot, &OPEN_PORT_ID.to_string())?,
            &ImportedMonitor {
                source_id: OPEN_PORT_ID.to_string(),
                name: "Telnet must stay shut".into(),
                source_type: "port".into(),
                monitor_type: None,
                destination: Some("legacy.example.com".into()),
                is_paused: false,
                skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_heartbeat_waits_its_interval_and_grace_and_says_it_gets_a_new_address() -> TestResult
    {
        let snapshot = read_account().await?;
        assert_eq!(
            monitor_of(&snapshot, &BACKUP_ID.to_string())?,
            &ImportedMonitor {
                source_id: BACKUP_ID.to_string(),
                name: "Nightly backup".into(),
                source_type: "heartbeat".into(),
                monitor_type: Some("Incoming Request".into()),
                interval_seconds: Some(86400.0),
                heartbeat_timeout_seconds: Some(90000.0),
                is_paused: false,
                notes: vec![note(NoteCode::MonitorNewHeartbeatAddress)],
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_dns_monitor_looks_up_the_record_it_checked_and_says_its_expected_answers_stay_behind(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let mail = monitor_of(&snapshot, &MX_ID.to_string())?;
        assert_eq!(mail.monitor_type.as_deref(), Some("DNS"));
        assert_eq!(mail.destination.as_deref(), Some("example.com"));
        assert_eq!(mail.dns_record_type.as_deref(), Some("MX"));
        assert_eq!(mail.notes, vec![note(NoteCode::MonitorDnsAnswersLeftOut)]);
        Ok(())
    }

    #[tokio::test]
    async fn udp_is_named_as_left_out_an_api_monitors_assertions_and_a_sign_in_are_said(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let syslog = monitor_of(&snapshot, &SYSLOG_ID.to_string())?;
        assert_eq!(syslog.source_type, "UDP");
        assert_eq!(syslog.monitor_type, None);
        assert_eq!(syslog.destination.as_deref(), Some("logs.example.com"));
        let health = monitor_of(&snapshot, &HEALTH_ID.to_string())?;
        assert_eq!(
            codes(&health.notes),
            vec![NoteCode::MonitorAssertionsLeftOut]
        );
        assert_eq!(health.source_type, "API");
        // It reads the answer as JSON: an API monitor, though a plain GET.
        assert_eq!(health.monitor_type.as_deref(), Some("API"));
        assert_eq!(health.request_headers, None);
        assert_eq!(
            codes(&monitor_of(&snapshot, &ADMIN_ID.to_string())?.notes),
            vec![NoteCode::MonitorSignInLeftOut]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_public_status_page_shows_the_monitors_it_names_in_its_order_with_its_uptime_and_bars_its_domain_and_logo_said(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let resource = |id: u64, name: &str| ImportedStatusPageResource {
            key: id.to_string(),
            monitor_source_id: id.to_string(),
            group_key: None,
            display_name: name.to_string(),
            display_description: None,
            show_uptime_percent: true,
            show_status_history_chart: false,
        };
        assert_eq!(
            page_of(&snapshot, PUBLIC_PAGE_ID)?,
            &ImportedStatusPage {
                source_id: PUBLIC_PAGE_ID.to_string(),
                name: "Public status".into(),
                description: None,
                page_title: Some("Public status".into()),
                page_description: None,
                is_public: true,
                history_days: None,
                allows_email_subscribers: Some(true),
                allows_subscribers_to_choose_resources: None,
                is_hidden_from_search_engines: Some(true),
                groups: Vec::new(),
                resources: vec![
                    resource(CHECKOUT_ID, "Checkout"),
                    resource(HOME_ID, "Home page"),
                ],
                notes: vec![
                    note_with(
                        NoteCode::StatusPageCustomDomain,
                        [("domain", NoteValue::from("status.example.com"))],
                    ),
                    note(NoteCode::StatusPageBrandingLeftOut),
                ],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_page_chosen_by_tag_shows_the_tagged_monitors_a_page_with_a_password_comes_over_private(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let page = page_of(&snapshot, INTERNAL_PAGE_ID)?;
        let shown: Vec<(&str, bool, bool)> = page
            .resources
            .iter()
            .map(|resource| {
                (
                    resource.monitor_source_id.as_str(),
                    resource.show_uptime_percent,
                    resource.show_status_history_chart,
                )
            })
            .collect();
        let home = HOME_ID.to_string();
        assert_eq!(shown, vec![(home.as_str(), false, true)]);
        assert!(!page.is_public);
        assert_eq!(page.allows_email_subscribers, Some(false));
        assert_eq!(codes(&page.notes), vec![NoteCode::StatusPagePrivate]);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_that_names_neither_monitors_nor_tags_shows_every_monitor() -> TestResult {
        let snapshot = read_account().await?;
        let page = page_of(&snapshot, EVERYTHING_PAGE_ID)?;
        assert_eq!(page.resources.len(), uptime_robot_monitors().len());
        assert_eq!(page.notes, Vec::new());
        Ok(())
    }

    #[tokio::test]
    async fn maintenance_windows_are_counted_not_brought_over() -> TestResult {
        assert_eq!(
            read_account().await?.notes,
            vec![note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(2_usize))],
            )]
        );
        Ok(())
    }

    // ---- How it reads.

    #[tokio::test]
    async fn only_api_uptimerobot_com_with_the_key_as_a_bearer_token_one_request_every_six_seconds(
    ) -> TestResult {
        let api = uptime_robot_api();
        let (_, pacer) = read_with(&api).await?;
        assert!(api
            .urls()
            .iter()
            .all(|url| url.host_str() == Some(UPTIMEROBOT_HOST)));
        let bearer = format!("Bearer {UPTIMEROBOT_KEY}");
        let requests = api.requests();
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && *value == bearer)));
        // A request before each but the first waits out the six seconds.
        assert_eq!(pacer.waits(), vec![6000; requests.len().saturating_sub(1)]);
        Ok(())
    }

    #[tokio::test]
    async fn lists_are_read_page_by_page_the_cursor_the_last_id_of_the_page_before() -> TestResult {
        let monitors = uptime_robot_monitors();
        let first = monitors.get(0..2).ok_or("the first page")?;
        let second = monitors.get(2..4).ok_or("the second page")?;
        let cursor = CHECKOUT_ID.to_string();
        let api = uptime_robot_api();
        api.route(
            "/v3/monitors",
            vec![fixture_api::json(uptime_robot_page(
                first,
                Some(CHECKOUT_ID),
            ))],
        )
        .route_with_query(
            "/v3/monitors",
            &[("cursor", cursor.as_str())],
            vec![fixture_api::json(uptime_robot_page(second, None))],
        );
        let (snapshot, _) = read_with(&api).await?;
        let calls: Vec<(Option<String>, Option<String>)> = api
            .calls_to("/v3/monitors")
            .iter()
            .map(|url| {
                (
                    FixtureApi::query_of(url, "limit"),
                    FixtureApi::query_of(url, "cursor"),
                )
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                (Some("200".to_string()), None),
                (Some("200".to_string()), Some(cursor)),
            ]
        );
        let ids: Vec<&str> = snapshot
            .monitors
            .iter()
            .filter(|monitor| !monitor.source_id.contains(':'))
            .map(|monitor| monitor.source_id.as_str())
            .collect();
        let mut expected = ids_of(first);
        expected.extend(ids_of(second));
        assert_eq!(ids, expected);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_that_does_not_move_the_cursor_on_ends_the_list_rather_than_loop() -> TestResult
    {
        let monitors = uptime_robot_monitors();
        let one = monitors.get(0..1).ok_or("one monitor")?;
        let cursor = HOME_ID.to_string();
        let api = uptime_robot_api();
        api.route(
            "/v3/monitors",
            vec![fixture_api::json(uptime_robot_page(one, Some(HOME_ID)))],
        )
        .route_with_query(
            "/v3/monitors",
            &[("cursor", cursor.as_str())],
            vec![fixture_api::json(uptime_robot_page(one, Some(HOME_ID)))],
        );
        read_with(&api).await?;
        assert_eq!(api.calls_to("/v3/monitors").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_key_stops_the_read_with_what_to_check() -> TestResult {
        let api = uptime_robot_api();
        api.route(
            "/v3/user/me",
            vec![fixture_api::json_status(
                uptime_robot_error(401, "Unauthorized"),
                401,
            )],
        );
        let (context, _) = fixture_api::context(&api, NOW_MS);
        let error = read(&settings(), &context)
            .await
            .err()
            .ok_or("a refused key fails the read")?;
        assert!(matches!(error, ReadError::Read(_)), "{error:?}");
        assert!(
            error.message().starts_with(
                "UptimeRobot did not accept the API key. Check that you copied the whole key"
            ),
            "{}",
            error.message()
        );
        Ok(())
    }

    #[tokio::test]
    async fn status_pages_the_key_may_not_read_are_said_and_the_monitors_still_come() -> TestResult
    {
        let api = uptime_robot_api();
        api.route(
            "/v3/psps",
            vec![fixture_api::json_status(
                uptime_robot_error(403, "Forbidden"),
                403,
            )],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert_eq!(snapshot.status_pages, Vec::new());
        assert!(!snapshot.monitors.is_empty());
        assert!(snapshot.notes.contains(&note_with(
            NoteCode::CouldNotRead,
            [("kind", NoteValue::from("StatusPage"))],
        )));
        Ok(())
    }

    #[tokio::test]
    async fn maintenance_windows_the_key_may_not_read_say_nothing() -> TestResult {
        let api = uptime_robot_api();
        api.route(
            "/v3/maintenance-windows",
            vec![fixture_api::json_status(
                uptime_robot_error(403, "Forbidden"),
                403,
            )],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert_eq!(snapshot.notes, Vec::new());
        Ok(())
    }

    #[tokio::test]
    async fn told_to_slow_down_it_waits_and_asks_again() -> TestResult {
        let api = uptime_robot_api();
        api.route(
            "/v3/monitors",
            vec![
                fixture_api::json_with_headers(
                    uptime_robot_error(429, "Too Many Requests"),
                    429,
                    &[("retry-after", "30")],
                ),
                fixture_api::json(uptime_robot_page(&uptime_robot_monitors(), None)),
            ],
        );
        let (snapshot, pacer) = read_with(&api).await?;
        assert_eq!(api.calls_to("/v3/monitors").len(), 2);
        assert!(pacer.waits().contains(&30_000), "{:?}", pacer.waits());
        assert_eq!(snapshot.monitors.len(), uptime_robot_monitors().len() + 1);
        Ok(())
    }
}
