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
use crate::wire::{
    ExternalStatusPageComponentStatus, ExternalStatusPageMonitorResponse,
    ExternalStatusPageProviderType, ProbeAttempt,
};
use chrono::{DateTime, Utc};
use http::Method;
use ou_http_kit::SsrfPolicy;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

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
    /// Optional component group name filter.
    pub component_group_name: Option<String>,
    /// Optional component name filters.
    pub component_names: Vec<String>,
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
    overall_status: String,
    components: Vec<ExternalStatusPageComponentStatus>,
    active_incidents: Vec<ParsedIncident>,
}

#[derive(Debug, Clone)]
struct ParsedIncident {
    name: String,
    affected_component_names: Vec<String>,
}

/// Auto-detects the status page format from `body` (or uses `hint`) and parses into
/// `ExternalStatusPageMonitorResponse` with scope filtering applied.
pub fn parse_status_page_payload(
    body: &str,
    hint: ExternalStatusPageProviderType,
    component_group_name: Option<&str>,
    component_names: &[String],
    response_time_in_ms: f64,
    now: DateTime<Utc>,
) -> Result<ExternalStatusPageMonitorResponse, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("status page returned empty body".to_string());
    }

    let contents = if trimmed.starts_with('{') {
        let json: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("invalid status page JSON: {e}"))?;
        parse_json_status_page(&json, hint)?
    } else if trimmed.starts_with('<') {
        parse_xml_feed(trimmed, hint, now)?
    } else {
        return Err("unrecognized status page payload format".to_string());
    };

    Ok(apply_scope_and_build_response(
        contents,
        component_group_name,
        component_names,
        response_time_in_ms,
    ))
}

fn parse_json_status_page(
    json: &Value,
    hint: ExternalStatusPageProviderType,
) -> Result<ParsedPageContents, String> {
    let detected = match hint {
        ExternalStatusPageProviderType::Auto => detect_json_provider(json),
        other => other,
    };

    match detected {
        ExternalStatusPageProviderType::AtlassianStatuspage => Ok(parse_atlassian(json)),
        ExternalStatusPageProviderType::IncidentIo => Ok(parse_incident_io(json)),
        ExternalStatusPageProviderType::OneUptime => Ok(parse_oneuptime(json)),
        _ => Ok(parse_atlassian(json)),
    }
}

fn detect_json_provider(json: &Value) -> ExternalStatusPageProviderType {
    if json.get("ongoing_incidents").is_some()
        || json
            .get("summary")
            .and_then(|s| s.get("ongoing_incidents"))
            .is_some()
        || json.get("affected_components").is_some()
    {
        return ExternalStatusPageProviderType::IncidentIo;
    }
    if json.get("overallStatus").is_some()
        || json.get("resources").is_some()
        || json.get("activeIncidents").is_some()
    {
        return ExternalStatusPageProviderType::OneUptime;
    }
    ExternalStatusPageProviderType::AtlassianStatuspage
}

fn parse_atlassian(json: &Value) -> ParsedPageContents {
    let mut group_id_to_name = BTreeMap::new();
    if let Some(comps) = json.get("components").and_then(Value::as_array) {
        for c in comps {
            if c.get("group").and_then(Value::as_bool) == Some(true) {
                if let (Some(id), Some(name)) = (
                    c.get("id").and_then(Value::as_str),
                    c.get("name").and_then(Value::as_str),
                ) {
                    group_id_to_name.insert(id.to_string(), name.to_string());
                }
            }
        }
    }

    let mut components = Vec::new();
    let mut comp_id_to_name = BTreeMap::new();
    if let Some(comps) = json.get("components").and_then(Value::as_array) {
        for c in comps {
            let is_group = c.get("group").and_then(Value::as_bool).unwrap_or(false);
            let name = c
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            if let Some(id) = c.get("id").and_then(Value::as_str) {
                comp_id_to_name.insert(id.to_string(), name.clone());
            }
            if is_group {
                continue;
            }
            let status = normalize_status(
                c.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("operational"),
            );
            let group_name = c
                .get("group_id")
                .and_then(Value::as_str)
                .and_then(|gid| group_id_to_name.get(gid))
                .cloned();
            let description = c
                .get("description")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            components.push(ExternalStatusPageComponentStatus {
                name,
                status,
                description,
                group_name,
            });
        }
    }

    let mut active_incidents = Vec::new();
    if let Some(incidents) = json.get("incidents").and_then(Value::as_array) {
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
                .unwrap_or("Incident")
                .to_string();
            let affected: Vec<String> = inc
                .get("components")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| {
                            c.get("name")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                                .or_else(|| {
                                    c.get("id")
                                        .and_then(Value::as_str)
                                        .and_then(|id| comp_id_to_name.get(id))
                                        .cloned()
                                })
                        })
                        .collect()
                })
                .unwrap_or_default();
            active_incidents.push(ParsedIncident {
                name,
                affected_component_names: affected,
            });
        }
    }

    let indicator = json
        .pointer("/status/indicator")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let overall_status = normalize_status(indicator);

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::AtlassianStatuspage,
        overall_status,
        components,
        active_incidents,
    }
}

