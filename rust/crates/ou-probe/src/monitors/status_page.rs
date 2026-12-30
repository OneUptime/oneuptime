//! External Status Page monitor (`ExternalStatusPageMonitor`):
//! Auto-detects and parses Atlassian Statuspage JSON, incident.io JSON,
//! OneUptime Status Page JSON, RSS 2.0 XML, and Atom XML with strict XML element/depth
//! bounds, component group & component name filtering, and active incident counts.

use crate::monitors::online_check::OnlineCheck;
use crate::monitors::step_limits::{can_retry, probe_timeout_failure_cause, RETRY_PAUSE};
use crate::monitors::website_api::{
    execute_http_monitor, ApiRequestBody, HttpMonitorOutcome, HttpMonitorRequestConfig,
};
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use crate::unreadable;
use crate::wire::{
    ExternalStatusPageMonitorResponse, ExternalStatusPageProviderType, ProbeAttempt,
};
use chrono::{DateTime, Utc};
use http::Method;
use ou_http_kit::SsrfPolicy;
use ou_sandbox::js::date as js_date;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Duration, Instant};
use url::Url;
use uuid::Uuid;

mod scope;

pub use scope::PageScope;

/// Exact OneUptime refusal messages when `OneUptime` provider is explicitly chosen
/// (`ExternalStatusPageReading.ts`).
pub const ONEUPTIME_PRIVATE_MESSAGE: &str = "This status page is private: only people who sign in to it, or who know its password, can read it. Only a public status page can be watched.";
pub const ONEUPTIME_IP_NOT_ALLOWED_MESSAGE: &str = "This status page lets in only the IP addresses on its allowlist, and this probe's address is not one of them. Add the probe's address to the allowlist, or watch the page from a probe inside that network.";

/// What the check says of a OneUptime page's component that the page gives no status, instead of
/// the status's name. The Dashboard knows these sentences and has them in its reader's language
/// (`ExternalStatusPageReading.ts`).
const ONEUPTIME_STATUS_NOT_SHOWN: &str = "The status page does not show this resource's status.";
const ONEUPTIME_NOT_MONITORED: &str = "The status page shows this resource as not monitored.";
const ONEUPTIME_UNDER_MAINTENANCE: &str = "Under maintenance";

/// Maximum XML elements materialized from a status feed (`5000`).
pub const MAX_STATUS_FEED_XML_ELEMENTS: usize = 5000;
/// Maximum XML nesting depth allowed (`64`).
pub const MAX_STATUS_FEED_XML_DEPTH: usize = 64;
/// Feed items published within the last 24 hours count as active incidents.
pub const FEED_ACTIVE_WINDOW_SECS: i64 = 24 * 60 * 60;

/// Query options for `ExternalStatusPageMonitor`.
#[derive(Debug, Clone)]
pub struct ExternalStatusPageConfig {
    /// Status page URL or feed URL.
    pub url: String,
    /// Explicit provider type or `ExternalStatusPageProviderType::Auto`.
    pub provider: ExternalStatusPageProviderType,
    /// What the monitor watches of the page.
    pub scope: PageScope,
    /// Request timeout.
    pub timeout: Duration,
    /// SSRF policy for outbound HTTP requests.
    pub ssrf_policy: SsrfPolicy,
    /// The certificate authorities of your own trusted beside the public ones.
    pub trusted_cas: TrustedCas,
    /// The proxy the requests go through.
    pub proxy: ProbeProxy,
    /// Optional private-network refusal hint (`PrivateNetworkMonitorPolicy.getRefusalHint`).
    pub private_network_hint: Option<String>,
}

#[derive(Debug, Clone)]
struct ParsedPageContents {
    provider: ExternalStatusPageProviderType,
    /// The status the page gives itself. A page that gives none is as its components are.
    overall_status: Option<String>,
    components: Vec<PageComponent>,
    active_incidents: Vec<ParsedIncident>,
}

/// A component of a page.
#[derive(Debug, Clone)]
struct PageComponent {
    name: String,
    status: String,
    description: Option<String>,
    group_name: Option<String>,
    /// The page's id of it, which tells two components of one name apart.
    key: Option<String>,
    /// False when the page says that nothing checks it: its status then says nothing.
    is_monitored: bool,
}

#[derive(Debug, Clone)]
struct ParsedIncident {
    name: String,
    /// The components it affects, by their names and by the page's ids of them.
    affected_component_names: Vec<String>,
    affected_component_keys: Vec<String>,
}

#[derive(Debug, Clone)]
enum ParsePayloadError {
    /// Body is not a recognized status page JSON/feed (e.g., a web page or another XML document):
    /// `fetch_status_page` falls back to basic HTTP `"reachable"`.
    NotStatusFeed,
    /// XML payload tripped a safety guard (DTD/ENTITY declaration, max element count,
    /// or max nesting depth): `fetch_status_page` MUST fail closed (`is_online: false`).
    XmlSafety(String),
}

/// Auto-detects the status page format from `body` (or uses `hint`) and parses into
/// `ExternalStatusPageMonitorResponse` with scope filtering applied.
#[cfg(test)]
pub fn parse_status_page_payload(
    body: &str,
    hint: ExternalStatusPageProviderType,
    component_group_name: Option<&str>,
    component_names: &[String],
    response_time_in_ms: f64,
    now: DateTime<Utc>,
) -> Result<ExternalStatusPageMonitorResponse, String> {
    let scope = PageScope::new(component_group_name, component_names);
    parse_status_page_payload_classified(body, hint, &scope, response_time_in_ms, now).map_err(
        |refused| match refused {
            ParsePayloadError::NotStatusFeed => "no status page".to_string(),
            ParsePayloadError::XmlSafety(reason) => reason,
        },
    )
}

fn parse_status_page_payload_classified(
    body: &str,
    hint: ExternalStatusPageProviderType,
    scope: &PageScope,
    response_time_in_ms: f64,
    now: DateTime<Utc>,
) -> Result<ExternalStatusPageMonitorResponse, ParsePayloadError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(ParsePayloadError::NotStatusFeed);
    }

    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed)
            .ok()
            .and_then(|json| parse_json_status_page(&json, &hint))
            .map(|contents| scope.answer_of_page(contents, response_time_in_ms))
            .ok_or(ParsePayloadError::NotStatusFeed);
    }

    if trimmed.starts_with('<') {
        let feed = parse_xml_feed(trimmed, now)?;
        return Ok(scope.answer_of_feed(feed, response_time_in_ms));
    }

    Err(ParsePayloadError::NotStatusFeed)
}

/// Reads JSON as what the chosen provider's pages answer, else as what it looks like. Other JSON
/// says nothing of a status.
fn parse_json_status_page(
    json: &Value,
    chosen: &ExternalStatusPageProviderType,
) -> Option<ParsedPageContents> {
    let has = |field: &str| json.pointer(field).is_some();
    let has_list = |field: &str| json.pointer(field).is_some_and(Value::is_array);
    let is_atlassian = json
        .pointer("/status/indicator")
        .is_some_and(Value::is_string)
        || has_list("/components")
        || has_list("/incidents");
    let of_the_chosen = match chosen {
        ExternalStatusPageProviderType::AtlassianStatuspage if is_atlassian => {
            Some(parse_atlassian(json))
        }
        ExternalStatusPageProviderType::IncidentIo => parse_incident_io_checked(json),
        ExternalStatusPageProviderType::OneUptime => parse_oneuptime_summary_checked(json),
        _ => None,
    };
    if of_the_chosen.is_some() {
        return of_the_chosen;
    }
    if has("/ongoing_incidents") || has("/summary/ongoing_incidents") || has("/affected_components")
    {
        return Some(parse_incident_io(json));
    }
    if has("/overallStatus") || has("/resources") || has("/activeIncidents") {
        return Some(parse_oneuptime(json));
    }
    is_atlassian.then(|| parse_atlassian(json))
}

/// Builds the three Atlassian Statuspage v2 API URLs under `status_page_url`
/// (`ExternalStatusPageReading.getAtlassianUrls`).
pub fn get_atlassian_urls(status_page_url: &str) -> (String, String, String) {
    let base = status_page_url.trim().trim_end_matches('/');
    (
        format!("{base}/api/v2/status.json"),
        format!("{base}/api/v2/components.json"),
        format!("{base}/api/v2/incidents/unresolved.json"),
    )
}

/// Builds the incident.io proxy URL (`<origin>/proxy/<hostname>`) for `status_page_url`
/// (`ExternalStatusPageReading.getIncidentIoUrl`).
pub fn get_incident_io_url(status_page_url: &str) -> Option<String> {
    let trimmed = status_page_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let origin = match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    Some(format!("{origin}/proxy/{bare_host}"))
}

/// Builds the OneUptime Status Page summary API URL
/// (`StatusPageSummaryUtil.getSummaryUrl`):
/// `/status-page/<uuid>` -> `<origin>/status-page-api/summary/<uuid>`,
/// otherwise `<origin>/status-page-api/summary/<hostname>`.
pub fn get_oneuptime_summary_url(status_page_url: &str) -> Option<String> {
    let trimmed = status_page_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let hostname = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if hostname.is_empty() {
        return None;
    }
    let origin = match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    let segments: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
    let page_key = if segments
        .first()
        .is_some_and(|s| s.eq_ignore_ascii_case("status-page"))
    {
        segments
            .get(1)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .map(|id| id.to_ascii_lowercase())
            .unwrap_or(hostname)
    } else {
        hostname
    };
    Some(format!("{origin}/status-page-api/summary/{page_key}"))
}

fn parse_atlassian_page_status(json: &Value) -> Option<String> {
    let status = json.get("status")?.as_object()?;
    let indicator = status
        .get("indicator")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let desc = status
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(desc.unwrap_or(indicator).to_string())
}

/// A field that holds a text, `None` when there is nothing in it.
fn text_of<'a>(json: &'a Value, field: &str) -> Option<&'a str> {
    let text = json.get(field).and_then(Value::as_str).map(str::trim);
    text.filter(|text| !text.is_empty())
}

fn parse_atlassian_components(json: &Value) -> (Vec<PageComponent>, BTreeMap<String, String>) {
    let mut group_id_to_name = BTreeMap::new();
    let mut comp_id_to_name = BTreeMap::new();
    let mut components = Vec::new();
    let Some(comps) = json.get("components").and_then(Value::as_array) else {
        return (components, comp_id_to_name);
    };
    for c in comps {
        if c.get("group").and_then(Value::as_bool) == Some(true) {
            if let (Some(id), Some(name)) = (text_of(c, "id"), text_of(c, "name")) {
                group_id_to_name.insert(id.to_string(), name.to_string());
            }
        }
    }
    for c in comps {
        let Some(name) = text_of(c, "name") else {
            continue;
        };
        let id = text_of(c, "id");
        if let Some(id) = id {
            comp_id_to_name.insert(id.to_string(), name.to_string());
        }
        let is_group = c.get("group").and_then(Value::as_bool).unwrap_or(false);
        // Without a status it is not a component as Atlassian describes one.
        let Some(status) = text_of(c, "status").filter(|_| !is_group) else {
            continue;
        };
        components.push(PageComponent {
            name: name.to_string(),
            // Keep Atlassian's exact component status words (`degraded_performance`,
            // `partial_outage`, `major_outage`, `under_maintenance`, `operational`).
            status: normalize_component_status(status),
            description: text_of(c, "description").map(ToString::to_string),
            group_name: text_of(c, "group_id")
                .and_then(|gid| group_id_to_name.get(gid))
                .cloned(),
            key: id.map(ToString::to_string),
            is_monitored: true,
        });
    }
    (components, comp_id_to_name)
}

