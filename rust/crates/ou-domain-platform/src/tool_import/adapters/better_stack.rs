//! Better Stack (`BetterStackAdapter`): reads, with a team's Uptime API token
//! from Better Stack > API tokens > Team-based tokens (an import never writes
//! to Better Stack), through Better Stack's Uptime API v2, documented at
//! <https://betterstack.com/docs/uptime/api/getting-started-with-uptime-api/>:
//!
//! - `GET /api/v2/monitors?per_page=&page=`: monitors;
//! - `GET /api/v2/heartbeats?per_page=&page=`: heartbeats;
//! - `GET /api/v2/status-pages?per_page=&page=`: status pages;
//! - `GET /api/v2/status-pages/{id}/sections`: a page's sections;
//! - `GET /api/v2/status-pages/{id}/resources`: what a page shows;
//! - `GET /api/v2/status-pages/{id}/subscribers`: a page's email subscribers.
//!
//! Auth is `Authorization: Bearer <token>` against `incidents.betterstack.com`.
//! Lists follow JSON:API: `data` of `{ id, type, attributes }`, paged with
//! `per_page` (at most 250) and `page` (from 1); `pagination.next` says
//! whether there is another page, and is never followed itself. A page can
//! have more subscribers than one read collects: the ones earlier imports
//! brought over are read past without being counted, so each import reads the
//! next ones.
//!
//! How Better Stack's ideas map:
//!
//! - Status, expected status code, keyword and keyword absence monitors are
//!   Website monitors (API monitors when they send headers or a body): a
//!   status monitor is up on any 2xx, an expected status code monitor on the
//!   codes it lists. One that warns before its certificate expires also gets
//!   an SSL Certificate monitor.
//! - Ping is Ping, TCP is Port; SMTP, POP and IMAP are Port monitors on their
//!   port (the preview says OneUptime checks the port only). DNS is a DNS
//!   monitor of the name it queries, asking the server it names.
//! - Heartbeats are Incoming Request monitors, down once no ping has come for
//!   the period and its grace.
//! - UDP and Playwright monitors have no OneUptime monitor that does the same,
//!   and are named as left out.
//! - A status page's sections are its groups, and what it shows its
//!   resources: monitors and heartbeats, and items tracked by hand, which
//!   become manual monitors. Its email subscribers come over (with the
//!   person's word that they may move them) following the same parts.

use crate::tool_import::http::{ReadError, ToolImportHttpClient};
use crate::tool_import::monitor_mapping::{
    interval_notes, read_status_code_ranges, to_certificate_monitor, to_http_monitor,
    to_unsupported_monitor, CertificateCheckInput, HttpCheckHeader, HttpCheckInput,
    UnsupportedCheckInput,
};
use crate::tool_import::schedule_rules::iso;
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_email, clean_name,
    create_client, encode_component, field, non_zero_number, optional_list, to_fatal_read_error,
    whole_port, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, ImportedStatusCodeRange, ImportedStatusPage,
    ImportedStatusPageGroup, ImportedStatusPageResource, ImportedStatusPageSubscriber, NoteCode,
    NoteValue, ToolImportNote, ToolImportResourceKind as Kind, ToolImportSnapshot,
    ToolImportSource, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashSet;

/// The most records a list hands back at once (`per_page`).
const PAGE_SIZE: usize = 250;

const TOOL_NAME: &str = "Better Stack";

const KEY_ADVICE: &str = "Check that you copied the whole token, and that it is a team's Uptime API token from Better Stack > API tokens > Team-based tokens.";

/// The monitor types that load a web address.
const WEB_TYPES: [&str; 4] = [
    "status",
    "expected_status_code",
    "keyword",
    "keyword_absence",
];

/// Mail protocols, checked as their port, and what the preview calls each.
const MAIL_TYPES: [(&str, &str); 3] = [("smtp", "SMTP"), ("pop", "POP3"), ("imap", "IMAP")];

/// Monitor types whose `request_timeout` is in milliseconds, not seconds.
const MILLISECOND_TIMEOUT_TYPES: [&str; 6] = ["ping", "tcp", "udp", "smtp", "pop", "imap"];

/// The monitor types OneUptime has no monitor for, as the preview names them.
const UNSUPPORTED_TYPE_NAMES: [(&str, &str); 2] = [("udp", "UDP"), ("playwright", "Playwright")];

/// `MonitorType.Website`.
const WEBSITE: &str = "Website";
/// `MonitorType.API`.
const API: &str = "API";
/// `MonitorType.Ping`.
const PING: &str = "Ping";
/// `MonitorType.Port`.
const PORT: &str = "Port";
/// `MonitorType.DNS`.
const DNS: &str = "DNS";
/// `MonitorType.IncomingRequest`.
const INCOMING_REQUEST: &str = "Incoming Request";
/// `MonitorType.Manual`: a monitor whose status a person sets.
const MANUAL: &str = "Manual";

/// The prefix of a monitor's source id: every source id is prefixed with its
/// kind of record, as monitors and heartbeats are numbered apart and their
/// ids may meet.
pub const BETTER_STACK_MONITOR_PREFIX: &str = "monitor-";
/// The prefix of a heartbeat's source id.
pub const BETTER_STACK_HEARTBEAT_PREFIX: &str = "heartbeat-";
/// The prefix of the source id of an item a status page tracks by hand.
pub const BETTER_STACK_ITEM_PREFIX: &str = "item-";

/// The records of one list, and whether it had more than one read collects
/// (`PagedRead`).
#[derive(Debug)]
struct PagedRead {
    records: Vec<Value>,
    has_more: bool,
}

/// What one status page reads as (`BetterStackPageRead`): the page, the
/// items it tracks by hand and its email subscribers.
#[derive(Debug, Clone, PartialEq)]
pub struct BetterStackPageRead {
    /// The page, as a status page.
    pub status_page: ImportedStatusPage,
    /// The items it tracks by hand, as manual monitors of their own.
    pub items: Vec<ImportedMonitor>,
    /// Its email subscribers.
    pub subscribers: Vec<ImportedStatusPageSubscriber>,
    /// The page had more subscribers than one read collects.
    pub has_more_subscribers: bool,
}

/// What [`plain_monitor`] is given (`plainMonitor`'s data).
#[derive(Debug)]
struct PlainCheck {
    source_id: String,
    name: String,
    source_type: String,
    monitor_type: &'static str,
    destination: String,
    interval_seconds: Option<f64>,
    is_paused: bool,
}

/// Reads the Better Stack team the token belongs to, passing over the
/// subscribers earlier imports brought over (`context.importedSubscriberIds`).
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    read_passing_over(
        settings,
        context,
        context.imported_subscriber_ids.as_deref(),
    )
    .await
}