fn parse_incident_io(json: &Value) -> ParsedPageContents {
    let root = json.get("summary").unwrap_or(json);
    let mut components = Vec::new();
    if let Some(comps) = root
        .get("components")
        .or_else(|| root.get("affected_components"))
        .and_then(Value::as_array)
    {
        for c in comps {
            let name = c
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            let status = normalize_status(
                c.get("current_status")
                    .or_else(|| c.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("operational"),
            );
            let group_name = c
                .get("group_name")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            components.push(ExternalStatusPageComponentStatus {
                name,
                status,
                description: None,
                group_name,
            });
        }
    }

    let mut active_incidents = Vec::new();
    if let Some(incs) = root.get("ongoing_incidents").and_then(Value::as_array) {
        for inc in incs {
            let name = inc
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Incident")
                .to_string();
            let affected: Vec<String> = inc
                .get("affected_components")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("name").and_then(Value::as_str))
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            active_incidents.push(ParsedIncident {
                name,
                affected_component_names: affected,
            });
        }
    }

    let overall_status = if !active_incidents.is_empty() {
        worst_status_from_components(&components).unwrap_or_else(|| "degraded".to_string())
    } else {
        worst_status_from_components(&components).unwrap_or_else(|| "operational".to_string())
    };

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::IncidentIo,
        overall_status,
        components,
        active_incidents,
    }
}