fn parse_atlassian_incidents(
    json: &Value,
    comp_id_to_name: &BTreeMap<String, String>,
) -> Vec<ParsedIncident> {
    let mut active_incidents = Vec::new();
    let Some(incidents) = json.get("incidents").and_then(Value::as_array) else {
        return active_incidents;
    };
    for inc in incidents {
        let st = inc
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if st == "resolved" || st == "postmortem" || st == "completed" {
            continue;
        }
        let name = inc
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown incident")
            .to_string();
        let affected = inc.get("components").and_then(Value::as_array);
        let affected = affected.map_or(&[][..], Vec::as_slice);
        active_incidents.push(ParsedIncident {
            name,
            affected_component_names: affected
                .iter()
                .filter_map(|c| {
                    let known = || comp_id_to_name.get(text_of(c, "id")?).map(String::as_str);
                    Some(text_of(c, "name").or_else(known)?.to_string())
                })
                .collect(),
            affected_component_keys: affected
                .iter()
                .filter_map(|c| Some(text_of(c, "id")?.to_string()))
                .collect(),
        });
    }
    active_incidents
}

fn parse_atlassian(json: &Value) -> ParsedPageContents {
    let (components, comp_id_to_name) = parse_atlassian_components(json);
    let active_incidents = parse_atlassian_incidents(json, &comp_id_to_name);

    let indicator = json.pointer("/status/indicator").and_then(Value::as_str);

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::AtlassianStatuspage,
        overall_status: indicator.map(normalize_status),
        components,
        active_incidents,
    }
}

fn parse_incident_io_checked(json: &Value) -> Option<ParsedPageContents> {
    let obj = json.as_object()?;
    let summary = obj.get("summary").and_then(Value::as_object);
    let structure = obj
        .get("structure")
        .or_else(|| summary.and_then(|s| s.get("structure")))
        .and_then(Value::as_object);
    let structure_items = structure
        .and_then(|s| s.get("items"))
        .and_then(Value::as_array);

    let has_summary_components = summary
        .and_then(|s| s.get("components"))
        .and_then(Value::as_array)
        .is_some();
    let has_ongoing = obj
        .get("ongoing_incidents")
        .and_then(Value::as_array)
        .is_some()
        || summary
            .and_then(|s| s.get("ongoing_incidents"))
            .and_then(Value::as_array)
            .is_some();
    let has_affected = obj
        .get("affected_components")
        .and_then(Value::as_array)
        .is_some()
        || summary
            .and_then(|s| s.get("affected_components"))
            .and_then(Value::as_array)
            .is_some();

    if structure_items.is_none_or(Vec::is_empty)
        && !has_summary_components
        && !has_ongoing
        && !has_affected
    {
        return None;
    }

    Some(parse_incident_io(json))
}

fn parse_incident_io(json: &Value) -> ParsedPageContents {
    let root = json.get("summary").unwrap_or(json);
    let mut comp_by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut components: Vec<PageComponent> = Vec::new();

    let mut ensure_comp =
        |id: Option<&str>, name: Option<&str>, status: Option<&str>, group: Option<&str>| {
            let trimmed_id = id.map(str::trim).filter(|s| !s.is_empty());
            let trimmed_name = name.map(str::trim).filter(|s| !s.is_empty());
            if let Some(cid) = trimmed_id {
                if let Some(&idx) = comp_by_id.get(cid) {
                    if let Some(n) = trimmed_name {
                        if components[idx].name == cid {
                            components[idx].name = n.to_string();
                        }
                    }
                    if let Some(st) = status.map(str::trim).filter(|s| !s.is_empty()) {
                        components[idx].status = normalize_component_status(st);
                    }
                    if let Some(g) = group.map(str::trim).filter(|s| !s.is_empty()) {
                        components[idx].group_name = Some(g.to_string());
                    }
                    return;
                }
                let idx = components.len();
                comp_by_id.insert(cid.to_string(), idx);
                components.push(PageComponent {
                    name: trimmed_name.unwrap_or(cid).to_string(),
                    status: status
                        .map(normalize_component_status)
                        .unwrap_or_else(|| "operational".to_string()),
                    description: None,
                    group_name: group
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    key: Some(cid.to_string()),
                    is_monitored: true,
                });
            } else if let Some(n) = trimmed_name {
                components.push(PageComponent {
                    name: n.to_string(),
                    status: status
                        .map(normalize_component_status)
                        .unwrap_or_else(|| "operational".to_string()),
                    description: None,
                    group_name: group
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    key: None,
                    is_monitored: true,
                });
            }
        };

    // 1. Flat component list from `summary.components` (or top-level `components`).
    if let Some(comps) = root.get("components").and_then(Value::as_array) {
        for c in comps {
            ensure_comp(
                c.get("id").and_then(Value::as_str),
                c.get("name").and_then(Value::as_str),
                c.get("current_status")
                    .or_else(|| c.get("status"))
                    .and_then(Value::as_str),
                c.get("group_name").and_then(Value::as_str),
            );
        }
    }

    // 2. Group membership + any components declared in `structure.items`.
    let structure_items = json
        .pointer("/structure/items")
        .or_else(|| root.pointer("/structure/items"))
        .and_then(Value::as_array);
    if let Some(items) = structure_items {
        for item in items {
            if let Some(group) = item.get("group").and_then(Value::as_object) {
                let gname = group.get("name").and_then(Value::as_str);
                if let Some(gcomps) = group.get("components").and_then(Value::as_array) {
                    for comp_ref in gcomps {
                        ensure_comp(
                            comp_ref
                                .get("component_id")
                                .or_else(|| comp_ref.get("id"))
                                .and_then(Value::as_str),
                            comp_ref.get("name").and_then(Value::as_str),
                            None,
                            gname,
                        );
                    }
                }
            } else if let Some(comp_ref) = item.get("component").and_then(Value::as_object) {
                ensure_comp(
                    comp_ref
                        .get("component_id")
                        .or_else(|| comp_ref.get("id"))
                        .and_then(Value::as_str),
                    comp_ref.get("name").and_then(Value::as_str),
                    None,
                    None,
                );
            }
        }
    }

    // 3. Apply non-operational statuses from `affected_components`.
    let affected_list = json
        .get("affected_components")
        .and_then(Value::as_array)
        .or_else(|| root.get("affected_components").and_then(Value::as_array));
    if let Some(affected) = affected_list {
        for a in affected {
            ensure_comp(
                a.get("component_id")
                    .or_else(|| a.get("id"))
                    .and_then(Value::as_str),
                a.get("name").and_then(Value::as_str),
                a.get("status")
                    .or_else(|| a.get("current_status"))
                    .and_then(Value::as_str),
                a.get("group_name").and_then(Value::as_str),
            );
        }
    }

    // 4. Ongoing incidents.
    let mut active_incidents = Vec::new();
    let ongoing_list = json
        .get("ongoing_incidents")
        .and_then(Value::as_array)
        .or_else(|| root.get("ongoing_incidents").and_then(Value::as_array));
    if let Some(incs) = ongoing_list {
        for inc in incs {
            let name = inc
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unknown incident")
                .to_string();
            let affected = inc.get("affected_components").and_then(Value::as_array);
            let affected = affected.map_or(&[][..], Vec::as_slice);
            let id_of = |c: &Value| {
                let id = text_of(c, "component_id").or_else(|| text_of(c, "id"));
                id.map(ToString::to_string)
            };
            active_incidents.push(ParsedIncident {
                name,
                affected_component_names: affected
                    .iter()
                    .filter_map(|c| {
                        let known = || Some(components[*comp_by_id.get(&id_of(c)?)?].name.clone());
                        text_of(c, "name").map(ToString::to_string).or_else(known)
                    })
                    .collect(),
                affected_component_keys: affected.iter().filter_map(id_of).collect(),
            });
        }
    }

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::IncidentIo,
        // incident.io gives a page no status of its own.
        overall_status: None,
        components,
        active_incidents,
    }
}

fn normalize_oneuptime_status_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_string()
}

fn oneuptime_resource_status(
    status_name: Option<&str>,
    is_operational: Option<bool>,
    is_under_maintenance: bool,
    is_monitored: bool,
) -> String {
    if is_under_maintenance {
        return "under_maintenance".to_string();
    }
    if !is_monitored {
        return "unknown".to_string();
    }
    let Some(raw) = status_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return "unknown".to_string();
    };
    let norm = normalize_oneuptime_status_name(raw);
    if matches!(
        norm.as_str(),
        "maintenance"
            | "under_maintenance"
            | "in_maintenance"
            | "scheduled_maintenance"
            | "planned_maintenance"
    ) {
        return "under_maintenance".to_string();
    }
    if is_operational == Some(true) {
        return "operational".to_string();
    }
    match norm.as_str() {
        "operational" | "online" | "up" => "operational".to_string(),
        "degraded" | "degraded_performance" | "degradation" | "performance_issues" => {
            "degraded_performance".to_string()
        }
        "partial_outage" | "partial" => "partial_outage".to_string(),
        "major_outage" | "offline" | "down" | "outage" | "unavailable" | "unreachable"
        | "critical" => "major_outage".to_string(),
        "full_outage" => "full_outage".to_string(),
        _ => "degraded_performance".to_string(),
    }
}

fn parse_oneuptime_summary_checked(json: &Value) -> Option<ParsedPageContents> {
    let obj = json.as_object()?;
    if !obj.get("resources").is_some_and(Value::is_array)
        || !obj.get("activeIncidents").is_some_and(Value::is_array)
        || !obj
            .get("ongoingScheduledMaintenance")
            .is_some_and(Value::is_array)
    {
        return None;
    }
    Some(parse_oneuptime(json))
}

/// The titles of the maintenance in progress, by the id of each resource it affects.
fn maintenance_by_resource(json: &Value) -> BTreeMap<&str, Vec<&str>> {
    let mut titles: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let events = json.get("ongoingScheduledMaintenance");
    for event in events.and_then(Value::as_array).into_iter().flatten() {
        let Some(title) = text_of(event, "title") else {
            continue;
        };
        let affected = event.get("affectedResourceIds").and_then(Value::as_array);
        for id in affected.into_iter().flatten().filter_map(Value::as_str) {
            let titles = titles.entry(id.trim()).or_default();
            if !titles.contains(&title) {
                titles.push(title);
            }
        }
    }
    titles
}

fn parse_oneuptime(json: &Value) -> ParsedPageContents {
    let maintenance = maintenance_by_resource(json);
    let mut components = Vec::new();
    let mut names_by_id: BTreeMap<String, String> = BTreeMap::new();
    if let Some(resources) = json
        .get("resources")
        .or_else(|| json.get("componentStatuses"))
        .and_then(Value::as_array)
    {
        for r in resources {
            let name = r
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            if let Some(id) = r.get("id").and_then(Value::as_str) {
                names_by_id.insert(id.to_string(), name.clone());
            }
            let is_under_maintenance = r
                .get("isUnderMaintenance")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_monitored = r
                .get("isMonitored")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let current_status_obj = r.get("currentStatus").and_then(Value::as_object);
            let status_name = r
                .get("status")
                .and_then(Value::as_str)
                .or_else(|| current_status_obj.and_then(|s| s.get("name").and_then(Value::as_str)));
            let is_operational =
                current_status_obj.and_then(|s| s.get("isOperational").and_then(Value::as_bool));
            let status = oneuptime_resource_status(
                status_name,
                is_operational,
                is_under_maintenance,
                is_monitored,
            );
            let group_name = r
                .get("groupName")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let key = text_of(r, "id");
            let description = if is_under_maintenance {
                match key.and_then(|id| maintenance.get(id)) {
                    Some(titles) => {
                        format!("{ONEUPTIME_UNDER_MAINTENANCE}: {}", titles.join(", "))
                    }
                    None => ONEUPTIME_UNDER_MAINTENANCE.to_string(),
                }
            } else if !is_monitored {
                ONEUPTIME_NOT_MONITORED.to_string()
            } else {
                let said = text_of(r, "description").or(status_name);
                said.unwrap_or(ONEUPTIME_STATUS_NOT_SHOWN).to_string()
            };
            components.push(PageComponent {
                name,
                status,
                description: Some(description),
                group_name,
                key: key.map(ToString::to_string),
                is_monitored,
            });
        }
    }

    let mut active_incidents = Vec::new();
    if let Some(incs) = json.get("activeIncidents").and_then(Value::as_array) {
        for inc in incs {
            let name = inc
                .get("title")
                .or_else(|| inc.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unknown incident")
                .to_string();
            let ids = inc.get("affectedResourceIds").and_then(Value::as_array);
            let affected_component_keys: Vec<String> = ids
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(ToString::to_string))
                .collect();
            let affected_component_names = if ids.is_some() {
                affected_component_keys
                    .iter()
                    .filter_map(|id| names_by_id.get(id).cloned())
                    .collect()
            } else {
                inc.get("affectedResources")
                    .or_else(|| inc.get("components"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|resource| {
                        let name = resource.as_str().or_else(|| text_of(resource, "name"));
                        name.map(ToString::to_string)
                    })
                    .collect()
            };
            active_incidents.push(ParsedIncident {
                name,
                affected_component_names,
                affected_component_keys,
            });
        }
    }

    // A page with resources is as they are. Of one without any only its own status is known,
    // unless that says it is well while an incident is open.
    let overall_status = json
        .get("overallStatus")
        .and_then(|v| v.as_str().or_else(|| v.get("name").and_then(Value::as_str)))
        .filter(|_| components.is_empty())
        .map(normalize_status)
        .filter(|status| status != "operational");

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::OneUptime,
        overall_status,
        components,
        active_incidents,
    }
}