/// Reads the Better Stack team the token belongs to, reading past the
/// subscribers whose ids are in `imported_subscriber_ids`.
///
/// Those are the subscribers earlier imports brought over that the project
/// still has (Node's `context.importedSubscriberIds`): they are neither
/// collected nor counted towards the read's limit, so each import reads the
/// next ones. Only subscribers are read past: monitors, heartbeats, pages,
/// sections and resources are read whole, whatever ids are given.
pub async fn read_passing_over(
    settings: &ReadSettings,
    context: &ReadContext,
    imported_subscriber_ids: Option<&HashSet<String>>,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::BetterStack, String::new());
    let result: Result<(), ReadError> = async {
        context.reading(Kind::Monitor).await;
        let monitor_list = read_paged(&mut client, "/api/v2/monitors", None).await?;
        let heartbeat_list = read_paged(&mut client, "/api/v2/heartbeats", None).await?;
        let mut monitors: Vec<ImportedMonitor> = Vec::new();
        let mut certificates: Vec<ImportedMonitor> = Vec::new();
        for raw in &monitor_list.records {
            let Some(monitor) = to_monitor(raw) else {
                continue;
            };
            let certificate = to_certificate(raw, &monitor);
            monitors.push(monitor);
            if let Some(certificate) = certificate {
                certificates.push(certificate);
            }
        }
        for raw in &heartbeat_list.records {
            if let Some(heartbeat) = to_heartbeat(raw) {
                monitors.push(heartbeat);
            }
        }
        // The team's name, as the first monitor listed carries it.
        snapshot.account_name = monitor_list
            .records
            .first()
            .map(|raw| as_string(field(field(raw, "attributes"), "team_name")))
            .filter(|name| !name.is_empty());

        context.reading(Kind::StatusPage).await;
        let pages =
            read_status_pages(&mut client, &mut snapshot.notes, imported_subscriber_ids).await;
        let pages = optional_list(Kind::StatusPage, &mut snapshot.notes, pages)?;
        let mut items: Vec<ImportedMonitor> = Vec::new();
        let mut status_pages: Vec<ImportedStatusPage> = Vec::new();
        let mut subscribers: Vec<ImportedStatusPageSubscriber> = Vec::new();
        let mut has_more_subscribers = false;
        for page in pages {
            items.extend(page.items);
            status_pages.push(page.status_page);
            subscribers.extend(page.subscribers);
            has_more_subscribers |= page.has_more_subscribers;
        }

        // Items tracked by hand become manual monitors, after the checks.
        monitors.extend(items);
        monitors.extend(certificates);
        snapshot.monitors = cap_records(
            Kind::Monitor,
            monitors,
            &mut snapshot.notes,
            monitor_list.has_more || heartbeat_list.has_more,
        );
        snapshot.status_pages = status_pages;

        context.reading(Kind::StatusPageSubscriber).await;
        snapshot.status_page_subscribers = cap_records(
            Kind::StatusPageSubscriber,
            subscribers,
            &mut snapshot.notes,
            has_more_subscribers,
        );
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, TOOL_NAME, KEY_ADVICE))?;
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

/// Every record of a list (`readPaged`): `per_page` and `page` in, `data`
/// and `pagination.next` out. Stops at the last page, at an empty one, and
/// once it holds the records one read collects
/// (`TOOL_IMPORT_MAX_RECORDS_PER_KIND`); `has_more` says when there were
/// more. Records whose ids are in `pass_over` are read past: neither kept nor
/// counted towards that limit.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
    pass_over: Option<&HashSet<String>>,
) -> Result<PagedRead, ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut page: usize = 1;
    loop {
        let body = client
            .get_json(
                path,
                &[
                    ("per_page", PAGE_SIZE.to_string()),
                    ("page", page.to_string()),
                ],
            )
            .await?;
        let data = as_array(field(&body, "data"));
        records.extend(
            data.iter()
                .filter(|record| {
                    pass_over.is_none_or(|ids| !ids.contains(&as_string(field(record, "id"))))
                })
                .cloned(),
        );
        if data.is_empty() || as_string(field(field(&body, "pagination"), "next")).is_empty() {
            return Ok(PagedRead {
                records,
                has_more: false,
            });
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            records.truncate(TOOL_IMPORT_MAX_RECORDS_PER_KIND);
            return Ok(PagedRead {
                records,
                has_more: true,
            });
        }
        page += 1;
    }
}

/// Whether a monitor or a heartbeat is paused: it has a `paused_at`, or its
/// status says so.
fn is_paused_in(attributes: &Value) -> bool {
    !as_string(field(attributes, "paused_at")).is_empty()
        || as_string(field(attributes, "status")).to_lowercase() == "paused"
}

/// What the preview calls a mail protocol's check, or none for another type.
fn mail_protocol(monitor_type: &str) -> Option<&'static str> {
    MAIL_TYPES
        .iter()
        .find(|(name, _)| *name == monitor_type)
        .map(|(_, protocol)| *protocol)
}

/// `toMonitor`: a Better Stack monitor as a monitor, or none for a record
/// with no id.
///
/// A web check is a Website or API monitor, ping a Ping monitor, TCP and the
/// mail protocols a Port monitor, DNS a DNS monitor; anything else is named
/// as left out.
pub fn to_monitor(raw: &Value) -> Option<ImportedMonitor> {
    let id = as_string(field(raw, "id"));
    if id.is_empty() {
        return None;
    }
    let attributes = field(raw, "attributes");
    let source_id = format!("{BETTER_STACK_MONITOR_PREFIX}{id}");
    let monitor_type = as_string(field(attributes, "monitor_type")).to_lowercase();
    let url = as_string(field(attributes, "url"));
    let fallback = if url.is_empty() {
        format!("Monitor {id}")
    } else {
        url.clone()
    };
    let name = clean_name(field(attributes, "pronounceable_name"), &fallback);
    let interval_seconds =
        as_number(field(attributes, "check_frequency")).filter(|seconds| *seconds != 0.0);
    let is_in_milliseconds = MILLISECOND_TIMEOUT_TYPES.contains(&monitor_type.as_str());
    let timeout_seconds = as_number(field(attributes, "request_timeout"))
        .filter(|timeout| *timeout != 0.0)
        .map(|timeout| {
            if is_in_milliseconds {
                timeout / 1000.0
            } else {
                timeout
            }
        });
    let is_paused = is_paused_in(attributes);

    if WEB_TYPES.contains(&monitor_type.as_str()) {
        let keyword = as_string(field(attributes, "required_keyword"));
        let is_keyword =
            (monitor_type == "keyword" || monitor_type == "keyword_absence") && !keyword.is_empty();
        let is_present = monitor_type == "keyword";
        let method = as_string(field(attributes, "http_method"));
        // A status monitor is up on a 2xx; the others on the codes they list.
        let accepted_status_codes = match monitor_type.as_str() {
            "expected_status_code" => {
                read_status_code_ranges(as_array(field(attributes, "expected_status_codes")))
            }
            "status" => vec![ImportedStatusCodeRange { from: 200, to: 299 }],
            _ => Vec::new(),
        };
        return Some(to_http_monitor(HttpCheckInput {
            source_id,
            name,
            source_type: monitor_type.replace('_', " "),
            url,
            method: Some(if method.is_empty() {
                "GET".to_string()
            } else {
                method
            }),
            headers: as_array(field(attributes, "request_headers"))
                .iter()
                .map(|header| HttpCheckHeader {
                    name: as_string(field(header, "name")),
                    value: as_string(field(header, "value")),
                })
                .collect(),
            body: Some(as_string(field(attributes, "request_body")))
                .filter(|body| !body.is_empty()),
            follow_redirects: Some(as_boolean(field(attributes, "follow_redirects"), true)),
            timeout_seconds,
            interval_seconds,
            accepted_status_codes,
            keyword: is_keyword.then_some(ImportedKeyword {
                value: keyword,
                is_present,
                is_case_sensitive: true,
            }),
            signs_in: !as_string(field(attributes, "auth_username")).is_empty(),
            is_paused,
            ..HttpCheckInput::default()
        }));
    }

    if monitor_type == "ping" {
        return Some(plain_monitor(PlainCheck {
            source_id,
            name,
            source_type: "ping".to_string(),
            monitor_type: PING,
            destination: url,
            interval_seconds,
            is_paused,
        }));
    }

    let mail = mail_protocol(&monitor_type);
    if monitor_type == "tcp" || mail.is_some() {
        let mut monitor = plain_monitor(PlainCheck {
            source_id,
            name,
            source_type: mail.unwrap_or("TCP").to_string(),
            monitor_type: PORT,
            destination: url,
            interval_seconds,
            is_paused,
        });
        // A mail check may list several ports ("25, 465"): the first is checked.
        let ports = as_string(field(attributes, "port"));
        monitor.port = ports
            .split(',')
            .next()
            .and_then(|first| non_zero_number(&Value::String(first.to_string())))
            .and_then(whole_port);
        monitor.timeout_seconds = timeout_seconds;
        if let Some(protocol) = mail {
            monitor.notes.push(note_with(
                NoteCode::MonitorChecksPortOnly,
                [("protocol", NoteValue::from(protocol))],
            ));
        }
        return Some(monitor);
    }

    if monitor_type == "dns" {
        // The name to look up is the request body; the url is the server to ask.
        let mut monitor = plain_monitor(PlainCheck {
            source_id,
            name,
            source_type: "DNS".to_string(),
            monitor_type: DNS,
            destination: as_string(field(attributes, "request_body")),
            interval_seconds,
            is_paused,
        });
        if !url.is_empty() {
            monitor.dns_server = Some(url);
        }
        if !as_string(field(attributes, "required_keyword")).is_empty() {
            monitor.notes.push(note(NoteCode::MonitorDnsAnswersLeftOut));
        }
        return Some(monitor);
    }

    let source_type = match UNSUPPORTED_TYPE_NAMES
        .iter()
        .find(|(name, _)| *name == monitor_type)
    {
        Some((_, title)) => (*title).to_string(),
        None if monitor_type.is_empty() => "unknown".to_string(),
        None => monitor_type,
    };
    Some(to_unsupported_monitor(UnsupportedCheckInput {
        source_id,
        name,
        source_type,
        destination: Some(url).filter(|url| !url.is_empty()),
        skip_reason: None,
    }))
}