fn parse_oneuptime(json: &Value) -> ParsedPageContents {
    let mut components = Vec::new();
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
            let status = normalize_status(
                r.get("status")
                    .or_else(|| r.pointer("/currentStatus/name"))
                    .and_then(Value::as_str)
                    .unwrap_or("operational"),
            );
            let group_name = r
                .get("groupName")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let description = r
                .get("description")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            components.push(ExternalStatusPageComponentStatus {
                name,
                status,
                description,
                group_name,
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
                .unwrap_or("Incident")
                .to_string();
            let affected: Vec<String> = inc
                .get("affectedResources")
                .or_else(|| inc.get("components"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| {
                            v.as_str()
                                .or_else(|| v.get("name").and_then(Value::as_str))
                                .map(ToString::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            active_incidents.push(ParsedIncident {
                name,
                affected_component_names: affected,
            });
        }
    }

    let overall_raw = json
        .get("overallStatus")
        .and_then(|v| v.as_str().or_else(|| v.get("name").and_then(Value::as_str)))
        .unwrap_or("operational");
    let overall_status = normalize_status(overall_raw);

    ParsedPageContents {
        provider: ExternalStatusPageProviderType::OneUptime,
        overall_status,
        components,
        active_incidents,
    }
}

fn parse_xml_feed(
    xml: &str,
    hint: ExternalStatusPageProviderType,
    now: DateTime<Utc>,
) -> Result<ParsedPageContents, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut elements = 0usize;
    let mut depth = 0usize;
    let mut provider = hint;
    let mut in_item = false;
    let mut current_tag = String::new();
    let mut item_title = String::new();
    let mut item_date = String::new();
    let mut active_incidents = Vec::new();

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                elements += 1;
                depth += 1;
                if elements > MAX_STATUS_FEED_XML_ELEMENTS {
                    return Err("status feed XML exceeded maximum element limit".to_string());
                }
                if depth > MAX_STATUS_FEED_XML_DEPTH {
                    return Err("status feed XML exceeded maximum depth limit".to_string());
                }
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if depth == 1 {
                    if tag == "html" {
                        return Err("HTML document is not an RSS or Atom feed".to_string());
                    } else if tag == "rss" {
                        provider = ExternalStatusPageProviderType::Rss;
                    } else if tag == "feed" {
                        provider = ExternalStatusPageProviderType::Atom;
                    }
                }
                if tag == "item" || tag == "entry" {
                    in_item = true;
                    item_title.clear();
                    item_date.clear();
                } else if in_item {
                    current_tag = tag;
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if tag == "item" || tag == "entry" {
                    if is_recent_feed_item(&item_date, now) && !item_title.is_empty() {
                        let lower = item_title.to_ascii_lowercase();
                        if !lower.contains("resolved") && !lower.contains("completed") {
                            active_incidents.push(ParsedIncident {
                                name: item_title.clone(),
                                affected_component_names: Vec::new(),
                            });
                        }
                    }
                    in_item = false;
                }
                current_tag.clear();
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Text(t)) if in_item => {
                let text = t.unescape().map(|s| s.into_owned()).unwrap_or_default();
                match current_tag.as_str() {
                    "title" => item_title.push_str(&text),
                    "pubdate" | "updated" | "published" if item_date.is_empty() => {
                        item_date = text;
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("malformed status feed XML: {e}")),
            _ => {}
        }
        buf.clear();
    }

    if provider == ExternalStatusPageProviderType::Auto {
        provider = ExternalStatusPageProviderType::Rss;
    }

    let overall_status = if active_incidents.is_empty() {
        "operational".to_string()
    } else {
        "degraded".to_string()
    };

    Ok(ParsedPageContents {
        provider,
        overall_status,
        components: Vec::new(),
        active_incidents,
    })
}

fn is_recent_feed_item(raw_date: &str, now: DateTime<Utc>) -> bool {
    let trimmed = raw_date.trim();
    if trimmed.is_empty() {
        return true;
    }
    let parsed = DateTime::parse_from_rfc3339(trimmed)
        .or_else(|_| DateTime::parse_from_rfc2822(trimmed))
        .ok()
        .map(|d| d.with_timezone(&Utc));
    let Some(dt) = parsed else {
        return true;
    };
    let age_secs = now.signed_duration_since(dt).num_seconds();
    (-300..=FEED_ACTIVE_WINDOW_SECS).contains(&age_secs)
}

fn apply_scope_and_build_response(
    contents: ParsedPageContents,
    component_group_name: Option<&str>,
    component_names: &[String],
    response_time_in_ms: f64,
) -> ExternalStatusPageMonitorResponse {
    let group_scoped: Vec<ExternalStatusPageComponentStatus> = match component_group_name {
        Some(g) if !g.trim().is_empty() => {
            let needle = g.trim().to_ascii_lowercase();
            contents
                .components
                .iter()
                .filter(|c| {
                    c.group_name
                        .as_deref()
                        .is_some_and(|gn| gn.to_ascii_lowercase() == needle)
                })
                .cloned()
                .collect()
        }
        _ => contents.components.clone(),
    };

    let has_name_filter = !component_names.is_empty();
    let has_any_scope =
        has_name_filter || component_group_name.is_some_and(|g| !g.trim().is_empty());

    let mut unmatched = Vec::new();
    let scoped_components: Vec<ExternalStatusPageComponentStatus> = if has_name_filter {
        let mut matched = Vec::new();
        for wanted in component_names {
            let needle = wanted.trim().to_ascii_lowercase();
            let found: Vec<_> = group_scoped
                .iter()
                .filter(|c| c.name.to_ascii_lowercase() == needle)
                .cloned()
                .collect();
            if found.is_empty() {
                unmatched.push(wanted.clone());
            } else {
                matched.extend(found);
            }
        }
        matched
    } else {
        group_scoped
    };

    let scoped_names_lower: BTreeSet<String> = scoped_components
        .iter()
        .map(|c| c.name.to_ascii_lowercase())
        .collect();

    let mut in_scope_incidents = Vec::new();
    let mut outside_scope_count = 0usize;
    for inc in &contents.active_incidents {
        if !has_any_scope {
            in_scope_incidents.push(inc.name.clone());
            continue;
        }
        let affects_scope = inc
            .affected_component_names
            .iter()
            .any(|n| scoped_names_lower.contains(&n.to_ascii_lowercase()));
        if affects_scope {
            in_scope_incidents.push(inc.name.clone());
        } else {
            outside_scope_count += 1;
        }
    }

    let overall_status = if has_any_scope {
        worst_status_from_components(&scoped_components).unwrap_or_else(|| "unknown".to_string())
    } else {
        contents.overall_status
    };

    ExternalStatusPageMonitorResponse {
        is_online: true,
        overall_status,
        component_statuses: scoped_components,
        active_incident_count: in_scope_incidents.len(),
        response_time_in_ms,
        failure_cause: String::new(),
        provider: Some(contents.provider.as_str().to_string()),
        component_group_name: component_group_name.map(ToString::to_string),
        component_name: component_names.first().cloned(),
        component_names: if component_names.is_empty() {
            None
        } else {
            Some(component_names.to_vec())
        },
        unmatched_component_names: if unmatched.is_empty() {
            None
        } else {
            Some(unmatched)
        },
        incidents_outside_scope_count: if has_any_scope {
            Some(outside_scope_count)
        } else {
            None
        },
        active_incident_names: if in_scope_incidents.is_empty() {
            None
        } else {
            Some(in_scope_incidents)
        },
        raw_body: None,
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
    }
}

fn normalize_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "operational" | "up" | "ok" | "all systems operational" => {
            "operational".to_string()
        }
        "minor" | "degraded" | "degraded_performance" | "degraded performance" => {
            "degraded".to_string()
        }
        "partial_outage" | "partial outage" => "partial_outage".to_string(),
        "major" | "critical" | "major_outage" | "major outage" | "down" => {
            "major_outage".to_string()
        }
        "maintenance" | "under_maintenance" | "scheduled_maintenance" => "maintenance".to_string(),
        other => other.to_string(),
    }
}

fn status_severity(status: &str) -> u8 {
    match status {
        "operational" => 0,
        "maintenance" => 1,
        "degraded" => 2,
        "partial_outage" => 3,
        "major_outage" => 4,
        _ => 0,
    }
}

fn worst_status_from_components(
    components: &[ExternalStatusPageComponentStatus],
) -> Option<String> {
    components
        .iter()
        .max_by_key(|c| status_severity(&c.status))
        .map(|c| c.status.clone())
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
        let (mut response, unanswered) = fetch_status_page(config).await;
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some((started.elapsed().as_secs_f64() * 1000.0).ceil()),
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

/// One attempt at the status page: what it says, or why it could not be read; and the
/// request's outcome when the page never answered.
async fn fetch_status_page(
    config: &ExternalStatusPageConfig,
) -> (
    ExternalStatusPageMonitorResponse,
    Option<HttpMonitorOutcome>,
) {
    let mut http_cfg = HttpMonitorRequestConfig::api(
        config.url.clone(),
        Method::GET,
        BTreeMap::new(),
        ApiRequestBody::None,
        config.ssrf_policy.clone(),
    );
    http_cfg.timeout = config.timeout;
    http_cfg.trusted_cas = config.trusted_cas.clone();
    http_cfg.proxy = config.proxy.clone();
    http_cfg.private_network_hint = config.private_network_hint.clone();

    let res = execute_http_monitor(&http_cfg).await;
    if !res.is_online {
        let response = ExternalStatusPageMonitorResponse {
            is_online: false,
            overall_status: "unknown".to_string(),
            component_statuses: Vec::new(),
            active_incident_count: 0,
            response_time_in_ms: res.response_time_in_ms,
            failure_cause: res.failure_cause.clone(),
            provider: Some(config.provider.as_str().to_string()),
            component_group_name: config.component_group_name.clone(),
            component_name: config.component_names.first().cloned(),
            component_names: if config.component_names.is_empty() {
                None
            } else {
                Some(config.component_names.clone())
            },
            unmatched_component_names: None,
            incidents_outside_scope_count: None,
            active_incident_names: None,
            raw_body: None,
            is_timeout: Some(res.is_timeout),
            probe_attempts: None,
            total_attempts: None,
        };
        return (response, Some(res));
    }

    let status_code = res.response_code.unwrap_or(200);
    if status_code >= 400 {
        let response = ExternalStatusPageMonitorResponse {
            is_online: false,
            overall_status: "unreachable".to_string(),
            component_statuses: Vec::new(),
            active_incident_count: 0,
            response_time_in_ms: res.response_time_in_ms,
            failure_cause: format!("HTTP status {status_code}"),
            provider: None,
            component_group_name: config.component_group_name.clone(),
            component_name: config.component_names.first().cloned(),
            component_names: if config.component_names.is_empty() {
                None
            } else {
                Some(config.component_names.clone())
            },
            unmatched_component_names: None,
            incidents_outside_scope_count: None,
            active_incident_names: None,
            raw_body: None,
            is_timeout: Some(false),
            probe_attempts: None,
            total_attempts: None,
        };
        return (response, None);
    }

    let body_text = match res.response_body {
        Some(Value::String(s)) => s,
        Some(other) => other.to_string(),
        None => String::new(),
    };

    // Match Node's `ExternalStatusPageMonitorUtil.tryBasicHttpCheck`: when an HTTP 2xx/3xx
    // response cannot be parsed as a known status-page provider or feed, fall back to a
    // basic reachability result (`isOnline: true`, `overallStatus: "reachable"`).
    let response = match parse_status_page_payload(
        &body_text,
        config.provider,
        config.component_group_name.as_deref(),
        &config.component_names,
        res.response_time_in_ms,
        Utc::now(),
    ) {
        Ok(parsed) => parsed,
        Err(_) => ExternalStatusPageMonitorResponse {
            is_online: true,
            overall_status: "reachable".to_string(),
            component_statuses: Vec::new(),
            active_incident_count: 0,
            response_time_in_ms: res.response_time_in_ms,
            failure_cause: String::new(),
            provider: None,
            component_group_name: config.component_group_name.clone(),
            component_name: config.component_names.first().cloned(),
            component_names: if config.component_names.is_empty() {
                None
            } else {
                Some(config.component_names.clone())
            },
            unmatched_component_names: if config.component_names.is_empty() {
                None
            } else {
                Some(config.component_names.clone())
            },
            incidents_outside_scope_count: None,
            active_incident_names: None,
            raw_body: None,
            is_timeout: Some(false),
            probe_attempts: None,
            total_attempts: None,
        },
    };
    (response, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{loopback_ssrf_policy, serve};
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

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
        assert_eq!(scoped.overall_status, "degraded");
        assert_eq!(scoped.component_statuses.len(), 1);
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
        assert_eq!(res_rss.overall_status, "degraded");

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
            component_group_name: None,
            component_names: vec!["Web".to_string()],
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
        offline_cfg.component_names = Vec::new();
        let off_res = check_external_status_page(&offline_cfg, 0, None)
            .await
            .ok_or("no response")?;
        assert!(!off_res.is_online);

        // Normalize status & severity variants + OneUptime activeIncidents/componentStatuses + incident.io no-incidents + Atlassian id lookup + XML edge cases
        let now = Utc::now();
        assert_eq!(normalize_status("major_outage"), "major_outage");
        assert_eq!(normalize_status("under_maintenance"), "maintenance");
        assert_eq!(normalize_status("custom_state"), "custom_state");
        assert_eq!(status_severity("maintenance"), 1);
        assert_eq!(status_severity("major_outage"), 4);
        assert_eq!(status_severity("unknown"), 0);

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

        // XML edge cases: RFC 2822 date, empty date, stale item, malformed XML, excessive depth, generic root
        let rfc2822_now = now.to_rfc2822();
        let old_date = (now - chrono::Duration::days(5)).to_rfc3339();
        let xml_misc = format!(
            "<status><item><title>Recent</title><published>{rfc2822_now}</published></item><item><title>Old</title><pubDate>{old_date}</pubDate></item><item><title>NoDate</title></item></status>"
        );
        let r_xml = parse_status_page_payload(
            &xml_misc,
            ExternalStatusPageProviderType::Auto,
            None,
            &[],
            2.0,
            now,
        )?;
        assert_eq!(r_xml.active_incident_count, 2);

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
    fn malformed_json_is_reported_and_feed_hints_on_json_fall_back_to_atlassian(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let err = parse("{not json", AUTO, None, &[])
            .err()
            .ok_or("expected error")?;
        assert!(err.starts_with("invalid status page JSON"), "{err}");

        let body = json!({ "status": { "indicator": "major" } }).to_string();
        let res = parse(&body, ExternalStatusPageProviderType::Rss, None, &[])?;
        assert_eq!(res.provider.as_deref(), Some("Atlassian Statuspage"));
        assert_eq!(res.overall_status, "major_outage");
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
        assert_eq!(res.overall_status, "degraded");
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
        assert_eq!(res.overall_status, "degraded");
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
    fn feed_items_with_unparseable_dates_count_as_active() -> Result<(), Box<dyn std::error::Error>>
    {
        let feed = "<rss><channel><item><title>Outage</title><description>details</description>\
                    <pubDate>yesterday-ish</pubDate><pubDate>2001-01-01T00:00:00Z</pubDate>\
                    </item></channel></rss>";
        let res = parse(feed, AUTO, None, &[])?;
        assert_eq!(res.active_incident_names, Some(vec!["Outage".to_string()]));
        assert_eq!(res.overall_status, "degraded");
        Ok(())
    }

    #[test]
    fn a_group_scope_alone_filters_components_and_reports_unknown_when_empty(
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
        assert_eq!(empty_group.overall_status, "unknown");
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
            component_group_name: None,
            component_names: vec!["Web".to_string()],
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
            component_group_name: None,
            component_names: Vec::new(),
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
}