#[derive(Debug, Clone)]
struct ParsedFeedItem {
    title: String,
    description: Option<String>,
}

#[derive(Debug, Clone)]
struct ParsedFeedContents {
    provider: ExternalStatusPageProviderType,
    recent_items: Vec<ParsedFeedItem>,
}

/// Returns `true` when `body` begins with an HTML doctype (`<!DOCTYPE html...>`), optionally
/// preceded by complete XML comments or processing instructions (`ExternalStatusPageMonitor.ts:1047`).
fn starts_with_html_doctype(body: &str) -> bool {
    let mut remaining = body.trim_start();
    while remaining.starts_with("<!--") || remaining.starts_with("<?") {
        let terminator = if remaining.starts_with("<!--") {
            "-->"
        } else {
            "?>"
        };
        let Some(end_idx) = remaining.find(terminator) else {
            return false;
        };
        remaining = remaining[end_idx + terminator.len()..].trim_start();
    }
    let Some(after) = strip_prefix_in_any_case(remaining, "<!doctype") else {
        return false;
    };
    if !after.starts_with(|c: char| c.is_ascii_whitespace()) {
        return false;
    }
    let Some(after) = strip_prefix_in_any_case(after.trim_start(), "html") else {
        return false;
    };
    after.is_empty() || after.starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
}

/// What follows `prefix` in `text`, when it begins with it in whatever case. The page may have
/// any letter there: `text` is not cut inside of one.
fn strip_prefix_in_any_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(prefix.len())?;
    start.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// Fail-closed XML safety pre-scan rejecting DTD/entity declarations, excessive element counts,
/// and excessive nesting depth (`ExternalStatusPageMonitor.ts:1066-1144`).
fn assert_xml_is_safe_to_parse(body: &str) -> Result<(), ParsePayloadError> {
    let bytes = body.as_bytes();
    let mut element_count = 0usize;
    let mut depth = 0usize;
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        let Some(rel_start) = body[cursor..].find('<') else {
            break;
        };
        let tag_start = cursor + rel_start;
        let rest = &body[tag_start..];

        if let Some(after) = rest.strip_prefix("<!--") {
            cursor = match after.find("-->") {
                Some(end) => tag_start + 4 + end + 3,
                None => bytes.len(),
            };
            continue;
        }
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            cursor = match after.find("]]>") {
                Some(end) => tag_start + 9 + end + 3,
                None => bytes.len(),
            };
            continue;
        }
        if let Some(after) = rest.strip_prefix("<?") {
            cursor = match after.find("?>") {
                Some(end) => tag_start + 2 + end + 2,
                None => bytes.len(),
            };
            continue;
        }
        if rest.starts_with("<!") {
            return Err(ParsePayloadError::XmlSafety(
                "Remote XML response contains an unsupported declaration.".to_string(),
            ));
        }

        let mut tag_end: Option<usize> = None;
        let mut quote: Option<u8> = None;
        for (offset, &ch) in bytes[tag_start + 1..].iter().enumerate() {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                continue;
            }
            if ch == b'"' || ch == b'\'' {
                quote = Some(ch);
                continue;
            }
            if ch == b'>' {
                tag_end = Some(tag_start + 1 + offset);
                break;
            }
        }
        let Some(end_pos) = tag_end else {
            break;
        };
        let tag = body[tag_start + 1..end_pos].trim();
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
        } else if !tag.is_empty() {
            element_count += 1;
            if element_count > MAX_STATUS_FEED_XML_ELEMENTS {
                return Err(ParsePayloadError::XmlSafety(
                    "status feed XML exceeded maximum element limit".to_string(),
                ));
            }
            if !tag.ends_with('/') {
                depth += 1;
                if depth > MAX_STATUS_FEED_XML_DEPTH {
                    return Err(ParsePayloadError::XmlSafety(
                        "status feed XML exceeded maximum depth limit".to_string(),
                    ));
                }
            }
        }
        cursor = end_pos + 1;
    }

    Ok(())
}

fn parse_xml_feed(xml: &str, now: DateTime<Utc>) -> Result<ParsedFeedContents, ParsePayloadError> {
    if starts_with_html_doctype(xml) {
        return Err(ParsePayloadError::NotStatusFeed);
    }
    assert_xml_is_safe_to_parse(xml)?;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut elements = 0usize;
    let mut depth = 0usize;
    let mut provider = None;
    let mut in_item = false;
    let mut current_tag = String::new();
    let mut item_title = String::new();
    let mut item_date = String::new();
    let mut item_has_date = false;
    let mut capturing_date = false;
    let mut item_description = String::new();
    let mut item_has_description = false;
    let mut capturing_description = false;
    let mut recent_items = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(ParsePayloadError::XmlSafety(
                    "Remote XML response contains an unsupported declaration.".to_string(),
                ));
            }
            Ok(Event::Start(e)) => {
                elements += 1;
                depth += 1;
                if elements > MAX_STATUS_FEED_XML_ELEMENTS {
                    return Err(ParsePayloadError::XmlSafety(
                        "status feed XML exceeded maximum element limit".to_string(),
                    ));
                }
                if depth > MAX_STATUS_FEED_XML_DEPTH {
                    return Err(ParsePayloadError::XmlSafety(
                        "status feed XML exceeded maximum depth limit".to_string(),
                    ));
                }
                let tag = e.local_name().into_inner().to_ascii_lowercase();
                if depth == 1 && provider.is_none() {
                    provider = match tag.as_str() {
                        "rss" => Some(ExternalStatusPageProviderType::Rss),
                        "feed" => Some(ExternalStatusPageProviderType::Atom),
                        _ => return Err(ParsePayloadError::NotStatusFeed),
                    };
                }
                if tag == "item" || tag == "entry" {
                    in_item = true;
                    item_title.clear();
                    item_date.clear();
                    item_has_date = false;
                    capturing_date = false;
                    item_description.clear();
                    item_has_description = false;
                    capturing_description = false;
                    current_tag.clear();
                } else if in_item {
                    if matches!(tag.as_str(), "pubdate" | "updated" | "published") && !item_has_date
                    {
                        capturing_date = true;
                    }
                    if matches!(tag.as_str(), "description" | "summary" | "content")
                        && !item_has_description
                    {
                        capturing_description = true;
                    }
                    current_tag = tag;
                }
            }
            Ok(Event::Empty(_)) => {
                elements += 1;
                if elements > MAX_STATUS_FEED_XML_ELEMENTS {
                    return Err(ParsePayloadError::XmlSafety(
                        "status feed XML exceeded maximum element limit".to_string(),
                    ));
                }
            }
            Ok(Event::End(e)) => {
                let tag = e.local_name().into_inner().to_ascii_lowercase();
                if tag == "item" || tag == "entry" {
                    let title = item_title.trim().to_string();
                    let date = item_date.trim().to_string();
                    let description = {
                        let d = item_description.trim();
                        (!d.is_empty()).then(|| d.to_string())
                    };
                    if is_recent_feed_item(&date, now) && !is_over(&title) {
                        let title = if title.is_empty() {
                            "Unknown".to_string()
                        } else {
                            title
                        };
                        recent_items.push(ParsedFeedItem { title, description });
                    }
                    in_item = false;
                    capturing_date = false;
                    capturing_description = false;
                } else if in_item {
                    if capturing_date && matches!(tag.as_str(), "pubdate" | "updated" | "published")
                    {
                        capturing_date = false;
                        if !item_date.trim().is_empty() {
                            item_has_date = true;
                        }
                    }
                    if capturing_description
                        && matches!(tag.as_str(), "description" | "summary" | "content")
                    {
                        capturing_description = false;
                        if !item_description.trim().is_empty() {
                            item_has_description = true;
                        }
                    }
                }
                current_tag.clear();
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Text(t)) if in_item => {
                let text = t.xml10_content();
                match current_tag.as_str() {
                    "title" => item_title.push_str(&text),
                    "pubdate" | "updated" | "published" if capturing_date => {
                        item_date.push_str(&text);
                    }
                    "description" | "summary" | "content" if capturing_description => {
                        item_description.push_str(&text);
                    }
                    _ => {}
                }
            }
            Ok(Event::GeneralRef(r)) if in_item => {
                let resolved = match r.resolve_char_ref() {
                    Ok(Some(ch)) => Some(Cow::Owned(ch.to_string())),
                    Ok(None) => resolve_xml_entity(&r.xml10_content()).map(Cow::Borrowed),
                    Err(_) => None,
                };
                if let Some(text) = resolved {
                    match current_tag.as_str() {
                        "title" => item_title.push_str(&text),
                        "pubdate" | "updated" | "published" if capturing_date => {
                            item_date.push_str(&text);
                        }
                        "description" | "summary" | "content" if capturing_description => {
                            item_description.push_str(&text);
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::CData(c)) if in_item => {
                let text = c.as_ref();
                match current_tag.as_str() {
                    "title" => item_title.push_str(text),
                    "pubdate" | "updated" | "published" if capturing_date => {
                        item_date.push_str(text);
                    }
                    "description" | "summary" | "content" if capturing_description => {
                        item_description.push_str(text);
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return Err(ParsePayloadError::NotStatusFeed),
            _ => {}
        }
    }

    Ok(ParsedFeedContents {
        provider: provider.ok_or(ParsePayloadError::NotStatusFeed)?,
        recent_items,
    })
}

/// Words that say of a "resolved" or "completed" beside them that it is still to come.
const STILL_TO_COME: [&str; 13] = [
    "not",
    "cannot",
    "never",
    "yet",
    "partially",
    "partly",
    "almost",
    "be",
    "being",
    "until",
    "once",
    "when",
    "if",
];

/// Whether a feed item's title says that what it tells of is over: "Resolved: DNS blip",
/// "[RESOLVED] Slow API", "Scheduled Maintenance Completed". "Unresolved DNS errors" and "DNS
/// errors not yet resolved" are not: the item counts.
fn is_over(title: &str) -> bool {
    let title = title.to_lowercase().replace(" - ", ":");
    let mut parts = title.split([
        '[', ']', '(', ')', ':', ';', ',', '.', '!', '|', '/', '\u{2013}', '\u{2014}',
    ]);
    parts.any(|part| {
        let words: Vec<&str> = part.split_whitespace().collect();
        let is_denied = |word: &&str| {
            STILL_TO_COME.contains(word) || word.ends_with("n't") || word.ends_with("n\u{2019}t")
        };
        matches!(words.last(), Some(&"resolved" | &"completed")) && !words.iter().any(is_denied)
    })
}

/// Whether a feed's item counts as open: dated in the last 24 hours, or up to five minutes ahead,
/// for a clock that runs fast. A date is what JavaScript reads as one, "... 10:00:00 UTC" too.
fn is_recent_feed_item(raw_date: &str, now: DateTime<Utc>) -> bool {
    let dated = js_date::parse(raw_date.trim());
    let age_in_ms = now.timestamp_millis() as f64 - dated;
    // A text that is no date is NaN, which is in no range.
    (-300_000.0..=FEED_ACTIVE_WINDOW_SECS as f64 * 1_000.0).contains(&age_in_ms)
}

/// Preserves exact provider component status words (`degraded_performance`, `partial_outage`,
/// `major_outage`, `full_outage`, `under_maintenance`, `operational`) so default monitor criteria
/// (`Component Status = degraded_performance`, `under_maintenance`, etc.) match as in Node.
fn normalize_component_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "operational" | "up" | "ok" | "all systems operational" => {
            "operational".to_string()
        }
        "minor" | "degraded" | "degraded_performance" | "degraded performance" => {
            "degraded_performance".to_string()
        }
        "partial_outage" | "partial outage" => "partial_outage".to_string(),
        "major" | "critical" | "major_outage" | "major outage" | "down" => {
            "major_outage".to_string()
        }
        "full_outage" | "full outage" => "full_outage".to_string(),
        "maintenance" | "under_maintenance" | "under maintenance" | "scheduled_maintenance" => {
            "under_maintenance".to_string()
        }
        other => other.to_string(),
    }
}

fn normalize_status(raw: &str) -> String {
    normalize_component_status(raw)
}

/// Checks the status page as the TS probe's `ExternalStatusPageMonitorUtil.fetch` does: a page
/// that cannot be read is tried again a second later, `retries` times, unless the request was
/// refused before it was sent. A page that never answered is then reported only when
/// `online_check` says this probe itself is online (one that ran out of time or was refused
/// regardless), a timeout in the probe's words.
pub(crate) async fn check_external_status_page(
    config: &ExternalStatusPageConfig,
    retries: u32,
    online_check: Option<&OnlineCheck>,
) -> Option<ExternalStatusPageMonitorResponse> {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let page = async { Ok::<_, String>(fetch_status_page(config).await) };
        let page = unreadable::attempt("The status page", page).await;
        let (mut response, unanswered) = page.unwrap_or_else(|cause| {
            let took_ms = started.elapsed().as_secs_f64() * 1000.0;
            let response = make_offline_response(config, None, "unknown", cause, took_ms, false);
            (response, None)
        });
        let is_sanitized_guard_refusal = config.ssrf_policy.opaque_errors
            && unanswered.as_ref().is_some_and(|f| {
                f.refusal == Some(crate::monitors::website_api::Refusal::Unreachable)
            });
        let attempt_ms = if is_sanitized_guard_refusal {
            response.response_time_in_ms = 0.0;
            0.0
        } else {
            (started.elapsed().as_secs_f64() * 1000.0).ceil()
        };
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(attempt_ms),
            response_code: None,
            is_online: response.is_online,
            failure_cause: (!response.is_online).then(|| response.failure_cause.clone()),
        });
        let is_refused = unanswered
            .as_ref()
            .is_some_and(|failure| failure.refusal.is_some());
        if !response.is_online && !is_refused && can_retry(attempt_number, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        if let Some(failure) = unanswered {
            if let Some(online_check) = online_check.filter(|_| failure.verifies_probe_is_online())
            {
                if !online_check.can_probe_website_monitors().await {
                    return None;
                }
            }
            if failure.is_timeout {
                response.failure_cause = probe_timeout_failure_cause(attempt_number);
            }
        }
        response.total_attempts = Some(attempt_number);
        response.probe_attempts = Some(attempts);
        return Some(response);
    }
}