/// `toHeartbeat`: a heartbeat as an Incoming Request monitor, down once no
/// ping has come for its period and its grace. None for a record with no id.
pub fn to_heartbeat(raw: &Value) -> Option<ImportedMonitor> {
    let id = as_string(field(raw, "id"));
    if id.is_empty() {
        return None;
    }
    let attributes = field(raw, "attributes");
    let is_paused = is_paused_in(attributes);
    let mut notes = vec![note(NoteCode::MonitorNewHeartbeatAddress)];
    if is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    let period = as_number(field(attributes, "period"));
    let grace = as_number(field(attributes, "grace"));
    let silence = period.unwrap_or(0.0) + grace.unwrap_or(0.0);
    Some(ImportedMonitor {
        source_id: format!("{BETTER_STACK_HEARTBEAT_PREFIX}{id}"),
        name: clean_name(field(attributes, "name"), &format!("Heartbeat {id}")),
        source_type: "heartbeat".to_string(),
        monitor_type: Some(INCOMING_REQUEST.to_string()),
        interval_seconds: period.filter(|seconds| *seconds != 0.0),
        heartbeat_timeout_seconds: (silence != 0.0).then_some(silence),
        is_paused,
        notes,
        ..ImportedMonitor::default()
    })
}

/// `plainMonitor`: a check that is not a web check, with the note of an
/// interval OneUptime does not offer, and of a pause.
fn plain_monitor(check: PlainCheck) -> ImportedMonitor {
    let mut notes = interval_notes(check.interval_seconds);
    if check.is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    ImportedMonitor {
        source_id: check.source_id,
        name: check.name,
        source_type: check.source_type,
        monitor_type: Some(check.monitor_type.to_string()),
        destination: Some(check.destination),
        interval_seconds: check.interval_seconds,
        is_paused: check.is_paused,
        notes,
        ..ImportedMonitor::default()
    }
}

/// `toCertificate`: the SSL Certificate monitor of a web monitor that warns
/// before its certificate expires, or none.
fn to_certificate(raw: &Value, monitor: &ImportedMonitor) -> Option<ImportedMonitor> {
    let days = as_number(field(field(raw, "attributes"), "ssl_expiration")).unwrap_or(0.0);
    let destination = monitor
        .destination
        .as_deref()
        .filter(|destination| !destination.is_empty())?;
    let is_web = matches!(monitor.monitor_type.as_deref(), Some(WEBSITE | API));
    if days < 1.0 || !is_web {
        return None;
    }
    to_certificate_monitor(CertificateCheckInput {
        source_id: monitor.source_id.clone(),
        name: monitor.name.clone(),
        url: destination.to_string(),
        warning_days: Some(days),
        interval_seconds: monitor.interval_seconds,
        is_paused: monitor.is_paused,
    })
}

/// The status pages (the list Node's `read` reads as an optional one): every
/// page, each with its sections, what it shows and its subscribers.
async fn read_status_pages(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
    imported_subscriber_ids: Option<&HashSet<String>>,
) -> Result<Vec<BetterStackPageRead>, ReadError> {
    let list = read_paged(client, "/api/v2/status-pages", None).await?;
    let mut read = Vec::new();
    for page in cap_records(Kind::StatusPage, list.records, notes, list.has_more) {
        read.push(read_status_page(client, &page, notes, imported_subscriber_ids).await?);
    }
    Ok(read)
}

/// `readStatusPage`: a status page with its sections, what it shows and its
/// subscribers. Items it tracks by hand come back as manual monitors of their
/// own. Subscribers earlier imports brought over are read past.
async fn read_status_page(
    client: &mut ToolImportHttpClient,
    raw: &Value,
    notes: &mut Vec<ToolImportNote>,
    imported_subscriber_ids: Option<&HashSet<String>>,
) -> Result<BetterStackPageRead, ReadError> {
    let id = as_string(field(raw, "id"));
    let base = format!("/api/v2/status-pages/{}", encode_component(&id));
    let sections = read_paged(client, &format!("{base}/sections"), None).await?;
    let resources = read_paged(client, &format!("{base}/resources"), None).await?;
    // A page whose subscribers the token may not read is said once.
    let mut subscriber_notes: Vec<ToolImportNote> = Vec::new();
    // Already in OneUptime: read past, so this read collects the next ones.
    let (subscribers_read, has_more_subscribers) = match read_paged(
        client,
        &format!("{base}/subscribers"),
        imported_subscriber_ids,
    )
    .await
    {
        Ok(list) => (Ok(list.records), list.has_more),
        Err(error) => (Err(error), false),
    };
    let subscribers: Vec<Value> = optional_list(
        Kind::StatusPageSubscriber,
        &mut subscriber_notes,
        subscribers_read,
    )?
    .into_iter()
    .filter(|subscriber| !as_string(field(subscriber, "id")).is_empty())
    .collect();
    for subscriber_note in subscriber_notes {
        if !notes.contains(&subscriber_note) {
            notes.push(subscriber_note);
        }
    }
    let mut page = to_status_page(raw, &sections.records, &resources.records, &subscribers);
    page.has_more_subscribers = has_more_subscribers;
    Ok(page)
}

/// The position a section or a resource has on its page (none: 0).
fn position_of(record: &Value) -> f64 {
    as_number(field(field(record, "attributes"), "position")).unwrap_or(0.0)
}

/// `byPosition`: records in their page's order, by their `position`; ones
/// at the same position stay in the order they were listed.
fn by_position(records: &[Value]) -> Vec<&Value> {
    let mut sorted: Vec<&Value> = records.iter().collect();
    sorted.sort_by(|a, b| {
        position_of(a)
            .partial_cmp(&position_of(b))
            .unwrap_or(Ordering::Equal)
    });
    sorted
}

/// `toStatusPage`: a page as a status page - its sections its groups, and
/// what it shows its resources, an item it tracks by hand a manual monitor of
/// its own - with its email subscribers, following the parts they chose.
pub fn to_status_page(
    page: &Value,
    sections: &[Value],
    resources: &[Value],
    subscribers: &[Value],
) -> BetterStackPageRead {
    let id = as_string(field(page, "id"));
    let attributes = field(page, "attributes");
    let name = clean_name(
        field(attributes, "company_name"),
        &format!("Status page {id}"),
    );
    let mut notes: Vec<ToolImportNote> = Vec::new();

    let groups: Vec<ImportedStatusPageGroup> = by_position(sections)
        .into_iter()
        .map(|section| ImportedStatusPageGroup {
            key: as_string(field(section, "id")),
            name: clean_name(field(field(section, "attributes"), "name"), "Services"),
            description: None,
        })
        .filter(|group| !group.key.is_empty())
        .collect();

    let mut items: Vec<ImportedMonitor> = Vec::new();
    let mut page_resources: Vec<ImportedStatusPageResource> = Vec::new();
    for raw in by_position(resources) {
        let resource = field(raw, "attributes");
        let key = as_string(field(raw, "id"));
        let resource_id = as_string(field(resource, "resource_id"));
        let resource_type = as_string(field(resource, "resource_type"));
        let display_name = clean_name(field(resource, "public_name"), &format!("Resource {key}"));
        let has_ids = !key.is_empty() && !resource_id.is_empty();
        let monitor_source_id = if has_ids && resource_type == "Monitor" {
            Some(format!("{BETTER_STACK_MONITOR_PREFIX}{resource_id}"))
        } else if has_ids && resource_type == "Heartbeat" {
            Some(format!("{BETTER_STACK_HEARTBEAT_PREFIX}{resource_id}"))
        } else if !key.is_empty() && resource_type == "ManuallyTrackedItem" {
            // Tracked by hand: a manual monitor of its own, set from OneUptime.
            let item_source_id = format!("{BETTER_STACK_ITEM_PREFIX}{id}-{key}");
            items.push(ImportedMonitor {
                source_id: item_source_id.clone(),
                name: display_name.clone(),
                source_type: "manually tracked item".to_string(),
                monitor_type: Some(MANUAL.to_string()),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            });
            Some(item_source_id)
        } else {
            None
        };
        let Some(monitor_source_id) = monitor_source_id else {
            notes.push(note_with(
                NoteCode::StatusPageResourceNotSupported,
                [("name", NoteValue::from(display_name))],
            ));
            continue;
        };
        let widget = as_string(field(resource, "widget_type")).to_lowercase();
        let section_id = as_string(field(resource, "status_page_section_id"));
        let is_in_group = groups.iter().any(|group| group.key == section_id);
        page_resources.push(ImportedStatusPageResource {
            key,
            monitor_source_id,
            group_key: is_in_group.then_some(section_id),
            display_name,
            display_description: Some(as_string(field(resource, "explanation")))
                .filter(|explanation| !explanation.is_empty()),
            show_uptime_percent: widget != "plain",
            show_status_history_chart: widget != "plain",
        });
    }

    let is_password_enabled = matches!(field(attributes, "password_enabled"), Value::Bool(true));
    let has_ip_allowlist = !as_array(field(attributes, "ip_allowlist")).is_empty();
    if is_password_enabled || has_ip_allowlist {
        notes.push(note(NoteCode::StatusPagePrivate));
    }
    let custom_domain = as_string(field(attributes, "custom_domain"));
    if !custom_domain.is_empty() {
        notes.push(note_with(
            NoteCode::StatusPageCustomDomain,
            [("domain", NoteValue::from(custom_domain))],
        ));
    }
    if ["logo_url", "dark_logo_url", "custom_css"]
        .iter()
        .any(|key| !as_string(field(attributes, key)).is_empty())
    {
        notes.push(note(NoteCode::StatusPageBrandingLeftOut));
    }

    let mut page_subscribers: Vec<ImportedStatusPageSubscriber> = Vec::new();
    for raw in subscribers {
        let subscriber = field(raw, "attributes");
        let Some(email) = clean_email(field(subscriber, "email")) else {
            continue;
        };
        let is_confirmed = !as_string(field(subscriber, "confirmed_at")).is_empty();
        page_subscribers.push(ImportedStatusPageSubscriber {
            source_id: as_string(field(raw, "id")),
            email,
            status_page_source_id: id.clone(),
            resource_keys: as_array(field(subscriber, "status_page_resource_ids"))
                .iter()
                .map(as_string)
                .filter(|key| !key.is_empty())
                .collect(),
            skip_reason: (!is_confirmed).then(|| note(NoteCode::SubscriberNotConfirmed)),
            notes: Vec::new(),
        });
    }

    let allows_subscribers_to_choose_resources = page_subscribers
        .iter()
        .any(|subscriber| !subscriber.resource_keys.is_empty());
    let status_page = ImportedStatusPage {
        source_id: id,
        name: name.clone(),
        description: None,
        page_title: Some(name),
        page_description: None,
        is_public: !is_password_enabled && !has_ip_allowlist,
        history_days: as_number(field(attributes, "history")).filter(|days| *days != 0.0),
        allows_email_subscribers: Some(as_boolean(field(attributes, "subscribable"), false)),
        allows_subscribers_to_choose_resources: Some(allows_subscribers_to_choose_resources),
        is_hidden_from_search_engines: Some(matches!(
            field(attributes, "hide_from_search_engines"),
            Value::Bool(true)
        )),
        groups,
        resources: page_resources,
        notes,
    };
    BetterStackPageRead {
        status_page,
        items,
        subscribers: page_subscribers,
        has_more_subscribers: false,
    }
}

#[cfg(test)]
mod tests {
    //! The adapter against a fixture team in the Uptime API v2's documented
    //! shapes (Node's `BetterStackAdapter.test.ts`): what each monitor type
    //! and heartbeat becomes, what a status page's sections, resources and
    //! subscribers become, and how it reads - only `incidents.betterstack.com`,
    //! page by page, with lists the token may not read said rather than
    //! failed, and subscribers an earlier import brought over read past, so
    //! each import reads the next ones.

    use super::*;
    use crate::tool_import::adapters::better_stack_fixtures::{
        better_stack_api, better_stack_error, better_stack_monitors, better_stack_page,
        better_stack_paged, better_stack_subscribers, BACKUP_HEARTBEAT_ID, BETTER_STACK_TOKEN,
        CHECKOUT_ID, DATABASE_ID, ERROR_FREE_ID, GATEWAY_ID, HOME_ID, INTERNAL_PAGE_ID, MAIL_ID,
        NAMES_ID, ORDERS_ID, PUBLIC_PAGE_ID, SIGNUP_ID, SYNC_HEARTBEAT_ID, SYSLOG_ID,
    };
    use crate::tool_import::adapters::fixture_api::{
        answer_with, context, json, json_status, response, FixtureApi,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, BETTER_STACK_HOST};
    use serde_json::json as value;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// 2026-10-08T12:00:00Z.
    const NOW_MS: i64 = 1_791_460_800_000;