fn make_offline_response(
    config: &ExternalStatusPageConfig,
    provider: Option<ExternalStatusPageProviderType>,
    overall_status: &str,
    failure_cause: String,
    response_time_in_ms: f64,
    is_timeout: bool,
) -> ExternalStatusPageMonitorResponse {
    ExternalStatusPageMonitorResponse {
        is_online: false,
        failure_cause,
        provider: provider.map(|p| p.as_str().to_string()),
        is_timeout: Some(is_timeout),
        ..config.scope.answer(overall_status, response_time_in_ms)
    }
}

/// How much of an answer is read. A page with many components and incidents says more than a
/// website that is checked.
const MAX_ANSWER_BYTES: usize = 5 * 1024 * 1024;

fn build_subrequest_cfg(
    config: &ExternalStatusPageConfig,
    url: String,
    remaining: Duration,
) -> HttpMonitorRequestConfig {
    let mut http_cfg = HttpMonitorRequestConfig::api(
        url,
        Method::GET,
        BTreeMap::new(),
        ApiRequestBody::None,
        config.ssrf_policy.clone(),
    );
    http_cfg.timeout = remaining.max(Duration::from_millis(1));
    http_cfg.max_response_bytes = MAX_ANSWER_BYTES;
    http_cfg.trusted_cas = config.trusted_cas.clone();
    http_cfg.proxy = config.proxy.clone();
    http_cfg.private_network_hint = config.private_network_hint.clone();
    http_cfg
}

/// How much of what a page answered goes with the reading of it.
const MAX_RAW_BODY_CHARS: usize = 100_000;

/// `answer`, which was read from what the page answered in `res`.
fn read_from(
    res: &HttpMonitorOutcome,
    answer: ExternalStatusPageMonitorResponse,
) -> ExternalStatusPageMonitorResponse {
    let body = res.response_body.as_deref();
    ExternalStatusPageMonitorResponse {
        raw_body: body.map(|body| body.chars().take(MAX_RAW_BODY_CHARS).collect()),
        ..answer
    }
}

enum ProviderAttempt {
    Matched(Box<ExternalStatusPageMonitorResponse>),
    NotThisProvider,
    Fatal(
        Box<(
            ExternalStatusPageMonitorResponse,
            Option<HttpMonitorOutcome>,
        )>,
    ),
}

/// What `attempt`, asking the page as one provider's, comes to. An answer that the probe cannot
/// read is not that provider's: the page is asked as the next one's.
fn tried(attempt: impl Future<Output = ProviderAttempt>) -> impl Future<Output = ProviderAttempt> {
    let tried = unreadable::part(attempt);
    async move { tried.await.unwrap_or(ProviderAttempt::NotThisProvider) }
}

/// A request that ends the check, which says why.
fn failed_attempt(config: &ExternalStatusPageConfig, res: HttpMonitorOutcome) -> ProviderAttempt {
    let resp = make_offline_response(
        config,
        None,
        "unknown",
        res.failure_cause.clone(),
        res.response_time_in_ms,
        res.is_timeout,
    );
    ProviderAttempt::Fatal(Box::new((resp, Some(res))))
}

/// What a provider's address answers. The check ends there when the probe may not ask it or its
/// time is over (`isFailClosedError`). Any other failure says nothing of the page itself: some
/// servers close the connection for a path they do not know. Another provider is tried then.
async fn ask_provider(
    config: &ExternalStatusPageConfig,
    url: String,
    deadline: Instant,
) -> Result<HttpMonitorOutcome, ProviderAttempt> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(ProviderAttempt::NotThisProvider);
    }
    let res = execute_http_monitor(&build_subrequest_cfg(config, url, remaining)).await;
    if res.is_timeout || res.refusal.is_some() {
        return Err(failed_attempt(config, res));
    }
    if !res.is_online {
        return Err(ProviderAttempt::NotThisProvider);
    }
    Ok(res)
}

async fn try_incident_io(
    config: &ExternalStatusPageConfig,
    started: Instant,
    deadline: Instant,
) -> ProviderAttempt {
    let Some(api_url) = get_incident_io_url(&config.url) else {
        return ProviderAttempt::NotThisProvider;
    };
    let res = match ask_provider(config, api_url, deadline).await {
        Ok(res) => res,
        Err(ended) => return ended,
    };
    let code = res.response_code.unwrap_or(200);
    if matches!(code, 401 | 403 | 404) || code >= 500 {
        return ProviderAttempt::NotThisProvider;
    }
    let Some(body) = res.json() else {
        return ProviderAttempt::NotThisProvider;
    };
    let Some(contents) = parse_incident_io_checked(&body) else {
        return ProviderAttempt::NotThisProvider;
    };
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let answer = config.scope.answer_of_page(contents, elapsed_ms);
    ProviderAttempt::Matched(Box::new(read_from(&res, answer)))
}

/// What an Atlassian page gives beside its status: its components, or its open incidents. A
/// page that does not give it is checked without. When the request ran out of time or was
/// refused, the check fails: nobody knows what the page lists.
async fn read_atlassian_list(
    config: &ExternalStatusPageConfig,
    url: String,
    deadline: Instant,
) -> Result<Option<Value>, ProviderAttempt> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let res = execute_http_monitor(&build_subrequest_cfg(config, url, remaining)).await;
    if res.is_timeout || res.refusal.is_some() {
        return Err(failed_attempt(config, res));
    }
    let is_given = res.is_online && res.response_code.is_some_and(|code| code < 400);
    Ok(res.json().filter(|_| is_given))
}

async fn try_atlassian_statuspage(
    config: &ExternalStatusPageConfig,
    started: Instant,
    deadline: Instant,
) -> ProviderAttempt {
    let (status_url, components_url, incidents_url) = get_atlassian_urls(&config.url);
    let status_res = match ask_provider(config, status_url, deadline).await {
        Ok(res) => res,
        Err(ended) => return ended,
    };
    let status_code = status_res.response_code.unwrap_or(200);
    if matches!(status_code, 401 | 403 | 404) || status_code >= 500 {
        return ProviderAttempt::NotThisProvider;
    }
    let Some(status_json) = status_res.json() else {
        return ProviderAttempt::NotThisProvider;
    };
    let Some(page_overall_status) = parse_atlassian_page_status(&status_json) else {
        return ProviderAttempt::NotThisProvider;
    };

    let (components, comp_id_to_name) =
        match read_atlassian_list(config, components_url, deadline).await {
            Ok(json) => parse_atlassian_components(&json.unwrap_or_default()),
            Err(failed) => return failed,
        };
    let active_incidents = match read_atlassian_list(config, incidents_url, deadline).await {
        Ok(json) => parse_atlassian_incidents(&json.unwrap_or_default(), &comp_id_to_name),
        Err(failed) => return failed,
    };

    let contents = ParsedPageContents {
        provider: ExternalStatusPageProviderType::AtlassianStatuspage,
        overall_status: Some(page_overall_status),
        components,
        active_incidents,
    };
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let answer = config.scope.answer_of_page(contents, elapsed_ms);
    ProviderAttempt::Matched(Box::new(read_from(&status_res, answer)))
}

async fn try_oneuptime_status_page(
    config: &ExternalStatusPageConfig,
    is_chosen: bool,
    started: Instant,
    deadline: Instant,
) -> ProviderAttempt {
    let Some(summary_url) = get_oneuptime_summary_url(&config.url) else {
        return ProviderAttempt::NotThisProvider;
    };
    let res = match ask_provider(config, summary_url, deadline).await {
        Ok(res) => res,
        Err(ended) => return ended,
    };
    let code = res.response_code.unwrap_or(200);
    if code == 401 && is_chosen {
        let mut refusal_outcome = res;
        refusal_outcome.is_online = false;
        refusal_outcome.refusal = Some(crate::monitors::website_api::Refusal::InvalidTarget);
        let resp = make_offline_response(
            config,
            Some(ExternalStatusPageProviderType::OneUptime),
            "unknown",
            ONEUPTIME_PRIVATE_MESSAGE.to_string(),
            started.elapsed().as_secs_f64() * 1000.0,
            false,
        );
        return ProviderAttempt::Fatal(Box::new((resp, Some(refusal_outcome))));
    }
    if code == 403 && is_chosen {
        let mut refusal_outcome = res;
        refusal_outcome.is_online = false;
        refusal_outcome.refusal = Some(crate::monitors::website_api::Refusal::InvalidTarget);
        let resp = make_offline_response(
            config,
            Some(ExternalStatusPageProviderType::OneUptime),
            "unknown",
            ONEUPTIME_IP_NOT_ALLOWED_MESSAGE.to_string(),
            started.elapsed().as_secs_f64() * 1000.0,
            false,
        );
        return ProviderAttempt::Fatal(Box::new((resp, Some(refusal_outcome))));
    }
    if code != 200 {
        return ProviderAttempt::NotThisProvider;
    }
    let Some(body) = res.json() else {
        return ProviderAttempt::NotThisProvider;
    };
    let Some(contents) = parse_oneuptime_summary_checked(&body) else {
        return ProviderAttempt::NotThisProvider;
    };
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let answer = config.scope.answer_of_page(contents, elapsed_ms);
    ProviderAttempt::Matched(Box::new(read_from(&res, answer)))
}