    /// The most records of a kind one read collects.
    const LIMIT: usize = TOOL_IMPORT_MAX_RECORDS_PER_KIND;

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::BetterStack,
            credentials: ToolImportCredentials {
                api_key: BETTER_STACK_TOKEN.to_string(),
                ..ToolImportCredentials::default()
            },
            region: String::new(),
        }
    }

    fn failed(error: ReadError) -> Box<dyn std::error::Error> {
        error.message().to_string().into()
    }

    /// Reads `api` as Node's tests do, reading past the subscribers `imported` names.
    async fn read_from(
        api: &Arc<FixtureApi>,
        imported: Option<&HashSet<String>>,
    ) -> TestResult<ToolImportSnapshot> {
        let (context, _) = context(api, NOW_MS);
        read_passing_over(&settings(), &context, imported)
            .await
            .map_err(failed)
    }

    /// Reads the fixture team.
    async fn read_team() -> TestResult<ToolImportSnapshot> {
        read_from(&better_stack_api(), None).await
    }

    fn monitor_id(id: &str) -> String {
        format!("{BETTER_STACK_MONITOR_PREFIX}{id}")
    }

    fn heartbeat_id(id: &str) -> String {
        format!("{BETTER_STACK_HEARTBEAT_PREFIX}{id}")
    }

    fn item_id(page_id: &str, key: &str) -> String {
        format!("{BETTER_STACK_ITEM_PREFIX}{page_id}-{key}")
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

    fn page_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> TestResult<&'a ImportedStatusPage> {
        snapshot
            .status_pages
            .iter()
            .find(|page| page.source_id == id)
            .ok_or_else(|| format!("No page {id}").into())
    }

    fn interval_changed(every: i64, one_uptime_every: i64) -> ToolImportNote {
        note_with(
            NoteCode::MonitorIntervalChanged,
            [
                ("every", NoteValue::from(every)),
                ("oneUptimeEvery", NoteValue::from(one_uptime_every)),
            ],
        )
    }

    fn could_not_read(kind: Kind) -> ToolImportNote {
        note_with(
            NoteCode::CouldNotRead,
            [("kind", NoteValue::from(kind.as_str()))],
        )
    }

    fn read_limit_reached(kind: Kind) -> ToolImportNote {
        note_with(
            NoteCode::ReadLimitReached,
            [
                ("kind", NoteValue::from(kind.as_str())),
                ("limit", NoteValue::from(LIMIT)),
            ],
        )
    }

    fn range(from: i64, to: i64) -> ImportedStatusCodeRange {
        ImportedStatusCodeRange { from, to }
    }

    fn keyword(value: &str, is_present: bool) -> ImportedKeyword {
        ImportedKeyword {
            value: value.to_string(),
            is_present,
            is_case_sensitive: true,
        }
    }

    fn group(key: &str, name: &str) -> ImportedStatusPageGroup {
        ImportedStatusPageGroup {
            key: key.to_string(),
            name: name.to_string(),
            description: None,
        }
    }

    fn resource(
        key: &str,
        monitor_source_id: &str,
        group_key: Option<&str>,
        display_name: &str,
        display_description: Option<&str>,
        shows_history: bool,
    ) -> ImportedStatusPageResource {
        ImportedStatusPageResource {
            key: key.to_string(),
            monitor_source_id: monitor_source_id.to_string(),
            group_key: group_key.map(ToString::to_string),
            display_name: display_name.to_string(),
            display_description: display_description.map(ToString::to_string),
            show_uptime_percent: shows_history,
            show_status_history_chart: shows_history,
        }
    }

    fn subscriber(
        source_id: &str,
        email: &str,
        resource_keys: &[&str],
        skip_reason: Option<ToolImportNote>,
    ) -> ImportedStatusPageSubscriber {
        ImportedStatusPageSubscriber {
            source_id: source_id.to_string(),
            email: email.to_string(),
            status_page_source_id: PUBLIC_PAGE_ID.to_string(),
            resource_keys: resource_keys.iter().map(ToString::to_string).collect(),
            skip_reason,
            notes: Vec::new(),
        }
    }

    // ---- What a Better Stack team becomes.

    #[tokio::test]
    async fn monitors_then_heartbeats_then_items_tracked_by_hand_then_certificate_monitors_and_the_team_is_named(
    ) -> TestResult {
        let snapshot = read_team().await?;
        assert_eq!(snapshot.source, ToolImportSource::BetterStack);
        assert_eq!(snapshot.account_name.as_deref(), Some("Acme"));
        let ids: Vec<String> = snapshot
            .monitors
            .iter()
            .map(|monitor| monitor.source_id.clone())
            .collect();
        assert_eq!(
            ids,
            vec![
                monitor_id(HOME_ID),
                monitor_id(CHECKOUT_ID),
                monitor_id(ERROR_FREE_ID),
                monitor_id(ORDERS_ID),
                monitor_id(GATEWAY_ID),
                monitor_id(DATABASE_ID),
                monitor_id(MAIL_ID),
                monitor_id(NAMES_ID),
                monitor_id(SYSLOG_ID),
                monitor_id(SIGNUP_ID),
                heartbeat_id(BACKUP_HEARTBEAT_ID),
                heartbeat_id(SYNC_HEARTBEAT_ID),
                item_id(PUBLIC_PAGE_ID, "64"),
                format!("{}:certificate", monitor_id(HOME_ID)),
            ]
        );
        assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
        Ok(())
    }

    #[tokio::test]
    async fn a_status_monitor_is_a_website_monitor_up_on_any_2xx_at_the_closest_pace_oneuptime_offers(
    ) -> TestResult {
        let snapshot = read_team().await?;
        assert_eq!(
            monitor_of(&snapshot, &monitor_id(HOME_ID))?,
            &ImportedMonitor {
                source_id: monitor_id(HOME_ID),
                name: "Home page".to_string(),
                source_type: "status".to_string(),
                monitor_type: Some(WEBSITE.to_string()),
                destination: Some("https://example.com".to_string()),
                http_method: Some("GET".to_string()),
                follow_redirects: Some(true),
                timeout_seconds: Some(30.0),
                interval_seconds: Some(180.0),
                accepted_status_codes: Some(vec![range(200, 299)]),
                is_paused: false,
                notes: vec![interval_changed(180, 120)],
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_monitor_that_warns_before_its_certificate_expires_gets_an_ssl_certificate_monitor(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let certificate = monitor_of(&snapshot, &format!("{}:certificate", monitor_id(HOME_ID)))?;
        assert_eq!(certificate.name, "Home page certificate");
        assert_eq!(certificate.monitor_type.as_deref(), Some("SSL Certificate"));
        assert_eq!(
            certificate.destination.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(certificate.certificate_expiry_warning_days, Some(14.0));
        assert_eq!(certificate.interval_seconds, Some(3600.0));
        Ok(())
    }

    #[tokio::test]
    async fn keyword_monitors_look_for_the_word_matched_by_case_and_keyword_absence_looks_for_it_missing(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let checkout = monitor_of(&snapshot, &monitor_id(CHECKOUT_ID))?;
        assert_eq!(checkout.source_type, "keyword");
        assert_eq!(checkout.monitor_type.as_deref(), Some(WEBSITE));
        // HEAD brings no page to look in.
        assert_eq!(checkout.http_method.as_deref(), Some("GET"));
        assert_eq!(checkout.follow_redirects, Some(false));
        assert_eq!(checkout.keyword, Some(keyword("Pay now", true)));
        assert!(checkout.notes.is_empty(), "{:?}", checkout.notes);
        let error_free = monitor_of(&snapshot, &monitor_id(ERROR_FREE_ID))?;
        assert_eq!(error_free.source_type, "keyword absence");
        assert_eq!(error_free.keyword, Some(keyword("Exception", false)));
        Ok(())
    }

    #[tokio::test]
    async fn an_expected_status_code_monitor_that_posts_is_an_api_monitor_up_on_its_codes_without_its_secrets(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let orders = monitor_of(&snapshot, &monitor_id(ORDERS_ID))?;
        assert_eq!(orders.source_type, "expected status code");
        assert_eq!(orders.monitor_type.as_deref(), Some(API));
        assert_eq!(orders.http_method.as_deref(), Some("POST"));
        assert_eq!(
            orders.request_headers,
            Some(BTreeMap::from([("X-Team".to_string(), "shop".to_string())]))
        );
        assert_eq!(orders.request_body.as_deref(), Some("{\"ping\":true}"));
        assert_eq!(
            orders.accepted_status_codes,
            Some(vec![range(200, 202), range(204, 204)])
        );
        assert!(orders.is_paused);
        assert_eq!(
            orders.notes,
            vec![
                note_with(
                    NoteCode::MonitorHeaderLeftOut,
                    [("header", NoteValue::from("Authorization"))],
                ),
                note(NoteCode::MonitorSignInLeftOut),
                note(NoteCode::MonitorPaused),
            ]
        );
        let everything = serde_json::to_string(&snapshot)?;
        assert!(!everything.contains("never-read"));
        assert!(!everything.contains("orders-secret"));
        Ok(())
    }

    #[tokio::test]
    async fn ping_tcp_with_its_timeout_in_milliseconds_and_mail_monitors_and_a_mail_monitor_checks_its_first_port(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let gateway = monitor_of(&snapshot, &monitor_id(GATEWAY_ID))?;
        assert_eq!(gateway.monitor_type.as_deref(), Some(PING));
        assert_eq!(gateway.destination.as_deref(), Some("10.0.0.1"));
        assert_eq!(gateway.notes, vec![interval_changed(30, 60)]);
        let database = monitor_of(&snapshot, &monitor_id(DATABASE_ID))?;
        assert_eq!(database.source_type, "TCP");
        assert_eq!(database.monitor_type.as_deref(), Some(PORT));
        assert_eq!(database.destination.as_deref(), Some("db.example.com"));
        assert_eq!(database.port, Some(5432));
        assert_eq!(database.timeout_seconds, Some(5.0));
        assert!(database.notes.is_empty(), "{:?}", database.notes);
        let mail = monitor_of(&snapshot, &monitor_id(MAIL_ID))?;
        assert_eq!(mail.source_type, "SMTP");
        assert_eq!(mail.monitor_type.as_deref(), Some(PORT));
        assert_eq!(mail.port, Some(25));
        assert_eq!(
            mail.notes,
            vec![note_with(
                NoteCode::MonitorChecksPortOnly,
                [("protocol", NoteValue::from("SMTP"))],
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_dns_monitor_looks_up_the_name_it_queries_asking_the_server_it_names() -> TestResult {
        let snapshot = read_team().await?;
        let names = monitor_of(&snapshot, &monitor_id(NAMES_ID))?;
        assert_eq!(names.monitor_type.as_deref(), Some(DNS));
        assert_eq!(names.destination.as_deref(), Some("example.com"));
        assert_eq!(names.dns_server.as_deref(), Some("1.1.1.1"));
        assert_eq!(names.notes, vec![note(NoteCode::MonitorDnsAnswersLeftOut)]);
        Ok(())
    }

    #[tokio::test]
    async fn udp_and_playwright_monitors_are_named_as_left_out() -> TestResult {
        let snapshot = read_team().await?;
        let syslog = monitor_of(&snapshot, &monitor_id(SYSLOG_ID))?;
        assert_eq!(syslog.source_type, "UDP");
        assert_eq!(syslog.monitor_type, None);
        let signup = monitor_of(&snapshot, &monitor_id(SIGNUP_ID))?;
        assert_eq!(signup.source_type, "Playwright");
        assert_eq!(signup.monitor_type, None);
        assert_eq!(
            signup.destination.as_deref(),
            Some("https://example.com/signup")
        );
        Ok(())
    }

    #[tokio::test]
    async fn heartbeats_wait_their_period_and_grace_apart_from_a_monitor_with_the_same_id(
    ) -> TestResult {
        let snapshot = read_team().await?;
        assert_eq!(
            monitor_of(&snapshot, &heartbeat_id(BACKUP_HEARTBEAT_ID))?,
            &ImportedMonitor {
                source_id: heartbeat_id(BACKUP_HEARTBEAT_ID),
                name: "Nightly backup".to_string(),
                source_type: "heartbeat".to_string(),
                monitor_type: Some(INCOMING_REQUEST.to_string()),
                interval_seconds: Some(86400.0),
                heartbeat_timeout_seconds: Some(90000.0),
                is_paused: false,
                notes: vec![note(NoteCode::MonitorNewHeartbeatAddress)],
                ..ImportedMonitor::default()
            }
        );
        let sync = monitor_of(&snapshot, &heartbeat_id(SYNC_HEARTBEAT_ID))?;
        assert_eq!(sync.name, "Hourly sync");
        assert_eq!(sync.heartbeat_timeout_seconds, Some(3600.0));
        assert!(sync.is_paused);
        assert_eq!(
            sync.notes,
            vec![
                note(NoteCode::MonitorNewHeartbeatAddress),
                note(NoteCode::MonitorPaused),
            ]
        );
        assert_eq!(
            monitor_of(&snapshot, &monitor_id(SYNC_HEARTBEAT_ID))?.name,
            "Checkout"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_status_pages_sections_are_its_groups_and_what_it_shows_its_resources_in_the_pages_order(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let page = page_of(&snapshot, PUBLIC_PAGE_ID)?;
        assert_eq!(
            page.groups,
            vec![group("50", "API"), group("51", "Website")]
        );
        assert_eq!(
            page.resources,
            vec![
                resource(
                    "62",
                    &monitor_id(ORDERS_ID),
                    Some("50"),
                    "Orders",
                    None,
                    false
                ),
                resource(
                    "61",
                    &monitor_id(HOME_ID),
                    Some("51"),
                    "Home page",
                    Some("Our website"),
                    true,
                ),
                resource(
                    "63",
                    &heartbeat_id(SYNC_HEARTBEAT_ID),
                    Some("51"),
                    "Sync",
                    None,
                    true,
                ),
                resource(
                    "64",
                    &item_id(PUBLIC_PAGE_ID, "64"),
                    None,
                    "Support desk",
                    None,
                    false,
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_item_tracked_by_hand_becomes_a_manual_monitor_and_a_resource_oneuptime_cannot_show_is_named(
    ) -> TestResult {
        let snapshot = read_team().await?;
        assert_eq!(
            monitor_of(&snapshot, &item_id(PUBLIC_PAGE_ID, "64"))?,
            &ImportedMonitor {
                source_id: item_id(PUBLIC_PAGE_ID, "64"),
                name: "Support desk".to_string(),
                source_type: "manually tracked item".to_string(),
                monitor_type: Some(MANUAL.to_string()),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        assert_eq!(
            page_of(&snapshot, PUBLIC_PAGE_ID)?.notes,
            vec![
                note_with(
                    NoteCode::StatusPageResourceNotSupported,
                    [("name", NoteValue::from("Deploys"))],
                ),
                note_with(
                    NoteCode::StatusPageCustomDomain,
                    [("domain", NoteValue::from("status.acme.com"))],
                ),
                note(NoteCode::StatusPageBrandingLeftOut),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_public_page_keeps_its_history_subscriptions_and_search_setting_and_a_page_behind_a_password_comes_over_private(
    ) -> TestResult {
        let snapshot = read_team().await?;
        let public = page_of(&snapshot, PUBLIC_PAGE_ID)?;
        assert_eq!(public.name, "Acme");
        assert_eq!(public.page_title.as_deref(), Some("Acme"));
        assert!(public.is_public);
        assert_eq!(public.history_days, Some(90.0));
        assert_eq!(public.allows_email_subscribers, Some(true));
        assert_eq!(public.allows_subscribers_to_choose_resources, Some(true));
        assert_eq!(public.is_hidden_from_search_engines, Some(false));
        assert_eq!(
            page_of(&snapshot, INTERNAL_PAGE_ID)?,
            &ImportedStatusPage {
                source_id: INTERNAL_PAGE_ID.to_string(),
                name: "Internal".to_string(),
                description: None,
                page_title: Some("Internal".to_string()),
                page_description: None,
                is_public: false,
                history_days: None,
                allows_email_subscribers: Some(false),
                allows_subscribers_to_choose_resources: Some(false),
                is_hidden_from_search_engines: Some(true),
                groups: Vec::new(),
                resources: vec![resource(
                    "66",
                    &monitor_id(DATABASE_ID),
                    None,
                    "Database",
                    None,
                    true,
                )],
                notes: vec![note(NoteCode::StatusPagePrivate)],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn email_subscribers_come_with_the_parts_they_follow_and_one_who_never_confirmed_is_named_not_brought(
    ) -> TestResult {
        let snapshot = read_team().await?;
        assert_eq!(
            snapshot.status_page_subscribers,
            vec![
                subscriber("71", "ann@example.com", &[], None),
                subscriber(
                    "72",
                    "bob@example.com",
                    &[],
                    Some(note(NoteCode::SubscriberNotConfirmed)),
                ),
                subscriber("73", "carol@example.com", &["61", "63"], None),
            ]
        );
        Ok(())
    }

    // ---- How it reads.

    #[tokio::test]
    async fn only_incidents_betterstack_com_the_token_as_a_bearer_header_250_a_page() -> TestResult
    {
        let api = better_stack_api();
        let (context, pacer) = context(&api, NOW_MS);
        read(&settings(), &context).await.map_err(failed)?;
        let urls = api.urls();
        assert!(!urls.is_empty());
        assert!(urls
            .iter()
            .all(|url| url.host_str() == Some(BETTER_STACK_HOST)));
        let authorization = format!("Bearer {BETTER_STACK_TOKEN}");
        let requests = api.requests();
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && *value == authorization)));
        assert!(urls.iter().all(|url| {
            FixtureApi::query_of(url, "per_page").as_deref() == Some("250")
                && FixtureApi::query_of(url, "page").as_deref() == Some("1")
        }));
        // Each list once, in Node's order: the checks, then each page's parts.
        let paths: Vec<String> = urls.iter().map(|url| url.path().to_string()).collect();
        assert_eq!(
            paths,
            [
                "/api/v2/monitors",
                "/api/v2/heartbeats",
                "/api/v2/status-pages",
                "/api/v2/status-pages/4001/sections",
                "/api/v2/status-pages/4001/resources",
                "/api/v2/status-pages/4001/subscribers",
                "/api/v2/status-pages/4002/sections",
                "/api/v2/status-pages/4002/resources",
                "/api/v2/status-pages/4002/subscribers",
            ]
        );
        assert_eq!(pacer.waits(), vec![300; requests.len().saturating_sub(1)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_is_read_page_after_page_while_it_says_there_is_a_next_one() -> TestResult {
        let monitors = better_stack_monitors();
        let api = better_stack_api();
        api.route_with_query(
            "/api/v2/monitors",
            &[("page", "1")],
            vec![json(better_stack_page(
                monitors.get(0..2).ok_or("two monitors")?.to_vec(),
                Some("https://incidents.betterstack.com/api/v2/monitors?page=2"),
            ))],
        )
        .route_with_query(
            "/api/v2/monitors",
            &[("page", "2")],
            vec![json(better_stack_page(
                monitors.get(2..3).ok_or("a third monitor")?.to_vec(),
                None,
            ))],
        );
        let snapshot = read_from(&api, None).await?;
        assert_eq!(api.calls_to("/api/v2/monitors").len(), 2);
        let ids: Vec<String> = snapshot
            .monitors
            .iter()
            .filter(|monitor| monitor.source_id.starts_with(BETTER_STACK_MONITOR_PREFIX))
            .map(|monitor| monitor.source_id.clone())
            .collect();
        assert_eq!(
            ids,
            vec![
                monitor_id(HOME_ID),
                monitor_id(CHECKOUT_ID),
                monitor_id(ERROR_FREE_ID),
                format!("{}:certificate", monitor_id(HOME_ID)),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_team_with_more_monitors_than_one_read_collects_stops_at_the_limit_and_says_so(
    ) -> TestResult {
        let api = better_stack_api();
        api.route(
            "/api/v2/monitors",
            vec![answer_with(|_, url| {
                let page: usize = FixtureApi::query_of(url, "page")
                    .and_then(|page| page.parse().ok())
                    .unwrap_or(0);
                let data: Vec<Value> = (0..250)
                    .map(|index| {
                        value!({
                            "id": (page * 1000 + index).to_string(),
                            "type": "monitor",
                            "attributes": {
                                "pronounceable_name": format!("Site {page}-{index}"),
                                "monitor_type": "status",
                                "url": format!("https://site-{page}-{index}.example.com"),
                            },
                        })
                    })
                    .collect();
                response(
                    better_stack_page(
                        data,
                        Some("https://incidents.betterstack.com/api/v2/monitors?page=next"),
                    ),
                    200,
                )
            })],
        );
        let snapshot = read_from(&api, None).await?;
        assert_eq!(api.calls_to("/api/v2/monitors").len(), LIMIT / 250);
        assert_eq!(snapshot.monitors.len(), LIMIT);
        assert!(
            snapshot.notes.contains(&read_limit_reached(Kind::Monitor)),
            "{:?}",
            snapshot.notes
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_token_stops_the_read_with_what_to_check() -> TestResult {
        let api = better_stack_api();
        api.route(
            "/api/v2/monitors",
            vec![json_status(
                better_stack_error("Invalid Team API token"),
                401,
            )],
        );
        let (context, _) = context(&api, NOW_MS);
        let failure = read(&settings(), &context)
            .await
            .err()
            .ok_or("the read should stop")?;
        assert_eq!(
            failure,
            ReadError::Read("Better Stack did not accept the API key. Check that you copied the whole token, and that it is a team's Uptime API token from Better Stack > API tokens > Team-based tokens.".to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn status_pages_the_token_may_not_read_are_said_and_the_monitors_still_come() -> TestResult
    {
        let api = better_stack_api();
        api.route(
            "/api/v2/status-pages",
            vec![json_status(better_stack_error("Forbidden"), 403)],
        );
        let snapshot = read_from(&api, None).await?;
        assert!(snapshot.status_pages.is_empty());
        assert!(snapshot.status_page_subscribers.is_empty());
        assert_eq!(snapshot.notes, vec![could_not_read(Kind::StatusPage)]);
        // No page, so no item tracked by hand either.
        assert_eq!(
            snapshot.monitors.len(),
            better_stack_monitors().len() - 1 + 3
        );
        Ok(())
    }

    #[tokio::test]
    async fn subscribers_the_token_may_not_read_are_said_once_and_the_pages_still_come(
    ) -> TestResult {
        let api = better_stack_api();
        api.route(
            &format!("/api/v2/status-pages/{PUBLIC_PAGE_ID}/subscribers"),
            vec![json_status(better_stack_error("Forbidden"), 403)],
        )
        .route(
            &format!("/api/v2/status-pages/{INTERNAL_PAGE_ID}/subscribers"),
            vec![json_status(better_stack_error("Forbidden"), 403)],
        );
        let snapshot = read_from(&api, None).await?;
        assert_eq!(snapshot.status_pages.len(), 2);
        assert!(snapshot.status_page_subscribers.is_empty());
        assert_eq!(
            snapshot.notes,
            vec![could_not_read(Kind::StatusPageSubscriber)]
        );
        Ok(())
    }

    // ---- Subscribers an earlier import brought over.

    fn subscribers_path() -> String {
        format!("/api/v2/status-pages/{PUBLIC_PAGE_ID}/subscribers")
    }

    /// The public page with these subscribers, paged as Better Stack pages them.
    fn page_with(subscribers: Vec<Value>) -> Arc<FixtureApi> {
        let api = better_stack_api();
        api.route(&subscribers_path(), vec![better_stack_paged(subscribers)]);
        api
    }

    fn ids_of(snapshot: &ToolImportSnapshot) -> Vec<String> {
        snapshot
            .status_page_subscribers
            .iter()
            .map(|subscriber| subscriber.source_id.clone())
            .collect()
    }

    fn subscriber_ids(from: usize, count: usize) -> Vec<String> {
        better_stack_subscribers(count, from)
            .iter()
            .map(|subscriber| as_string(field(subscriber, "id")))
            .collect()
    }

    #[tokio::test]
    async fn subscribers_brought_over_are_read_past_without_being_counted_so_each_read_collects_the_next_ones(
    ) -> TestResult {
        let total = 2 * LIMIT + 2000;
        let subscribers = better_stack_subscribers(total, 0);

        let first_api = page_with(subscribers.clone());
        let first = read_from(&first_api, None).await?;
        assert_eq!(ids_of(&first), subscriber_ids(0, LIMIT));
        assert_eq!(
            first.notes,
            vec![read_limit_reached(Kind::StatusPageSubscriber)]
        );
        assert_eq!(first_api.calls_to(&subscribers_path()).len(), LIMIT / 250);

        // The first ones came over: the next read collects the ones after them.
        let brought_over: HashSet<String> = ids_of(&first).into_iter().collect();
        let second = read_from(&page_with(subscribers.clone()), Some(&brought_over)).await?;
        assert_eq!(ids_of(&second), subscriber_ids(LIMIT, LIMIT));
        assert_eq!(
            second.notes,
            vec![read_limit_reached(Kind::StatusPageSubscriber)]
        );

        // And the one after that, the rest - reading every page to get there.
        let third_api = page_with(subscribers);
        let brought_over: HashSet<String> =
            ids_of(&first).into_iter().chain(ids_of(&second)).collect();
        let third = read_from(&third_api, Some(&brought_over)).await?;
        assert_eq!(ids_of(&third), subscriber_ids(2 * LIMIT, 2000));
        assert!(third.notes.is_empty(), "{:?}", third.notes);
        assert_eq!(third_api.calls_to(&subscribers_path()).len(), total / 250);
        Ok(())
    }

    #[tokio::test]
    async fn a_page_with_as_many_subscribers_as_one_read_collects_is_read_whole_and_one_with_more_stops_at_the_limit(
    ) -> TestResult {
        let whole = read_from(&page_with(better_stack_subscribers(LIMIT, 0)), None).await?;
        assert_eq!(ids_of(&whole), subscriber_ids(0, LIMIT));
        assert!(whole.notes.is_empty(), "{:?}", whole.notes);

        let cut = read_from(&page_with(better_stack_subscribers(LIMIT + 1, 0)), None).await?;
        assert_eq!(ids_of(&cut), subscriber_ids(0, LIMIT));
        assert_eq!(
            cut.notes,
            vec![read_limit_reached(Kind::StatusPageSubscriber)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_subscribers_are_read_past_and_monitors_heartbeats_pages_sections_and_resources_are_read_whole(
    ) -> TestResult {
        let everything = read_team().await?;
        let given: HashSet<String> = [
            // Every monitor, heartbeat, page, section and resource of the team.
            HOME_ID,
            CHECKOUT_ID,
            ERROR_FREE_ID,
            ORDERS_ID,
            GATEWAY_ID,
            DATABASE_ID,
            MAIL_ID,
            NAMES_ID,
            SYSLOG_ID,
            SIGNUP_ID,
            BACKUP_HEARTBEAT_ID,
            SYNC_HEARTBEAT_ID,
            PUBLIC_PAGE_ID,
            INTERNAL_PAGE_ID,
            "50",
            "51",
            "61",
            "62",
            "63",
            "64",
            "65",
            "66",
            // And one subscriber, who came over before.
            "71",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let snapshot = read_from(&better_stack_api(), Some(&given)).await?;
        assert_eq!(snapshot.monitors.len(), 14);
        assert_eq!(snapshot.monitors, everything.monitors);
        assert_eq!(snapshot.status_pages, everything.status_pages);
        assert_eq!(ids_of(&snapshot), ["72", "73"]);
        assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
        Ok(())
    }

    #[tokio::test]
    async fn the_ones_that_never_came_over_are_read_again_before_the_next_ones() -> TestResult {
        // The first hundred never confirmed, so no import brings them over.
        let mut subscribers = better_stack_subscribers(LIMIT + 300, 0);
        for subscriber in subscribers.iter_mut().take(100) {
            if let Some(attributes) = subscriber
                .get_mut("attributes")
                .and_then(Value::as_object_mut)
            {
                attributes.insert("confirmed_at".to_string(), Value::Null);
            }
        }

        let first = read_from(&page_with(subscribers.clone()), None).await?;
        assert_eq!(ids_of(&first), subscriber_ids(0, LIMIT));
        assert_eq!(
            first.notes,
            vec![read_limit_reached(Kind::StatusPageSubscriber)]
        );

        // Everyone the first read found who could come over did.
        let brought_over: HashSet<String> = first
            .status_page_subscribers
            .iter()
            .filter(|subscriber| subscriber.skip_reason.is_none())
            .map(|subscriber| subscriber.source_id.clone())
            .collect();
        assert_eq!(brought_over.len(), LIMIT - 100);

        let second = read_from(&page_with(subscribers), Some(&brought_over)).await?;
        let mut expected = subscriber_ids(0, 100);
        expected.extend(subscriber_ids(LIMIT, 300));
        assert_eq!(ids_of(&second), expected);
        let reasons: Vec<Option<ToolImportNote>> = second
            .status_page_subscribers
            .iter()
            .take(100)
            .map(|subscriber| subscriber.skip_reason.clone())
            .collect();
        assert_eq!(
            reasons,
            vec![Some(note(NoteCode::SubscriberNotConfirmed)); 100]
        );
        assert!(second.notes.is_empty(), "{:?}", second.notes);
        Ok(())
    }
}