/// One attempt at the status page matching Node's `ExternalStatusPageMonitorUtil.fetch`:
/// in `Auto` mode tries incident.io (`/proxy/<host>`), then Atlassian Statuspage
/// (`/api/v2/status.json`, `/components.json`, `/incidents/unresolved.json`), then OneUptime
/// (`/status-page-api/summary/<id-or-host>`), then the URL directly (RSS/Atom feed, direct
/// JSON API, or basic HTTP reachability fallback).
async fn fetch_status_page(
    config: &ExternalStatusPageConfig,
) -> (
    ExternalStatusPageMonitorResponse,
    Option<HttpMonitorOutcome>,
) {
    let started = Instant::now();
    let deadline = started + config.timeout;

    match config.provider {
        ExternalStatusPageProviderType::Auto => {
            // 1. incident.io first (some incident.io pages serve an incomplete Atlassian shim).
            match tried(try_incident_io(config, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
            // 2. Atlassian Statuspage v2 API.
            match tried(try_atlassian_statuspage(config, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
            // 3. OneUptime Status Page summary API.
            match tried(try_oneuptime_status_page(config, false, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
        }
        ExternalStatusPageProviderType::IncidentIo => {
            match tried(try_incident_io(config, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
        }
        ExternalStatusPageProviderType::AtlassianStatuspage => {
            match tried(try_atlassian_statuspage(config, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
        }
        ExternalStatusPageProviderType::OneUptime => {
            match tried(try_oneuptime_status_page(config, true, started, deadline)).await {
                ProviderAttempt::Matched(resp) => return (*resp, None),
                ProviderAttempt::Fatal(boxed) => {
                    let (resp, outcome) = *boxed;
                    return (resp, outcome);
                }
                ProviderAttempt::NotThisProvider => {}
            }
        }
        ExternalStatusPageProviderType::Rss | ExternalStatusPageProviderType::Atom => {}
    }

    // 4. Direct URL fetch: RSS/Atom feed, direct JSON API URL (e.g. /api/v2/summary.json),
    //    or basic HTTP reachability fallback (`tryBasicHttpCheck`).
    let remaining = deadline.saturating_duration_since(Instant::now());
    let res =
        execute_http_monitor(&build_subrequest_cfg(config, config.url.clone(), remaining)).await;
    if !res.is_online {
        let response = make_offline_response(
            config,
            None,
            "unknown",
            res.failure_cause.clone(),
            res.response_time_in_ms,
            res.is_timeout,
        );
        return (response, Some(res));
    }

    let status_code = res.response_code.unwrap_or(200);
    if status_code >= 400 {
        let response = make_offline_response(
            config,
            None,
            "unreachable",
            format!("HTTP status {status_code}"),
            started.elapsed().as_secs_f64() * 1000.0,
            false,
        );
        return (response, None);
    }

    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    match parse_status_page_payload_classified(
        res.response_body.as_deref().unwrap_or_default(),
        config.provider,
        &config.scope,
        elapsed_ms,
        Utc::now(),
    ) {
        Ok(parsed) => (read_from(&res, parsed), None),
        Err(ParsePayloadError::XmlSafety(reason)) => {
            // XML safety errors (DTD/ENTITY declarations, max element/depth limits)
            // MUST fail closed rather than falling back to `"reachable"`
            // (`ExternalStatusPageMonitor.ts:1037-1039`).
            let mut refusal_outcome = res;
            refusal_outcome.is_online = false;
            refusal_outcome.refusal = Some(crate::monitors::website_api::Refusal::InvalidTarget);
            let response =
                make_offline_response(config, None, "unknown", reason, elapsed_ms, false);
            (response, Some(refusal_outcome))
        }
        Err(ParsePayloadError::NotStatusFeed) => (
            ExternalStatusPageMonitorResponse {
                // A page that lists no components has none of the chosen ones.
                unmatched_component_names: config.scope.chosen_names(),
                ..config.scope.answer("reachable", elapsed_ms)
            },
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{loopback_ssrf_policy, serve};
    use axum::{routing::get, Json, Router};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn parse(
        body: &str,
        hint: ExternalStatusPageProviderType,
        group: Option<&str>,
        names: &[&str],
    ) -> Result<ExternalStatusPageMonitorResponse, String> {
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        parse_status_page_payload(body, hint, group, &names, 1.0, Utc::now())
    }

    const AUTO: ExternalStatusPageProviderType = ExternalStatusPageProviderType::Auto;

    #[test]
    fn auto_detects_all_five_status_page_formats_and_component_scoping(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();

        // 1. Atlassian Statuspage JSON with component group + scope filtering
        let atlassian = json!({
            "status": { "indicator": "minor" },
            "components": [
                { "id": "g1", "name": "Core", "group": true, "status": "operational" },
                { "id": "c1", "name": "API", "group": false, "group_id": "g1", "status": "degraded_performance" },
                { "id": "c2", "name": "Dashboard", "group": false, "group_id": "g1", "status": "operational" }
            ],
            "incidents": [
                { "name": "API latency spike", "status": "investigating", "components": [{ "id": "c1", "name": "API" }] },
                { "name": "Billing outage", "status": "identified", "components": [{ "name": "Billing" }] },
                { "name": "Old fixed issue", "status": "resolved", "components": [{ "name": "API" }] }
            ]
        })
        .to_string();

        let scoped = parse_status_page_payload(
            &atlassian,
            ExternalStatusPageProviderType::Auto,
            Some("Core"),
            &["API".to_string(), "MissingComp".to_string()],
            15.0,
            now,
        )?;
        assert_eq!(scoped.provider.as_deref(), Some("Atlassian Statuspage"));
        assert_eq!(scoped.overall_status, "degraded_performance");
        assert_eq!(scoped.component_statuses.len(), 1);
        assert_eq!(scoped.component_statuses[0].status, "degraded_performance");
        assert_eq!(scoped.active_incident_count, 1);
        assert_eq!(scoped.incidents_outside_scope_count, Some(1));
        assert_eq!(
            scoped.unmatched_component_names,
            Some(vec!["MissingComp".to_string()])
        );

        // 2. incident.io JSON
        let inc_io = json!({
            "summary": {
                "components": [
                    { "name": "Ingest", "current_status": "partial_outage" }
                ],
                "ongoing_incidents": [
                    { "name": "Ingest disruption", "affected_components": [{ "name": "Ingest" }] }
                ]
            }
        })
        .to_string();
        let res_io = parse_status_page_payload(
            &inc_io,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            12.0,
            now,
        )?;
        assert_eq!(res_io.provider.as_deref(), Some("incident.io"));
        assert_eq!(res_io.overall_status, "partial_outage");
        assert_eq!(res_io.active_incident_count, 1);

        // 3. OneUptime Status Page JSON
        let oneuptime = json!({
            "overallStatus": { "name": "Operational" },
            "resources": [
                { "name": "EU API", "status": "Operational", "groupName": "Europe" }
            ],
            "activeIncidents": []
        })
        .to_string();
        let res_ou = parse_status_page_payload(
            &oneuptime,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            9.0,
            now,
        )?;
        assert_eq!(res_ou.provider.as_deref(), Some("OneUptime Status Page"));
        assert_eq!(res_ou.overall_status, "operational");
        assert_eq!(res_ou.active_incident_count, 0);

        // 4. RSS 2.0 XML
        let recent_rfc3339 = now.to_rfc3339();
        let rss = format!(
            r#"<rss version="2.0"><channel><title>Status</title>
                <item><title>Database degraded</title><pubDate>{recent_rfc3339}</pubDate></item>
                <item><title>Resolved: DNS blip</title><pubDate>{recent_rfc3339}</pubDate></item>
            </channel></rss>"#
        );
        let res_rss = parse_status_page_payload(
            &rss,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            20.0,
            now,
        )?;
        assert_eq!(res_rss.provider.as_deref(), Some("RSS"));
        assert_eq!(res_rss.active_incident_count, 1);
        assert_eq!(res_rss.overall_status, "degraded_performance");
        assert_eq!(res_rss.component_statuses.len(), 1);
        assert_eq!(res_rss.component_statuses[0].name, "Database degraded");
        assert_eq!(res_rss.component_statuses[0].status, "incident");

        // 5. Atom XML
        let atom = format!(
            r#"<feed xmlns="http://www.w3.org/2005/Atom">
                <entry><title>Scheduled Maintenance Completed</title><updated>{recent_rfc3339}</updated></entry>
            </feed>"#
        );
        let res_atom = parse_status_page_payload(
            &atom,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            11.0,
            now,
        )?;
        assert_eq!(res_atom.provider.as_deref(), Some("Atom"));
        assert_eq!(res_atom.active_incident_count, 0);
        assert_eq!(res_atom.overall_status, "operational");

        // Malformed / empty errors
        assert!(parse_status_page_payload(
            "",
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            1.0,
            now
        )
        .is_err());
        assert!(parse_status_page_payload(
            "plain text",
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            1.0,
            now
        )
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn live_http_external_status_page_check() -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/api/v2/summary.json",
            get(|| async {
                Json(json!({
                    "status": { "indicator": "none" },
                    "components": [{ "id": "1", "name": "Web", "group": false, "status": "operational" }],
                    "incidents": []
                }))
            }),
        );
        let addr = serve(app).await?;

        let cfg = ExternalStatusPageConfig {
            url: format!("http://{addr}/api/v2/summary.json"),
            provider: ExternalStatusPageProviderType::Auto,
            scope: PageScope::new(None, &["Web".to_string()]),
            timeout: Duration::from_secs(2),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let res = check_external_status_page(&cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(res.is_online);
        assert_eq!(res.overall_status, "operational");

        // Unparseable HTTP 200 payload falls back to reachable online (tryBasicHttpCheck),
        // while an unreachable target reports offline.
        let bad_app = Router::new().route("/bad", get(|| async { "not valid json or xml" }));
        let bad_addr = serve(bad_app).await?;

        let mut bad_cfg = cfg.clone();
        bad_cfg.url = format!("http://{bad_addr}/bad");
        let bad_res = check_external_status_page(&bad_cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(bad_res.is_online);
        assert_eq!(bad_res.overall_status, "reachable");
        assert!(bad_res.failure_cause.is_empty());

        let mut offline_cfg = cfg.clone();
        offline_cfg.url = "http://127.0.0.1:1/unreachable".to_string();
        offline_cfg.scope = PageScope::default();
        let off_res = check_external_status_page(&offline_cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(!off_res.is_online);

        // Normalize status variants + OneUptime activeIncidents/componentStatuses + incident.io no-incidents + Atlassian id lookup + XML edge cases
        let now = Utc::now();
        assert_eq!(normalize_status("major_outage"), "major_outage");
        assert_eq!(normalize_status("under_maintenance"), "under_maintenance");
        assert_eq!(
            normalize_status("degraded_performance"),
            "degraded_performance"
        );
        assert_eq!(normalize_status("custom_state"), "custom_state");

        let atl_id = json!({
            "status": { "indicator": "major" },
            "components": [{ "id": "c9", "name": "DB", "group": false, "status": "major_outage" }],
            "incidents": [{ "name": "DB Down", "status": "investigating", "components": [{ "id": "c9" }] }]
        })
        .to_string();
        let r_atl = parse_status_page_payload(
            &atl_id,
            ExternalStatusPageProviderType::AtlassianStatuspage,
            None,
            &[],
            5.0,
            now,
        )?;
        assert_eq!(r_atl.overall_status, "major_outage");
        assert_eq!(r_atl.active_incident_count, 1);

        let ou_full = json!({
            "overallStatus": "degraded",
            "componentStatuses": [{ "name": "Worker", "currentStatus": { "name": "under_maintenance" }, "description": "desc" }],
            "activeIncidents": [
                { "title": "Queue delay", "affectedResources": ["Worker"] },
                { "name": "Named inc", "components": [{ "name": "Worker" }] }
            ]
        })
        .to_string();
        let r_ou = parse_status_page_payload(
            &ou_full,
            ExternalStatusPageProviderType::OneUptime,
            None,
            &[],
            4.0,
            now,
        )?;
        assert_eq!(r_ou.active_incident_count, 2);

        let io_empty =
            json!({ "affected_components": [{ "name": "Web", "status": "operational" }] })
                .to_string();
        let r_io = parse_status_page_payload(
            &io_empty,
            ExternalStatusPageProviderType::IncidentIo,
            None,
            &[],
            3.0,
            now,
        )?;
        assert_eq!(r_io.overall_status, "operational");

        // XML edge cases: RFC 2822 date, empty date, stale item, malformed XML, excessive depth
        let rfc2822_now = now.to_rfc2822();
        let old_date = (now - chrono::Duration::days(5)).to_rfc3339();
        let xml_misc = format!(
            "<rss><item><title>Recent</title><published>{rfc2822_now}</published></item><item><title>Old</title><pubDate>{old_date}</pubDate></item><item><title>NoDate</title></item></rss>"
        );
        let r_xml = parse_status_page_payload(
            &xml_misc,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            2.0,
            now,
        )?;
        // Undated item (`NoDate`) and stale item (`Old`) are excluded; only `Recent` counts.
        assert_eq!(r_xml.active_incident_count, 1);
        assert_eq!(r_xml.overall_status, "degraded_performance");

        assert!(parse_status_page_payload(
            "<rss><unclosed></rss>",
            ExternalStatusPageProviderType::Rss,
            None,
            &[],
            1.0,
            now
        )
        .is_err());
        let deep = format!("{}x{}", "<a>".repeat(70), "</a>".repeat(70));
        assert!(parse_status_page_payload(
            &deep,
            ExternalStatusPageProviderType::Rss,
            None,
            &[],
            1.0,
            now
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn malformed_json_is_no_page_and_feed_hints_on_json_fall_back_to_atlassian(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(parse("{not json", AUTO, None, &[]).is_err());

        let body = json!({ "status": { "indicator": "major" } }).to_string();
        let res = parse(&body, ExternalStatusPageProviderType::Rss, None, &[])?;
        assert_eq!(res.provider.as_deref(), Some("Atlassian Statuspage"));
        assert_eq!(res.overall_status, "major_outage");
        Ok(())
    }

    /// What is no status page says nothing of a status (#17809).
    #[test]
    fn xml_that_is_no_feed_and_json_that_is_no_page_have_no_status() {
        for body in [
            "<h1>Welcome</h1>",
            "<?xml version=\"1.0\"?><Error><Code>NoSuchKey</Code></Error>",
            "<status><item><title>Outage</title></item></status>",
            "<rss/>",
            r#"{"error":"not found"}"#,
            r#"{"ok":true,"status":"up"}"#,
            r#"{"status":{"indicator":null}}"#,
            r#"{"components":"none"}"#,
            "{}",
        ] {
            for provider in [
                AUTO,
                ExternalStatusPageProviderType::AtlassianStatuspage,
                ExternalStatusPageProviderType::IncidentIo,
                ExternalStatusPageProviderType::OneUptime,
                ExternalStatusPageProviderType::Rss,
                ExternalStatusPageProviderType::Atom,
            ] {
                let read = parse(body, provider, None, &[]);
                assert!(read.is_err(), "{provider:?} {body}: {read:?}");
            }
        }
    }

    /// The address of a monitor may be that of a page's JSON itself, whatever provider is chosen.
    #[test]
    fn the_json_of_a_page_is_read_as_what_it_is() -> Result<(), String> {
        let atlassian = r#"{"status":{"indicator":"major"},"components":[],"incidents":[]}"#;
        let incident_io = r#"{"summary":{"components":[],"ongoing_incidents":[{"name":"Down"}]}}"#;
        let oneuptime = r#"{"resources":[],"activeIncidents":[],"ongoingScheduledMaintenance":[]}"#;
        for (body, provider, status) in [
            (atlassian, "Atlassian Statuspage", "major_outage"),
            (incident_io, "incident.io", "degraded_performance"),
            (oneuptime, "OneUptime Status Page", "operational"),
        ] {
            for chosen in [
                AUTO,
                ExternalStatusPageProviderType::AtlassianStatuspage,
                ExternalStatusPageProviderType::IncidentIo,
                ExternalStatusPageProviderType::OneUptime,
            ] {
                let read = parse(body, chosen, None, &[])?;
                assert_eq!(read.provider.as_deref(), Some(provider), "{chosen:?}");
                assert_eq!(read.overall_status, status, "{chosen:?} {body}");
            }
        }
        Ok(())
    }

    #[test]
    fn atlassian_payloads_missing_sections_or_ids_still_parse(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bare = parse(
            &json!({ "status": { "indicator": "none" } }).to_string(),
            AUTO,
            None,
            &[],
        )?;
        assert_eq!(bare.overall_status, "operational");
        assert!(bare.component_statuses.is_empty());
        assert_eq!(bare.active_incident_count, 0);

        let no_ids = json!({
            "components": [
                { "name": "Core", "group": true },
                { "name": "API", "group_id": "g1", "status": "major_outage" }
            ]
        })
        .to_string();
        let res = parse(&no_ids, AUTO, None, &[])?;
        assert_eq!(res.component_statuses.len(), 1);
        assert_eq!(res.component_statuses[0].name, "API");
        // The group had no id, so the component cannot be linked to it.
        assert_eq!(res.component_statuses[0].group_name, None);
        Ok(())
    }

    #[test]
    fn incident_io_without_components_derives_status_from_incidents(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ongoing = json!({ "ongoing_incidents": [{ "name": "Checkout down" }] }).to_string();
        let res = parse(&ongoing, AUTO, None, &[])?;
        assert_eq!(res.provider.as_deref(), Some("incident.io"));
        assert_eq!(res.overall_status, "degraded_performance");
        assert_eq!(
            res.active_incident_names,
            Some(vec!["Checkout down".to_string()])
        );

        let quiet = parse(
            &json!({ "ongoing_incidents": [] }).to_string(),
            AUTO,
            None,
            &[],
        )?;
        assert_eq!(quiet.overall_status, "operational");
        Ok(())
    }

    #[test]
    fn oneuptime_payload_with_only_an_overall_status() -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({ "overallStatus": { "name": "Degraded" } }).to_string();
        let res = parse(&body, AUTO, None, &[])?;
        assert_eq!(res.provider.as_deref(), Some("OneUptime Status Page"));
        assert_eq!(res.overall_status, "degraded_performance");
        assert!(res.component_statuses.is_empty());
        assert_eq!(res.active_incident_count, 0);
        Ok(())
    }

    #[test]
    fn feeds_with_too_many_elements_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let items = "<i></i>".repeat(MAX_STATUS_FEED_XML_ELEMENTS);
        let err = parse(&format!("<rss>{items}</rss>"), AUTO, None, &[])
            .err()
            .ok_or("expected error")?;
        assert_eq!(err, "status feed XML exceeded maximum element limit");
        Ok(())
    }

    #[test]
    fn feed_items_with_empty_or_unparseable_dates_do_not_count_as_active(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let feed = "<rss><channel><item><title>Outage</title><description>details</description>\
                    <pubDate>yesterday-ish</pubDate><pubDate>2001-01-01T00:00:00Z</pubDate>\
                    </item><item><title>NoDate</title></item></channel></rss>";
        let res = parse(feed, AUTO, None, &[])?;
        assert_eq!(res.active_incident_count, 0);
        assert_eq!(res.active_incident_names, None);
        assert!(res.component_statuses.is_empty());
        assert_eq!(res.overall_status, "operational");
        Ok(())
    }

    /// Feeds write their dates in many ways, "... 10:00:00 UTC" among them: an outage of today is
    /// open in each of them (#17504).
    #[test]
    fn a_feed_s_outage_of_today_is_open_however_it_is_dated(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z")?.with_timezone(&Utc);
        let open = |date: &str| {
            let feed = format!(
                "<rss><channel><item><title>Outage</title><pubDate>{date}</pubDate></item>\
                 </channel></rss>"
            );
            parse_status_page_payload(&feed, AUTO, None, &[], 1.0, now)
                .map(|read| read.active_incident_count)
        };
        for date in [
            "Thu, 24 Dec 2026 10:00:00 UTC",
            "Thu, 24 Dec 2026 10:00:00 GMT",
            "Thu, 24 Dec 2026 11:00:00 +0100",
            "Thu, 24 Dec 2026 05:00:00 EST",
            "Thu, 24 Dec 2026 10:00:00",
            "Thursday, 24 December 2026 10:00:00 UTC",
            "24 Dec 2026 10:00 UTC",
            "Dec 24, 2026 10:00:00 UTC",
            "Thu Dec 24 2026 10:00:00 GMT+0000 (Coordinated Universal Time)",
            "2026-12-24T10:00:00Z",
            "2026-12-24T11:00:00+01:00",
            "2026-12-24T10:00:00",
            "2026-12-24 10:00:00 UTC",
            // A day ago, and by a clock that runs five minutes fast.
            "Wed, 23 Dec 2026 12:00:00 UTC",
            "Thu, 24 Dec 2026 12:05:00 UTC",
        ] {
            assert_eq!(open(date)?, 1, "{date}");
        }
        for date in [
            "Wed, 23 Dec 2026 11:59:59 UTC",
            "Thu, 24 Dec 2026 12:05:01 UTC",
            // No dates, for Node either.
            "Thu, 24 Dec 2026 25:00:00 UTC",
            "Thu, 24 Dec 2026 11:00:00 CET",
            "24/12/2026 10:00",
            "soon",
            "",
        ] {
            assert_eq!(open(date)?, 0, "{date}");
        }
        Ok(())
    }

    /// A component without a status of its own says why, as the Dashboard has it in every language
    /// (#17504).
    #[test]
    fn a_oneuptime_page_s_components_say_why_they_have_no_status(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resource = |id: &str, status: Option<&str>, is_monitored: bool, in_event: bool| {
            json!({
                "id": id,
                "name": id,
                "currentStatus": status.map(|name| json!({ "name": name })),
                "isMonitored": is_monitored,
                "isUnderMaintenance": in_event,
            })
        };
        let event = |title: &str, affected: &[&str]| json!({ "id": title, "title": title, "affectedResourceIds": affected });
        let page = json!({
            "overallStatus": null,
            "resources": [
                resource("api", Some("Operational"), true, false),
                resource("database", Some("Offline"), true, true),
                resource("search", Some("Offline"), true, true),
                resource("import", None, false, false),
                resource("billing", None, true, false),
            ],
            "activeIncidents": [],
            "ongoingScheduledMaintenance": [
                event("Disk replacement", &["database"]),
                event(" Disk replacement ", &["database"]),
                event("New version", &["database", "api"]),
                event("", &["search"]),
            ],
        });
        let read = parse(&page.to_string(), AUTO, None, &[])?;
        let components: Vec<(&str, &str, &str)> = read
            .component_statuses
            .iter()
            .map(|component| {
                let note = component.description.as_deref().unwrap_or_default();
                (component.name.as_str(), component.status.as_str(), note)
            })
            .collect();
        assert_eq!(
            components,
            [
                ("api", "operational", "Operational"),
                (
                    "database",
                    "under_maintenance",
                    "Under maintenance: Disk replacement, New version"
                ),
                ("search", "under_maintenance", "Under maintenance"),
                (
                    "import",
                    "unknown",
                    "The status page shows this resource as not monitored."
                ),
                (
                    "billing",
                    "unknown",
                    "The status page does not show this resource's status."
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn rss_atom_cdata_component_scoping_and_xml_safety_fail_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let ts = now.to_rfc3339();
        // A4-T7-07: CDATA titles, descriptions, and dates parse identically to Event::Text,
        // populate `component_statuses`, match `component_names` against titles, and emit
        // `"degraded_performance"`.
        let cdata_rss = format!(
            r#"<rss version="2.0"><channel>
                <item>
                    <title><![CDATA[US-East Database Outage]]></title>
                    <description><![CDATA[Primary replica failover]]></description>
                    <pubDate><![CDATA[{ts}]]></pubDate>
                </item>
                <item>
                    <title><![CDATA[EU Billing Latency]]></title>
                    <pubDate>{ts}</pubDate>
                </item>
            </channel></rss>"#
        );
        let scoped = parse_status_page_payload(
            &cdata_rss,
            ExternalStatusPageProviderType::Rss,
            None,
            &["Database".to_string()],
            5.0,
            now,
        )?;
        assert_eq!(scoped.overall_status, "degraded_performance");
        assert_eq!(scoped.active_incident_count, 1);
        assert_eq!(scoped.incidents_outside_scope_count, Some(1));
        assert_eq!(scoped.component_statuses.len(), 1);
        assert_eq!(scoped.component_statuses[0].name, "US-East Database Outage");
        assert_eq!(scoped.component_statuses[0].status, "incident");
        assert_eq!(
            scoped.component_statuses[0].description.as_deref(),
            Some("Primary replica failover")
        );

        // Non-matching component scope on feed stays operational (not unknown) with outside count.
        let unmatched_scope = parse_status_page_payload(
            &cdata_rss,
            ExternalStatusPageProviderType::Rss,
            None,
            &["CDN".to_string()],
            5.0,
            now,
        )?;
        assert_eq!(unmatched_scope.overall_status, "operational");
        assert_eq!(unmatched_scope.active_incident_count, 0);
        assert_eq!(unmatched_scope.incidents_outside_scope_count, Some(2));
        assert!(unmatched_scope.component_statuses.is_empty());

        // Live HTTP check: XML with `<!DOCTYPE rss [<!ENTITY ...>]>` MUST fail closed
        // (`is_online: false`) instead of falling back to `"reachable"`, while an ordinary
        // `<!DOCTYPE html>` page still falls back to `"reachable"`.
        let addr = serve(
            Router::new()
                .route(
                    "/dtd-feed.xml",
                    get(|| async {
                        r#"<?xml version="1.0"?><!DOCTYPE rss [<!ENTITY xxe "boom">]><rss><channel></channel></rss>"#
                    }),
                )
                .route(
                    "/plain.html",
                    get(|| async { "<!DOCTYPE html><html><body>OK</body></html>" }),
                ),
        )
        .await?;

        let mut dtd_cfg = ExternalStatusPageConfig {
            url: format!("http://{addr}/dtd-feed.xml"),
            provider: ExternalStatusPageProviderType::Rss,
            scope: PageScope::default(),
            timeout: Duration::from_secs(5),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let dtd_res = check_external_status_page(&dtd_cfg, 1, None)
            .await
            .ok_or("expected fail-closed response for DTD XML")?;
        assert!(
            !dtd_res.is_online,
            "XML with DOCTYPE/ENTITY must fail closed, got {dtd_res:?}"
        );
        assert_eq!(dtd_res.overall_status, "unknown");
        assert_eq!(dtd_res.total_attempts, Some(1));
        assert!(
            dtd_res.failure_cause.contains("unsupported declaration"),
            "unexpected failure_cause: {}",
            dtd_res.failure_cause
        );

        // Plain HTML5 doctype still falls back to basic HTTP reachable (`is_online: true`).
        dtd_cfg.url = format!("http://{addr}/plain.html");
        dtd_cfg.provider = ExternalStatusPageProviderType::Auto;
        let html_res = check_external_status_page(&dtd_cfg, 0, None)
            .await
            .ok_or("expected reachable response for HTML5 page")?;
        assert!(html_res.is_online);
        assert_eq!(html_res.overall_status, "reachable");
        Ok(())
    }

    #[tokio::test]
    async fn a_page_can_be_read_whatever_letters_it_begins_with(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const PAGES: [&str; 5] = [
            "<h1>Сайт работает</h1>",
            "<title>維護中</title>",
            "<h1>ok 🙂</h1>",
            "<h1>\u{fffd}\u{fffd}</h1>",
            "Все системы работают",
        ];
        let routes = PAGES.iter().enumerate();
        let app = routes.fold(Router::new(), |app, (at, page)| {
            app.route(&format!("/{at}"), get(move || async move { *page }))
        });
        let addr = serve(app).await?;
        for (at, page) in PAGES.iter().enumerate() {
            let config = ExternalStatusPageConfig {
                url: format!("http://{addr}/{at}"),
                provider: AUTO,
                scope: PageScope::default(),
                timeout: Duration::from_secs(5),
                ssrf_policy: loopback_ssrf_policy(),
                trusted_cas: TrustedCas::default(),
                proxy: ProbeProxy::default(),
                private_network_hint: None,
            };
            let checked = check_external_status_page(&config, 0, None)
                .await
                .ok_or("the check reported nothing")?;
            assert!(checked.is_online, "{page}: {checked:?}");
            assert_eq!(checked.failure_cause, "", "{page}");
            assert_eq!(checked.overall_status, "reachable", "{page}");
        }
        for (page, is_html) in [
            ("<!DOCTYPE html>", true),
            ("  <!-- Состояние --><!doctype HTML lang=\"ru\">", true),
            ("<!doctype html", true),
            ("<!doctype htmlé>", false),
            ("<!doctype 維護>", false),
            ("<!doctypé html>", false),
            ("<!doctype", false),
            ("<h1>Сайт</h1>", false),
        ] {
            assert_eq!(starts_with_html_doctype(page), is_html, "{page}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_that_cannot_be_read_is_not_that_provider_s() {
        let damaged = async { std::panic::resume_unwind(Box::new("index 9 of 8")) };
        let next = tried(damaged).await;
        assert!(matches!(next, ProviderAttempt::NotThisProvider));
    }

    #[test]
    fn a_group_scope_alone_filters_components_and_an_absent_group_is_operational(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let body = json!({
            "components": [
                { "id": "g1", "name": "Core", "group": true },
                { "id": "c1", "name": "API", "group_id": "g1", "status": "partial_outage" }
            ],
            "incidents": [{ "name": "Elsewhere", "status": "investigating", "components": [{ "name": "Billing" }] }]
        })
        .to_string();
        let in_group = parse(&body, AUTO, Some("core"), &[])?;
        assert_eq!(in_group.overall_status, "partial_outage");
        assert_eq!(in_group.incidents_outside_scope_count, Some(1));
        let empty_group = parse(&body, AUTO, Some("Payments"), &[])?;
        assert_eq!(empty_group.overall_status, "operational");
        assert!(empty_group.component_statuses.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn live_check_reports_unparseable_200_as_reachable_and_keeps_names_when_offline(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let addr = serve(
            Router::new()
                .route(
                    "/html",
                    get(|| async { "<html><body>All Systems OK</body></html>" }),
                )
                .route("/empty", get(|| async { "" })),
        )
        .await?;
        let mut cfg = ExternalStatusPageConfig {
            url: format!("http://{addr}/html"),
            provider: AUTO,
            scope: PageScope::new(None, &["Web".to_string()]),
            timeout: Duration::from_secs(2),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let html = check_external_status_page(&cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(html.is_online);
        assert_eq!(html.overall_status, "reachable");
        assert!(html.failure_cause.is_empty());
        assert_eq!(html.provider, None);
        assert_eq!(
            html.unmatched_component_names,
            Some(vec!["Web".to_string()])
        );

        cfg.url = format!("http://{addr}/empty");
        let empty = check_external_status_page(&cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(empty.is_online);
        assert_eq!(empty.overall_status, "reachable");

        cfg.url = "http://127.0.0.1:1/down".to_string();
        let offline = check_external_status_page(&cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(!offline.is_online);
        assert_eq!(offline.component_names, Some(vec!["Web".to_string()]));
        assert_eq!(offline.component_name.as_deref(), Some("Web"));
        Ok(())
    }

    /// A status page at `path` that counts its visitors and answers each after `delay`.
    async fn counted_page(
        path: &'static str,
        delay: Duration,
    ) -> std::io::Result<(ExternalStatusPageConfig, Arc<AtomicUsize>)> {
        let visits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&visits);
        let app = Router::new().route(
            path,
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(delay).await;
                    (http::StatusCode::SERVICE_UNAVAILABLE, "maintenance")
                }
            }),
        );
        let addr = serve(app).await?;
        let cfg = ExternalStatusPageConfig {
            url: format!("http://{addr}{path}"),
            provider: AUTO,
            scope: PageScope::default(),
            timeout: Duration::from_millis(300),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        Ok((cfg, visits))
    }

    /// An online check that finds the probe offline: its one site refuses connections.
    fn offline() -> std::io::Result<OnlineCheck> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        Ok(OnlineCheck::asking(vec![format!("http://{closed}/")]))
    }

    #[tokio::test]
    async fn a_page_that_cannot_be_read_is_read_again_a_second_later(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (cfg, visits) = counted_page("/unavailable", Duration::ZERO).await?;
        let started = std::time::Instant::now();

        let res = check_external_status_page(&cfg, 1, Some(&offline()?))
            .await
            .ok_or("no response")?;

        assert!(started.elapsed() >= RETRY_PAUSE);
        assert_eq!(visits.load(Ordering::SeqCst), 2);
        // The page answered: whether the probe is online is not asked.
        assert!(!res.is_online);
        assert_eq!(res.overall_status, "unreachable");
        assert_eq!(res.failure_cause, "HTTP status 503");
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.ok_or("no attempts")?;
        assert!(attempts.iter().map(|a| a.attempt_number).eq([1, 2]));
        assert!(attempts
            .iter()
            .all(|a| !a.is_online && a.failure_cause.as_deref() == Some("HTTP status 503")));
        Ok(())
    }

    #[tokio::test]
    async fn a_page_that_times_out_is_reported_in_the_probe_s_words(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (cfg, visits) = counted_page("/slow", Duration::from_secs(5)).await?;

        // A timeout is reported whether or not the probe is online.
        let res = check_external_status_page(&cfg, 1, Some(&offline()?))
            .await
            .ok_or("no response")?;

        assert_eq!(visits.load(Ordering::SeqCst), 2);
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "Request was tried 2 times and it timed out."
        );
        assert_eq!(res.total_attempts, Some(2));
        Ok(())
    }

    #[tokio::test]
    async fn an_unreachable_page_is_not_reported_by_a_probe_that_is_offline(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let (mut cfg, _) = counted_page("/", Duration::ZERO).await?;
        cfg.url = format!("http://{closed}/");
        assert!(check_external_status_page(&cfg, 0, Some(&offline()?))
            .await
            .is_none());
        // A probe that is online reports it.
        let (online_site, _) = counted_page("/", Duration::ZERO).await?;
        let online = OnlineCheck::asking(vec![online_site.url]);
        let res = check_external_status_page(&cfg, 0, Some(&online))
            .await
            .ok_or("no response")?;
        assert_eq!(res.failure_cause, "Connection Refused.");
        Ok(())
    }

    /// The paths of a page and what each answers.
    type Pages = &'static [(&'static str, &'static str)];

    /// A page of `provider` whose server closes the connection without a word for a path that is
    /// not among its `pages`, and the paths it did that for.
    async fn page_that_hangs_up(
        provider: ExternalStatusPageProviderType,
        pages: Pages,
    ) -> std::io::Result<(ExternalStatusPageConfig, Arc<Mutex<Vec<String>>>)> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let unknown = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&unknown);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0_u8; 4096];
                let read = stream.read(&mut request).await.unwrap_or_default();
                request.truncate(read);
                let request = String::from_utf8_lossy(&request);
                let path = request.split(' ').nth(1).unwrap_or_default();
                if let Some((_, body)) = pages.iter().find(|(known, _)| *known == path) {
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(answer.as_bytes()).await;
                } else {
                    asked.lock().push(path.to_string());
                }
            }
        });
        let (cfg, _) = counted_page("/", Duration::ZERO).await?;
        let cfg = ExternalStatusPageConfig {
            url: format!("http://{addr}/"),
            provider,
            timeout: Duration::from_secs(5),
            ..cfg
        };
        Ok((cfg, unknown))
    }

    /// A server that closes the connection for a path it does not know says nothing of the page:
    /// the next provider is asked, and then the page itself (#17504).
    #[tokio::test]
    async fn a_page_is_read_although_its_server_hangs_up_on_other_providers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const PAGE: (&str, &str) = ("/", "<html><body>All systems operational</body></html>");
        const INCIDENT_IO: &str = "/proxy/127.0.0.1";
        const ATLASSIAN: &str = "/api/v2/status.json";
        const ONEUPTIME: &str = "/status-page-api/summary/127.0.0.1";
        let atlassian: Pages = &[
            PAGE,
            (
                ATLASSIAN,
                r#"{"status":{"indicator":"major","description":"Partial System Outage"}}"#,
            ),
            (
                "/api/v2/components.json",
                r#"{"components":[{"id":"c1","name":"API","status":"major_outage"}]}"#,
            ),
            ("/api/v2/incidents/unresolved.json", r#"{"incidents":[]}"#),
        ];
        let (cfg, unknown) = page_that_hangs_up(AUTO, atlassian).await?;
        let read = check_external_status_page(&cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert_eq!(read.provider.as_deref(), Some("Atlassian Statuspage"));
        assert_eq!(read.overall_status, "Partial System Outage");
        assert_eq!((read.is_online, read.failure_cause.as_str()), (true, ""));
        assert_eq!(*unknown.lock(), [INCIDENT_IO]);

        for (provider, asked) in [
            (AUTO, vec![INCIDENT_IO, ATLASSIAN, ONEUPTIME]),
            (
                ExternalStatusPageProviderType::IncidentIo,
                vec![INCIDENT_IO],
            ),
            (
                ExternalStatusPageProviderType::AtlassianStatuspage,
                vec![ATLASSIAN],
            ),
            (ExternalStatusPageProviderType::OneUptime, vec![ONEUPTIME]),
        ] {
            let (cfg, unknown) = page_that_hangs_up(provider, &[PAGE]).await?;
            let read = check_external_status_page(&cfg, 0, None)
                .await
                .ok_or("no response")?;
            assert_eq!(read.overall_status, "reachable", "{provider:?}");
            assert_eq!((read.is_online, read.failure_cause.as_str()), (true, ""));
            assert_eq!(read.provider, None);
            assert_eq!(*unknown.lock(), asked);
        }
        Ok(())
    }

    /// "Auto" is no provider, and nobody knows whose page it is that did not answer (#17504). Only
    /// a page that refused the probe is known to be its provider's.
    #[tokio::test]
    async fn a_check_that_failed_names_no_provider() -> Result<(), Box<dyn std::error::Error>> {
        let (cfg, _) = counted_page("/", Duration::ZERO).await?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        for provider in [
            AUTO,
            ExternalStatusPageProviderType::IncidentIo,
            ExternalStatusPageProviderType::OneUptime,
            ExternalStatusPageProviderType::Rss,
        ] {
            for url in [format!("http://{closed}/"), "ftp://127.0.0.1/".to_string()] {
                let cfg = ExternalStatusPageConfig {
                    url,
                    provider,
                    ..cfg.clone()
                };
                let failed = check_external_status_page(&cfg, 0, None)
                    .await
                    .ok_or("no response")?;
                assert!(!failed.is_online);
                assert_ne!(failed.failure_cause, "");
                assert_eq!(failed.provider, None, "{provider:?} {}", cfg.url);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_page_the_probe_may_not_ask_is_refused_at_once(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (mut cfg, visits) = counted_page("/", Duration::ZERO).await?;
        cfg.url = cfg.url.replacen("http://", "ftp://", 1);
        let started = std::time::Instant::now();

        // The monitor's own configuration: neither tried again nor held while offline.
        let res = check_external_status_page(&cfg, 2, Some(&offline()?))
            .await
            .ok_or("no response")?;

        assert!(started.elapsed() < RETRY_PAUSE);
        assert_eq!(visits.load(Ordering::SeqCst), 0);
        assert!(!res.is_online);
        assert_eq!(res.total_attempts, Some(1));
        assert_eq!(res.is_timeout, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn root_html_status_pages_discover_atlassian_incident_io_and_oneuptime_apis(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Atlassian Statuspage serving HTML at `/` and v2 JSON at `/api/v2/*.json`.
        let atlassian_app = Router::new()
            .route("/", get(|| async { "<!doctype html><html><body>GitHub Status</body></html>" }))
            .route(
                "/api/v2/status.json",
                get(|| async {
                    Json(json!({
                        "status": { "indicator": "minor", "description": "Minor Service Outage" }
                    }))
                }),
            )
            .route(
                "/api/v2/components.json",
                get(|| async {
                    Json(json!({
                        "components": [
                            { "id": "g1", "name": "Platform", "group": true, "status": "operational" },
                            { "id": "c1", "name": "Git Operations", "group": false, "group_id": "g1", "status": "degraded_performance" },
                            { "id": "c2", "name": "Actions", "group": false, "group_id": "g1", "status": "under_maintenance" }
                        ]
                    }))
                }),
            )
            .route(
                "/api/v2/incidents/unresolved.json",
                get(|| async {
                    Json(json!({
                        "incidents": [
                            {
                                "name": "Elevated Git push latency",
                                "status": "investigating",
                                "components": [{ "id": "c1", "name": "Git Operations" }]
                            }
                        ]
                    }))
                }),
            );
        let atl_addr = serve(atlassian_app).await?;
        let atl_cfg = ExternalStatusPageConfig {
            url: format!("http://{atl_addr}/"),
            provider: AUTO,
            scope: PageScope::new(Some("Platform"), &["Git Operations".to_string()]),
            timeout: Duration::from_secs(2),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let atl_res = check_external_status_page(&atl_cfg, 0, None)
            .await
            .ok_or("missing atlassian response")?;
        assert!(atl_res.is_online);
        assert_eq!(atl_res.provider.as_deref(), Some("Atlassian Statuspage"));
        assert_eq!(atl_res.overall_status, "degraded_performance");
        assert_eq!(atl_res.component_statuses.len(), 1);
        assert_eq!(atl_res.component_statuses[0].status, "degraded_performance");
        assert_eq!(atl_res.active_incident_count, 1);
        assert_eq!(
            atl_res.active_incident_names,
            Some(vec!["Elevated Git push latency".to_string()])
        );

        // 2. incident.io serving HTML at `/` AND a decoy Atlassian shim at `/api/v2/status.json`:
        //    Auto MUST discover `/proxy/127.0.0.1` first and preserve groups + ongoing incidents.
        let incident_io_app = Router::new()
            .route("/", get(|| async { "<html><body>OpenAI Status</body></html>" }))
            .route(
                "/api/v2/status.json",
                get(|| async { Json(json!({ "status": { "indicator": "none", "description": "Shim" } })) }),
            )
            .route(
                "/proxy/127.0.0.1",
                get(|| async {
                    Json(json!({
                        "summary": {
                            "components": [{ "id": "comp-1", "name": "Chat API" }],
                            "structure": {
                                "items": [{
                                    "group": {
                                        "name": "Inference",
                                        "components": [{ "component_id": "comp-1", "name": "Chat API" }]
                                    }
                                }]
                            },
                            "affected_components": [{ "component_id": "comp-1", "status": "partial_outage" }],
                            "ongoing_incidents": [{
                                "name": "Elevated API errors",
                                "affected_components": [{ "component_id": "comp-1" }]
                            }]
                        }
                    }))
                }),
            );
        let io_addr = serve(incident_io_app).await?;
        let io_cfg = ExternalStatusPageConfig {
            url: format!("http://{io_addr}/"),
            provider: AUTO,
            scope: PageScope::new(Some("Inference"), &["Chat API".to_string()]),
            timeout: Duration::from_secs(2),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let io_res = check_external_status_page(&io_cfg, 0, None)
            .await
            .ok_or("missing incident.io response")?;
        assert!(io_res.is_online);
        assert_eq!(io_res.provider.as_deref(), Some("incident.io"));
        assert_eq!(io_res.overall_status, "partial_outage");
        assert_eq!(io_res.active_incident_count, 1);

        // 3. OneUptime Status Page serving HTML at `/status-page/<uuid>` and summary at
        //    `/status-page-api/summary/<uuid>`.
        let page_id = "11111111-2222-3333-4444-555555555555";
        let ou_app = Router::new()
            .route(
                &format!("/status-page/{page_id}"),
                get(|| async { "<html><body>Status Page</body></html>" }),
            )
            .route(
                &format!("/status-page-api/summary/{page_id}"),
                get(|| async {
                    Json(json!({
                        "overallStatus": { "name": "Offline", "isOperational": false },
                        "resources": [
                            {
                                "id": "r1",
                                "name": "Primary API",
                                "groupName": "Production",
                                "currentStatus": { "name": "Offline", "isOperational": false },
                                "isMonitored": true,
                                "isUnderMaintenance": false
                            },
                            {
                                "id": "r2",
                                "name": "Scheduled DB",
                                "groupName": "Production",
                                "currentStatus": { "name": "Operational", "isOperational": true },
                                "isMonitored": true,
                                "isUnderMaintenance": true
                            }
                        ],
                        "activeIncidents": [{
                            "id": "inc-1",
                            "title": "API Outage",
                            "affectedResourceIds": ["r1"]
                        }],
                        "ongoingScheduledMaintenance": []
                    }))
                }),
            );
        let ou_addr = serve(ou_app).await?;
        let ou_cfg = ExternalStatusPageConfig {
            url: format!("http://{ou_addr}/status-page/{page_id}"),
            provider: AUTO,
            scope: PageScope::default(),
            timeout: Duration::from_secs(2),
            ssrf_policy: loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            private_network_hint: None,
        };
        let ou_res = check_external_status_page(&ou_cfg, 0, None)
            .await
            .ok_or("missing oneuptime response")?;
        assert!(ou_res.is_online);
        assert_eq!(ou_res.provider.as_deref(), Some("OneUptime Status Page"));
        assert_eq!(ou_res.overall_status, "major_outage");
        assert_eq!(ou_res.component_statuses[0].status, "major_outage");
        assert_eq!(ou_res.component_statuses[1].status, "under_maintenance");
        assert_eq!(ou_res.active_incident_count, 1);

        Ok(())
    }

    #[test]
    fn xml_status_feed_decodes_entities_and_char_refs() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let pub_date = now.to_rfc2822();
        let rss = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><title>Status</title>
  <item>
    <title>API &amp; Auth&#x20;Outage</title>
    <description>Impact on EU &lt;primary&gt; &apos;edge&apos;</description>
    <pubDate>{pub_date}</pubDate>
  </item>
</channel></rss>"#
        );
        let parsed = parse_xml_feed(&rss, now).map_err(|e| format!("{e:?}"))?;
        assert_eq!(parsed.provider, ExternalStatusPageProviderType::Rss);
        assert_eq!(parsed.recent_items.len(), 1);
        assert_eq!(parsed.recent_items[0].title, "API & Auth Outage");
        assert_eq!(
            parsed.recent_items[0].description.as_deref(),
            Some("Impact on EU <primary> 'edge'")
        );
        Ok(())
    }
}
