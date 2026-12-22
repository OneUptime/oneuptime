//! What a monitor of an uptime tool becomes in OneUptime
//! (`ToolImportMonitorBuilder`, with the rules of `ToolImportMonitorRules`).
//!
//! The import creates each monitor the way the Create Monitor form would: the
//! same monitor type, the project's own statuses and severities, and the
//! form's default criteria for that type. "Offline" opens an incident and
//! changes the monitor's status, "online" puts it back, and an SSL
//! certificate monitor warns before its certificate expires. Only what the
//! tool set differently is changed: the status codes that count as up, the
//! keyword a page must (or must not) contain, how long a heartbeat may stay
//! silent, and how many days ahead a certificate warning comes. So an
//! imported monitor says "up" only when the tool said "up".
//!
//! Pure: the applier hands it the project's statuses and severities, and the
//! planner asks the same [`monitor_problem`] before it offers a monitor, so
//! the import never fails on an address the preview called fine.

use super::types::{ImportedKeyword, ImportedMonitor, ImportedStatusCodeRange};
use ou_notifications::node_url::{hostname_from_text, port_from_text, url_from_string};
use serde_json::{json, Map, Value};
use std::net::{Ipv4Addr, Ipv6Addr};
use uuid::Uuid;

/// The monitor types an import creates (`TOOL_IMPORT_MONITOR_TYPES`).
/// Anything else an adapter met has no monitor type, and the preview names
/// it as not brought over.
pub const TOOL_IMPORT_MONITOR_TYPES: [&str; 8] = [
    "Website",
    "API",
    "Ping",
    "Port",
    "SSL Certificate",
    "DNS",
    "Incoming Request",
    "Manual",
];

/// The monitor types whose destination is a URL, a host, or a name to look up.
const NEEDS_DESTINATION: [&str; 6] = ["Website", "API", "Ping", "Port", "SSL Certificate", "DNS"];

/// The monitor types probes check (`MonitorTypeHelper.isProbableMonitor`), of
/// those an import makes.
const PROBED: [&str; 6] = NEEDS_DESTINATION;

/// The lowest HTTP status code there is (`LOWEST_STATUS_CODE`).
pub const LOWEST_STATUS_CODE: i64 = 100;
/// The highest (`HIGHEST_STATUS_CODE`).
pub const HIGHEST_STATUS_CODE: i64 = 599;

/// OneUptime's own rule for a new Website or API monitor: every 2xx and 3xx is up
/// (`DEFAULT_ACCEPTED_STATUS_CODES`).
const DEFAULT_ACCEPTED_STATUS_CODES: ImportedStatusCodeRange =
    ImportedStatusCodeRange { from: 200, to: 399 };

/// What the monitor form and the API say of an API monitor's body no check
/// could send (`REQUEST_BODY_NOT_JSON_MESSAGE`).
pub const REQUEST_BODY_NOT_JSON_MESSAGE: &str = "This API monitor's request body is not valid JSON. Use an object, an array or a single value such as a string or a number, or leave the body empty.";

/// The longest OneUptime waits for one check, in seconds
/// (`TOOL_IMPORT_MAX_TIMEOUT_SECONDS`, `MAX_MONITOR_REQUEST_TIMEOUT_IN_MS / 1000`).
pub const TOOL_IMPORT_MAX_TIMEOUT_SECONDS: f64 = 60.0;

/// How often OneUptime checks a monitor: a cron expression and its seconds
/// (`ToolImportMonitoringInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitoringInterval {
    /// The cron expression the monitor is saved with.
    pub cron: &'static str,
    /// How many seconds apart its checks are.
    pub seconds: i64,
}

/// The intervals the Create Monitor form offers, shortest first
/// (`TOOL_IMPORT_MONITORING_INTERVALS`).
pub const TOOL_IMPORT_MONITORING_INTERVALS: [MonitoringInterval; 9] = [
    MonitoringInterval {
        cron: "* * * * *",
        seconds: 60,
    },
    MonitoringInterval {
        cron: "*/2 * * * *",
        seconds: 2 * 60,
    },
    MonitoringInterval {
        cron: "*/5 * * * *",
        seconds: 5 * 60,
    },
    MonitoringInterval {
        cron: "*/10 * * * *",
        seconds: 10 * 60,
    },
    MonitoringInterval {
        cron: "*/15 * * * *",
        seconds: 15 * 60,
    },
    MonitoringInterval {
        cron: "*/30 * * * *",
        seconds: 30 * 60,
    },
    MonitoringInterval {
        cron: "0 * * * *",
        seconds: 60 * 60,
    },
    MonitoringInterval {
        cron: "0 0 * * *",
        seconds: 24 * 60 * 60,
    },
    MonitoringInterval {
        cron: "0 0 * * 0",
        seconds: 7 * 24 * 60 * 60,
    },
];

/// What a monitor whose tool does not say how often it checks is checked at:
/// every five minutes, the Create Monitor form's own default.
const DEFAULT_MONITORING_INTERVAL: MonitoringInterval = TOOL_IMPORT_MONITORING_INTERVALS[2];

/// `toMonitoringInterval`: the interval OneUptime offers that is closest to
/// how often the tool checks and, of two equally close, the shorter one.
/// Faster than once a minute is once a minute.
pub fn to_monitoring_interval(seconds: Option<f64>) -> MonitoringInterval {
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) else {
        return DEFAULT_MONITORING_INTERVAL;
    };
    let distance = |interval: &MonitoringInterval| {
        #[allow(clippy::cast_precision_loss)]
        let interval_seconds = interval.seconds as f64;
        (interval_seconds - seconds).abs()
    };
    let mut best = TOOL_IMPORT_MONITORING_INTERVALS[0];
    for interval in TOOL_IMPORT_MONITORING_INTERVALS {
        if distance(&interval) < distance(&best) {
            best = interval;
        }
    }
    best
}

/// Whether probes check a monitor of `monitor_type` (`MonitorTypeHelper.isProbableMonitor`).
pub fn is_probed(monitor_type: &str) -> bool {
    PROBED.contains(&monitor_type)
}

/// `toHeartbeatMinutes`: a heartbeat's silence in whole minutes, rounded up.
pub fn to_heartbeat_minutes(seconds: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let minutes = (seconds / 60.0).ceil() as i64;
    minutes.max(1)
}

/// `mergeStatusCodeRanges`: sorted, with overlapping and touching ranges joined.
pub fn merge_status_code_ranges(
    ranges: &[ImportedStatusCodeRange],
) -> Vec<ImportedStatusCodeRange> {
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|range| range.from);
    let mut merged: Vec<ImportedStatusCodeRange> = Vec::new();
    for range in sorted {
        match merged.last_mut() {
            Some(last) if range.from <= last.to + 1 => last.to = last.to.max(range.to),
            _ => merged.push(range),
        }
    }
    merged
}

/// `isDefaultStatusCodeRanges`: whether the ranges say what OneUptime's own
/// default says, 2xx and 3xx.
pub fn is_default_status_code_ranges(ranges: Option<&[ImportedStatusCodeRange]>) -> bool {
    let Some(ranges) = ranges.filter(|ranges| !ranges.is_empty()) else {
        return true;
    };
    merge_status_code_ranges(ranges) == [DEFAULT_ACCEPTED_STATUS_CODES]
}

/// Why a monitor cannot be built (`getToolImportMonitorProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorProblem {
    /// OneUptime has no monitor for the tool's check.
    Type,
    /// OneUptime cannot read the address it checks.
    Address,
}

/// What a monitor checks, as its step names it (`IP`, `Hostname` or `URL`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Destination {
    Ip(String),
    Hostname(String),
    Url(String),
}

impl Destination {
    fn to_json(&self) -> Value {
        match self {
            Self::Ip(value) => json!({ "_type": "IP", "value": value }),
            Self::Hostname(value) => json!({ "_type": "Hostname", "value": value }),
            Self::Url(value) => json!({ "_type": "URL", "value": value }),
        }
    }
}

/// Whether `value` is an IP address to Node (`IP.isIP`): IPv4 in four parts
/// with no leading zeros, or IPv6.
fn is_ip(value: &str) -> bool {
    value.parse::<Ipv4Addr>().is_ok() || is_ipv6(value)
}

/// Whether `value` is an IPv6 address to Node (`IP.isIPv6`): the RFC 4291
/// text forms, or a link-local address with its zone (`fe80::1%eth0`).
fn is_ipv6(value: &str) -> bool {
    if value.parse::<Ipv6Addr>().is_ok() {
        return true;
    }
    // `fe80:(?::[0-9a-fA-F]{0,4}){0,4}%[0-9a-zA-Z]{1,}`, in any case.
    let Some((address, zone)) = value.split_once('%') else {
        return false;
    };
    if zone.is_empty() || !zone.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let lower = address.to_ascii_lowercase();
    let Some(groups) = lower.strip_prefix("fe80:") else {
        return false;
    };
    if groups.is_empty() {
        return true;
    }
    let Some(groups) = groups.strip_prefix(':') else {
        return false;
    };
    let groups: Vec<&str> = groups.split(':').collect();
    groups.len() <= 4
        && groups
            .iter()
            .all(|group| group.len() <= 4 && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `HostAddressUtil.stripBrackets`: an IPv6 address without its brackets.
fn strip_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    match trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Some(inner) if is_ipv6(inner) => inner,
        _ => trimmed,
    }
}

/// `Hostname.fromAuthority(host).toString()`: a host and perhaps its port,
/// after any user.
fn hostname_from_authority(authority: &str) -> Result<String, String> {
    let host_and_port = authority
        .rfind('@')
        .map_or(authority, |at| &authority[at + 1..]);
    if let Some(rest) = host_and_port.strip_prefix('[') {
        if let Some((address, after)) = rest.split_once(']') {
            if !is_ipv6(address) {
                return Err(format!("Hostname {host_and_port} is not in valid format."));
            }
            return match after.strip_prefix(':') {
                Some(port) if !port.is_empty() => {
                    let port = port_from_text(port)?;
                    Ok(format!("[{address}]:{port}"))
                }
                _ => Ok(format!("[{address}]")),
            };
        }
    }
    if host_and_port.matches(':').count() > 1 {
        return hostname_from_text(host_and_port);
    }
    match host_and_port.split_once(':') {
        None => hostname_from_text(host_and_port),
        Some((host, "")) => hostname_from_text(host),
        Some((host, port)) => {
            let host = hostname_from_text(host)?;
            let port = port_from_text(port)?;
            Ok(format!("{host}:{port}"))
        }
    }
}

/// `MonitorDestinationUtil.toUrlWithBracketedIpv6Host`: a URL whose host is a
/// bare IPv6 address, with the brackets a URL needs around it.
fn to_url_with_bracketed_ipv6_host(value: &str) -> String {
    let trimmed = value.trim();
    let (scheme, rest) = match trimmed.find("://") {
        Some(at)
            if trimmed[..at]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
                && trimmed[..at]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) =>
        {
            (&trimmed[..at + 3], &trimmed[at + 3..])
        }
        _ => ("", trimmed),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, remainder) = rest.split_at(authority_end);
    let (user_info, host) = match authority.rfind('@') {
        Some(at) => authority.split_at(at + 1),
        None => ("", authority),
    };
    if !is_ipv6(host) || host.starts_with('[') {
        return trimmed.to_string();
    }
    format!("{scheme}{user_info}[{host}]{remainder}")
}

/// `MonitorDestinationUtil.parse`: what a monitor of `monitor_type` checks at
/// `value`, or why it cannot.
fn parse_destination(value: &str, monitor_type: &str) -> Result<Option<Destination>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Destination is required".to_string());
    }
    match monitor_type {
        "Ping" | "Port" => {
            let host = strip_brackets(value);
            if is_ip(host) {
                return Ok(Some(Destination::Ip(host.to_string())));
            }
            if host.ends_with(':') {
                return Err(format!("{value} is not a valid hostname or IP address."));
            }
            hostname_from_authority(host).map(|host| Some(Destination::Hostname(host)))
        }
        "Website" | "API" | "SSL Certificate" => {
            url_from_string(&to_url_with_bracketed_ipv6_host(value))
                .map(|url| Some(Destination::Url(url)))
        }
        _ => Ok(None),
    }
}

/// A DNS name, perhaps ending in the root's dot (`LOOKUP_NAME`).
fn is_lookup_name(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    let name = value.strip_suffix('.').unwrap_or(value);
    let is_edge = |c: char| c.is_ascii_alphanumeric() || c == '_';
    !name.is_empty()
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().next().is_some_and(is_edge)
                && label.chars().last().is_some_and(is_edge)
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

fn is_port(port: Option<i64>) -> bool {
    port.is_some_and(|port| (1..=65535).contains(&port))
}

/// `getToolImportMonitorProblem`: why a monitor cannot be built, or `None`
/// when it can.
pub fn monitor_problem(monitor: &ImportedMonitor) -> Option<MonitorProblem> {
    let Some(monitor_type) = monitor.monitor_type.as_deref() else {
        return Some(MonitorProblem::Type);
    };
    if !TOOL_IMPORT_MONITOR_TYPES.contains(&monitor_type) {
        return Some(MonitorProblem::Type);
    }
    if !NEEDS_DESTINATION.contains(&monitor_type) {
        return None;
    }
    let Some(destination) = monitor
        .destination
        .as_deref()
        .filter(|destination| !destination.trim().is_empty())
    else {
        return Some(MonitorProblem::Address);
    };
    if monitor_type == "DNS" {
        return (!is_lookup_name(destination)).then_some(MonitorProblem::Address);
    }
    if monitor_type == "Port" && !is_port(monitor.port) {
        return Some(MonitorProblem::Address);
    }
    match parse_destination(destination, monitor_type) {
        Ok(Some(Destination::Url(_))) => {
            // Probes check web addresses over http and https only.
            let lower = destination.trim().to_lowercase();
            (!lower.starts_with("http://") && !lower.starts_with("https://"))
                .then_some(MonitorProblem::Address)
        }
        Ok(Some(_)) => None,
        Ok(None) | Err(_) => Some(MonitorProblem::Address),
    }
}

/// `getToolImportMonitorMatchKey`: what a monitor checks, written one way for
/// every tool and for the project's own monitors: the URL as OneUptime writes
/// it, a host lowercased (with its port, for a Port monitor), a DNS name with
/// its record type. `None` for a monitor that checks no address.
pub fn monitor_match_key(
    monitor_type: Option<&str>,
    destination: Option<&str>,
    port: Option<i64>,
    dns_record_type: Option<&str>,
) -> Option<String> {
    let destination = destination.unwrap_or_default().trim();
    let monitor_type = monitor_type.filter(|monitor_type| !monitor_type.is_empty())?;
    if destination.is_empty() {
        return None;
    }
    Some(match monitor_type {
        "Website" | "API" | "SSL Certificate" => {
            url_from_string(&to_url_with_bracketed_ipv6_host(destination))
                .map_or_else(|_| destination.to_lowercase(), |url| url.to_lowercase())
        }
        "Port" => format!(
            "{}:{}",
            destination.to_lowercase(),
            port.map(|port| port.to_string()).unwrap_or_default()
        ),
        "DNS" => format!(
            "{} {}",
            destination
                .to_lowercase()
                .strip_suffix('.')
                .map_or_else(|| destination.to_lowercase(), ToString::to_string),
            dns_record_type
                .filter(|record| !record.is_empty())
                .unwrap_or("A")
        ),
        _ => destination.to_lowercase(),
    })
}

/// What a monitor of the project checks, as an imported check would say it
/// (`ToolImportProjectStateReader.getAddressKeyOf`): from the first step of
/// its stored steps.
pub fn address_key_of(monitor_type: &str, steps: Option<&Value>) -> Option<String> {
    let step = steps?
        .pointer("/value/monitorStepsInstanceArray/0/value")
        .or_else(|| steps?.pointer("/monitorStepsInstanceArray/0/value"))?;
    let text_of = |value: Option<&Value>| -> Option<String> {
        match value? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            Value::Object(object) => match object.get("value")? {
                Value::String(text) => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            },
            _ => None,
        }
    };
    if monitor_type == "DNS" {
        let dns = step.get("dnsMonitor");
        return monitor_match_key(
            Some(monitor_type),
            dns.and_then(|dns| dns.get("queryName"))
                .and_then(Value::as_str),
            None,
            dns.and_then(|dns| dns.get("recordType"))
                .and_then(Value::as_str),
        );
    }
    let port = text_of(step.get("monitorDestinationPort"))
        .and_then(|port| port.trim().parse::<f64>().ok())
        .filter(|port| port.is_finite())
        .map(|port| {
            #[allow(clippy::cast_possible_truncation)]
            let port = port as i64;
            port
        });
    monitor_match_key(
        Some(monitor_type),
        text_of(step.get("monitorDestination")).as_deref(),
        port,
        None,
    )
}

/// The project's statuses and severities a new monitor's criteria use
/// (`ToolImportMonitorDefaults`), picked as the Create Monitor form picks them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDefaults {
    /// The first operational status, by priority.
    pub online_monitor_status_id: String,
    /// The first offline status, by priority.
    pub offline_monitor_status_id: String,
    /// The most severe incident severity.
    pub incident_severity_id: String,
    /// The most severe alert severity.
    pub alert_severity_id: String,
    /// The project's "warning" alert severity, for expiry warnings.
    pub warning_alert_severity_id: Option<String>,
}

/// A monitor, ready to be created (`ToolImportBuiltMonitor`).
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltMonitor {
    /// Its type.
    pub monitor_type: String,
    /// Its steps, as `Monitor.monitorSteps` stores them; none for a Manual monitor.
    pub monitor_steps: Option<Value>,
    /// How often probes check it, for the types probes check.
    pub monitoring_interval: Option<&'static str>,
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn object_id(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

fn filter(check_on: &str, filter_type: &str, value: Option<Value>) -> Value {
    let mut filter = Map::new();
    filter.insert("checkOn".into(), json!(check_on));
    filter.insert("filterType".into(), json!(filter_type));
    if let Some(value) = value {
        filter.insert("value".into(), value);
    }
    Value::Object(filter)
}

fn instance(value: Value) -> Value {
    json!({ "_type": "MonitorCriteriaInstance", "value": value })
}

/// `onlineCriteria`: the monitor is online while every filter holds.
fn online_criteria(name: &str, description: &str, status_id: &str, filters: Vec<Value>) -> Value {
    instance(json!({
        "id": new_id(),
        "monitorStatusId": status_id,
        "filterCondition": "All",
        "filters": filters,
        "incidents": [],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": false,
        "name": name,
        "description": description,
    }))
}

/// `offlineCriteria`: the monitor is offline when any filter holds, and an
/// incident is opened (and closed again once it is back).
fn offline_criteria(
    title: &str,
    name: &str,
    description: &str,
    incident_description: &str,
    defaults: &MonitorDefaults,
    filters: Vec<Value>,
) -> Value {
    instance(json!({
        "id": new_id(),
        "monitorStatusId": defaults.offline_monitor_status_id,
        "filterCondition": "Any",
        "filters": filters,
        "incidents": [{
            "title": title,
            "description": incident_description,
            "incidentSeverityId": object_id(&defaults.incident_severity_id),
            "autoResolveIncident": true,
            "id": new_id(),
            "onCallPolicyIds": [],
        }],
        "alerts": [{
            "title": title,
            "description": incident_description,
            "alertSeverityId": object_id(&defaults.alert_severity_id),
            "autoResolveAlert": true,
            "id": new_id(),
            "onCallPolicyIds": [],
        }],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": true,
        "name": name,
        "description": description,
    }))
}

fn criteria(instances: Vec<Value>) -> Value {
    json!({
        "_type": "MonitorCriteria",
        "value": { "monitorCriteriaInstanceArray": instances },
    })
}

/// The Create Monitor form's criteria for a monitor of `monitor_type`
/// (`MonitorCriteria.getDefaultMonitorCriteria`), for the types an import
/// makes with them.
fn default_criteria(monitor_type: &str, name: &str, defaults: &MonitorDefaults) -> Vec<Value> {
    let online = &defaults.online_monitor_status_id;
    match monitor_type {
        "Website" | "API" => vec![
            offline_criteria(
                &format!("{name} is offline"),
                &format!("Check if {name} is offline"),
                &format!(
                    "This criteria checks if the {name} is offline or responds with an error status code"
                ),
                &format!("{name} is not responding, or is responding with an error status code."),
                defaults,
                vec![
                    filter("Is Online", "False", None),
                    filter("Response Status Code", "Greater Than Or Equal To", Some(json!(400))),
                    filter("Response Status Code", "Less Than", Some(json!(200))),
                ],
            ),
            online_criteria(
                &format!("Check if {name} is online"),
                &format!(
                    "This criteria checks if the {name} is online and responds with a 2xx or 3xx status code"
                ),
                online,
                vec![
                    filter("Is Online", "True", None),
                    filter("Response Status Code", "Greater Than Or Equal To", Some(json!(200))),
                    filter("Response Status Code", "Less Than", Some(json!(400))),
                ],
            ),
        ],
        "SSL Certificate" => vec![
            offline_criteria(
                &format!("{name} certificate is not valid"),
                &format!("Check if {name} certificate is not valid"),
                &format!(
                    "This criteria checks if the {name} SSL certificate is not valid or could not be checked"
                ),
                &format!("The SSL certificate of {name} is not valid, or could not be checked."),
                defaults,
                vec![filter("Is Not A Valid Certificate", "True", None)],
            ),
            instance(json!({
                "id": new_id(),
                "filterCondition": "All",
                "filters": [
                    filter("Is Valid Certificate", "True", None),
                    filter("Expires In Days", "Less Than Or Equal To", Some(json!(14))),
                ],
                "incidents": [],
                "alerts": [{
                    "title": format!("{name} certificate expires soon"),
                    "description": format!(
                        "The SSL certificate of {name} expires soon. Renew it before it expires, so visitors do not see a certificate error."
                    ),
                    "alertSeverityId": object_id(
                        defaults
                            .warning_alert_severity_id
                            .as_deref()
                            .unwrap_or(&defaults.alert_severity_id)
                    ),
                    "autoResolveAlert": true,
                    "id": new_id(),
                    "onCallPolicyIds": [],
                }],
                "createAlerts": true,
                "changeMonitorStatus": false,
                "createIncidents": false,
                "name": format!("Check if {name} certificate expires soon"),
                "description": format!(
                    "This criteria checks if the {name} SSL certificate is valid but expires in 14 days or less"
                ),
            })),
            online_criteria(
                &format!("Check if {name} certificate is valid"),
                &format!("This criteria checks if the {name} SSL certificate is valid"),
                online,
                vec![filter("Is Valid Certificate", "True", None)],
            ),
        ],
        "DNS" => vec![
            offline_criteria(
                &format!("{name} is offline"),
                &format!("Check if {name} is offline"),
                &format!("This criteria checks if the {name} DNS resolution is failing"),
                &format!("{name} DNS resolution is currently failing."),
                defaults,
                vec![filter("DNS Is Online", "False", None)],
            ),
            online_criteria(
                &format!("Check if {name} is online"),
                &format!("This criteria checks if the {name} DNS resolution is online"),
                online,
                vec![filter("DNS Is Online", "True", None)],
            ),
        ],
        // Ping and Port.
        _ => vec![
            offline_criteria(
                &format!("{name} is offline"),
                &format!("Check if {name} is offline"),
                &format!("This criteria checks if the {name} is offline"),
                &format!("{name} is currently offline."),
                defaults,
                vec![filter("Is Online", "False", None)],
            ),
            online_criteria(
                &format!("Check if {name} is online"),
                &format!("This criteria checks if the {name} is online"),
                online,
                vec![filter("Is Online", "True", None)],
            ),
        ],
    }
}

fn describe_range(range: &ImportedStatusCodeRange) -> String {
    if range.from == range.to {
        range.from.to_string()
    } else {
        format!("{} to {}", range.from, range.to)
    }
}

fn status_code_filters(range: &ImportedStatusCodeRange) -> Vec<Value> {
    vec![
        filter(
            "Response Status Code",
            "Greater Than Or Equal To",
            Some(json!(range.from)),
        ),
        filter(
            "Response Status Code",
            "Less Than",
            Some(json!(range.to + 1)),
        ),
    ]
}

/// `keywordFilters`: the keyword where it should be (online), and where it should not (offline).
fn keyword_filters(keyword: Option<&ImportedKeyword>) -> (Vec<Value>, Vec<Value>) {
    let Some(keyword) = keyword.filter(|keyword| !keyword.value.is_empty()) else {
        return (Vec::new(), Vec::new());
    };
    let (online, offline) = if keyword.is_present {
        ("Contains", "Not Contains")
    } else {
        ("Not Contains", "Contains")
    };
    (
        vec![filter("Response Body", online, Some(json!(keyword.value)))],
        vec![filter("Response Body", offline, Some(json!(keyword.value)))],
    )
}

/// `buildHttpCriteria`: a Website or API monitor is up when it answers, with a
/// status code that counts as up, and (with a keyword) the keyword where it
/// should be; down is everything else. `None` keeps the defaults.
fn http_criteria(monitor: &ImportedMonitor, defaults: &MonitorDefaults) -> Option<Vec<Value>> {
    let (keyword_online, keyword_offline) = keyword_filters(monitor.keyword.as_ref());
    let has_keyword = !keyword_online.is_empty();
    let ranges: Vec<ImportedStatusCodeRange> = monitor
        .accepted_status_codes
        .clone()
        .filter(|ranges| !ranges.is_empty())
        .unwrap_or_else(|| vec![DEFAULT_ACCEPTED_STATUS_CODES]);
    if is_default_status_code_ranges(Some(&ranges)) && !has_keyword {
        return None;
    }
    let name = &monitor.name;
    let keyword = monitor.keyword.as_ref();
    let keyword_words = match keyword {
        Some(keyword) if has_keyword && keyword.is_present => {
            format!(", and the page contains \"{}\"", keyword.value)
        }
        Some(keyword) if has_keyword => {
            format!(", and the page does not contain \"{}\"", keyword.value)
        }
        _ => String::new(),
    };
    let incident_description =
        format!("{name} is not responding, or is not responding the way it should.");
    if let [range] = ranges.as_slice() {
        let keyword_offline_words = match keyword {
            Some(keyword) if has_keyword && keyword.is_present => {
                format!(", or the page does not contain \"{}\"", keyword.value)
            }
            Some(keyword) if has_keyword => {
                format!(", or the page contains \"{}\"", keyword.value)
            }
            _ => String::new(),
        };
        let mut offline_filters = vec![
            filter("Is Online", "False", None),
            filter("Response Status Code", "Less Than", Some(json!(range.from))),
            filter(
                "Response Status Code",
                "Greater Than",
                Some(json!(range.to)),
            ),
        ];
        offline_filters.extend(keyword_offline);
        let mut online_filters = vec![filter("Is Online", "True", None)];
        online_filters.extend(status_code_filters(range));
        online_filters.extend(keyword_online);
        return Some(vec![
            offline_criteria(
                &format!("{name} is offline"),
                &format!("Check if {name} is offline"),
                &format!(
                    "{name} is offline when it does not answer, answers with a status code outside {}{keyword_offline_words}",
                    describe_range(range)
                ),
                &incident_description,
                defaults,
                offline_filters,
            ),
            online_criteria(
                &format!("Check if {name} is online"),
                &format!(
                    "{name} is online when it answers with a status code from {}{keyword_words}",
                    describe_range(range)
                ),
                &defaults.online_monitor_status_id,
                online_filters,
            ),
        ]);
    }
    let mut instances: Vec<Value> = ranges
        .iter()
        .map(|range| {
            let mut filters = vec![filter("Is Online", "True", None)];
            filters.extend(status_code_filters(range));
            filters.extend(keyword_online.iter().cloned());
            online_criteria(
                &format!("Check if {name} is online ({})", describe_range(range)),
                &format!(
                    "{name} is online when it answers with a status code from {}{keyword_words}",
                    describe_range(range)
                ),
                &defaults.online_monitor_status_id,
                filters,
            )
        })
        .collect();
    instances.push(offline_criteria(
        &format!("{name} is offline"),
        &format!("Check if {name} is offline"),
        &format!(
            "{name} is offline when it does not answer, or answers in a way the criteria above do not count as online"
        ),
        &incident_description,
        defaults,
        vec![
            filter("Is Online", "False", None),
            // Any answer at all: the lowest status code there is.
            filter(
                "Response Status Code",
                "Greater Than Or Equal To",
                Some(json!(LOWEST_STATUS_CODE)),
            ),
        ],
    ));
    Some(instances)
}

/// `buildHeartbeatCriteria`: a job pings the monitor's address, and the
/// monitor is down once no ping has come for the time the tool allowed.
fn heartbeat_criteria(monitor: &ImportedMonitor, defaults: &MonitorDefaults) -> Vec<Value> {
    let name = &monitor.name;
    let seconds = monitor
        .heartbeat_timeout_seconds
        .filter(|seconds| *seconds != 0.0)
        .or(monitor.interval_seconds.filter(|seconds| *seconds != 0.0))
        .unwrap_or(60.0 * 60.0);
    let minutes = to_heartbeat_minutes(seconds);
    vec![
        offline_criteria(
            &format!("{name} is offline"),
            &format!("Check if {name} is offline"),
            &format!("{name} is offline when no heartbeat has arrived for {minutes} minutes"),
            &format!("No heartbeat from {name} has arrived for {minutes} minutes."),
            defaults,
            vec![filter(
                "Incoming Request",
                "Not Recieved In Minutes",
                Some(json!(minutes)),
            )],
        ),
        online_criteria(
            &format!("Check if {name} is online"),
            &format!("{name} is online while a heartbeat arrives at least every {minutes} minutes"),
            &defaults.online_monitor_status_id,
            vec![filter(
                "Incoming Request",
                "Recieved In Minutes",
                Some(json!(minutes)),
            )],
        ),
    ]
}

/// `withCertificateWarningDays`: the "expires soon" warning as many days
/// ahead as the tool warned.
fn with_certificate_warning_days(monitor: &ImportedMonitor, instances: &mut [Value]) {
    let Some(days) = monitor
        .certificate_expiry_warning_days
        .filter(|days| days.is_finite() && *days > 0.0)
    else {
        return;
    };
    #[allow(clippy::cast_possible_truncation)]
    let days = days.round() as i64;
    for instance in instances.iter_mut() {
        let Some(value) = instance.get_mut("value").and_then(Value::as_object_mut) else {
            continue;
        };
        let mut warns = false;
        if let Some(filters) = value.get_mut("filters").and_then(Value::as_array_mut) {
            for filter in filters.iter_mut() {
                if filter.get("checkOn").and_then(Value::as_str) == Some("Expires In Days") {
                    if let Some(filter) = filter.as_object_mut() {
                        filter.insert("value".into(), json!(days));
                        warns = true;
                    }
                }
            }
        }
        if warns {
            value.insert(
                "description".into(),
                json!(format!(
                    "This criteria checks if the {} SSL certificate is valid but expires in {days} days or less",
                    monitor.name
                )),
            );
        }
    }
}

/// `buildToolImportMonitor`: the monitor, ready for its create - its type,
/// its step with its criteria, and how often probes check it. An error when
/// it cannot be built; [`monitor_problem`] says when beforehand.
pub fn build_monitor(
    monitor: &ImportedMonitor,
    defaults: &MonitorDefaults,
) -> Result<BuiltMonitor, String> {
    match monitor_problem(monitor) {
        Some(MonitorProblem::Type) => {
            return Err(format!(
                "OneUptime has no monitor for {} checks.",
                monitor.source_type
            ))
        }
        Some(MonitorProblem::Address) => {
            return Err(format!(
                "OneUptime cannot read the address {}.",
                monitor.destination.as_deref().unwrap_or_default()
            ))
        }
        None => {}
    }
    let monitor_type = monitor.monitor_type.clone().unwrap_or_default();
    if monitor_type == "Manual" {
        return Ok(BuiltMonitor {
            monitor_type,
            monitor_steps: None,
            monitoring_interval: None,
        });
    }
    let mut step = Map::new();
    step.insert("id".into(), json!(new_id()));
    // `applyDestination`.
    let destination = monitor.destination.as_deref().unwrap_or_default();
    if monitor_type == "DNS" {
        let query_name = destination.trim();
        step.insert(
            "dnsMonitor".into(),
            json!({
                "queryName": query_name.strip_suffix('.').unwrap_or(query_name),
                "recordType": monitor
                    .dns_record_type
                    .as_deref()
                    .filter(|record| !record.is_empty())
                    .unwrap_or("A"),
                "hostname": monitor.dns_server.clone().unwrap_or_default(),
                "port": 53,
                "timeout": 5000,
                "retries": 3,
            }),
        );
    } else if NEEDS_DESTINATION.contains(&monitor_type.as_str()) {
        let Some(parsed) = parse_destination(destination, &monitor_type)? else {
            return Err(format!("OneUptime cannot read the address {destination}."));
        };
        step.insert("monitorDestination".into(), parsed.to_json());
        if monitor_type == "Port" {
            if let Some(port) = monitor.port {
                step.insert(
                    "monitorDestinationPort".into(),
                    json!({ "_type": "Port", "value": port }),
                );
            }
        }
    }
    // `applyRequest`: a Website monitor sends GET, or HEAD when the tool did;
    // an API monitor whatever the tool sent, with its headers and body.
    let method = monitor
        .http_method
        .clone()
        .filter(|method| !method.is_empty())
        .unwrap_or_else(|| "GET".to_string());
    let request_type = if monitor_type == "Website" && method != "HEAD" {
        "GET".to_string()
    } else if monitor_type == "Website" || monitor_type == "API" {
        method
    } else {
        "GET".to_string()
    };
    step.insert("requestType".into(), json!(request_type));
    if monitor_type == "API" {
        if let Some(headers) = monitor
            .request_headers
            .as_ref()
            .filter(|headers| !headers.is_empty())
        {
            step.insert("requestHeaders".into(), json!(headers));
        }
        if let Some(body) = monitor
            .request_body
            .as_deref()
            .filter(|body| !body.is_empty())
        {
            step.insert("requestBody".into(), json!(body));
            // Text, byte for byte, as the tool sends it; JSON unsaid.
            if monitor.request_body_format.as_deref() == Some("text") {
                step.insert("requestBodyFormat".into(), json!("text"));
            } else if serde_json::from_str::<Value>(body).is_err() {
                // `MonitorStep.getValidationError`: a body no check could send. An
                // adapter reads a body that is not JSON as text, so this is a guard.
                return Err(REQUEST_BODY_NOT_JSON_MESSAGE.to_string());
            }
        }
    }
    if (monitor_type == "Website" || monitor_type == "API")
        && monitor.follow_redirects == Some(false)
    {
        step.insert("doNotFollowRedirects".into(), json!(true));
    }
    if let Some(timeout) = monitor
        .timeout_seconds
        .filter(|timeout| timeout.is_finite() && *timeout > 0.0)
    {
        #[allow(clippy::cast_possible_truncation)]
        let timeout_ms = (timeout.min(TOOL_IMPORT_MAX_TIMEOUT_SECONDS) * 1000.0).round() as i64;
        step.insert("requestTimeoutInMs".into(), json!(timeout_ms));
    }
    let instances = match monitor_type.as_str() {
        "Website" | "API" => http_criteria(monitor, defaults)
            .unwrap_or_else(|| default_criteria(&monitor_type, &monitor.name, defaults)),
        "Incoming Request" => heartbeat_criteria(monitor, defaults),
        "SSL Certificate" => {
            let mut instances = default_criteria(&monitor_type, &monitor.name, defaults);
            with_certificate_warning_days(monitor, &mut instances);
            instances
        }
        _ => default_criteria(&monitor_type, &monitor.name, defaults),
    };
    step.insert("monitorCriteria".into(), criteria(instances));
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            "defaultMonitorStatusId": defaults.online_monitor_status_id,
        },
    });
    Ok(BuiltMonitor {
        monitoring_interval: is_probed(&monitor_type)
            .then(|| to_monitoring_interval(monitor.interval_seconds).cron),
        monitor_type,
        monitor_steps: Some(steps),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> MonitorDefaults {
        MonitorDefaults {
            online_monitor_status_id: "11111111-1111-4111-8111-111111111111".into(),
            offline_monitor_status_id: "22222222-2222-4222-8222-222222222222".into(),
            incident_severity_id: "33333333-3333-4333-8333-333333333333".into(),
            alert_severity_id: "44444444-4444-4444-8444-444444444444".into(),
            warning_alert_severity_id: Some("55555555-5555-4555-8555-555555555555".into()),
        }
    }

    fn monitor(monitor_type: &str, destination: Option<&str>) -> ImportedMonitor {
        ImportedMonitor {
            source_id: "1".into(),
            name: "Home".into(),
            source_type: "http".into(),
            monitor_type: Some(monitor_type.into()),
            destination: destination.map(ToString::to_string),
            ..ImportedMonitor::default()
        }
    }

    #[test]
    fn the_interval_is_the_closest_one_oneuptime_offers() {
        assert_eq!(to_monitoring_interval(None).cron, "*/5 * * * *");
        assert_eq!(to_monitoring_interval(Some(30.0)).seconds, 60);
        assert_eq!(to_monitoring_interval(Some(600.0)).cron, "*/10 * * * *");
        // Between 1 and 2 minutes, equally close: the shorter.
        assert_eq!(to_monitoring_interval(Some(90.0)).seconds, 60);
        assert_eq!(to_monitoring_interval(Some(3600.0)).cron, "0 * * * *");
        assert_eq!(to_heartbeat_minutes(90.0), 2);
        assert_eq!(to_heartbeat_minutes(1.0), 1);
    }

    #[test]
    fn a_monitor_oneuptime_cannot_check_is_said_before_it_is_made() {
        assert_eq!(
            monitor_problem(&ImportedMonitor::default()),
            Some(MonitorProblem::Type)
        );
        assert_eq!(
            monitor_problem(&monitor("Website", Some("ftp://example.com"))),
            Some(MonitorProblem::Address)
        );
        assert_eq!(
            monitor_problem(&monitor("Ping", Some("https://example.com/path"))),
            Some(MonitorProblem::Address)
        );
        assert_eq!(
            monitor_problem(&monitor("Port", Some("db.example.com"))),
            Some(MonitorProblem::Address)
        );
        assert_eq!(
            monitor_problem(&monitor("DNS", Some("not a name"))),
            Some(MonitorProblem::Address)
        );
        assert_eq!(monitor_problem(&monitor("DNS", Some("example.com."))), None);
        assert_eq!(
            monitor_problem(&monitor("Website", Some("http://[::1]:8080/x"))),
            None
        );
        assert_eq!(monitor_problem(&monitor("Manual", None)), None);
        assert_eq!(monitor_problem(&monitor("Ping", Some("10.0.0.1"))), None);
    }

    #[test]
    fn the_same_check_has_the_same_key_wherever_it_was_made() {
        assert_eq!(
            monitor_match_key(Some("Website"), Some("https://Example.com"), None, None).as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            monitor_match_key(Some("Port"), Some("DB.example.com"), Some(5432), None).as_deref(),
            Some("db.example.com:5432")
        );
        assert_eq!(
            monitor_match_key(Some("DNS"), Some("Example.com."), None, None).as_deref(),
            Some("example.com A")
        );
        assert_eq!(
            monitor_match_key(Some("Incoming Request"), None, None, None),
            None
        );
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                "monitorDestination": { "_type": "Hostname", "value": "db.example.com" },
                "monitorDestinationPort": { "_type": "Port", "value": 5432 },
            }}]},
        });
        assert_eq!(
            address_key_of("Port", Some(&steps)).as_deref(),
            Some("db.example.com:5432")
        );
    }

    /// Every generated id, written `<id>`: they are new on every build.
    fn without_ids(value: Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .into_iter()
                    .map(|(key, value)| {
                        if key == "id" && value.is_string() {
                            (key, json!("<id>"))
                        } else {
                            (key, without_ids(value))
                        }
                    })
                    .collect(),
            ),
            Value::Array(values) => Value::Array(values.into_iter().map(without_ids).collect()),
            other => other,
        }
    }

    /// What Node's `buildToolImportMonitor` built for each monitor of the
    /// fixture, as `MonitorSteps.toDatabase` stores it - or the error it threw -
    /// is what is built here: the same steps, criteria, filters, incidents,
    /// alerts and interval, for every monitor type an import makes.
    #[test]
    fn every_monitor_is_built_as_node_built_it() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value =
            serde_json::from_str(include_str!("fixtures/node_monitor_builder.json"))?;
        let id_of = |key: &str| -> Result<String, String> {
            fixture["defaults"][key]
                .as_str()
                .map(ToString::to_string)
                .ok_or_else(|| key.to_string())
        };
        let defaults = MonitorDefaults {
            online_monitor_status_id: id_of("onlineMonitorStatusId")?,
            offline_monitor_status_id: id_of("offlineMonitorStatusId")?,
            incident_severity_id: id_of("defaultIncidentSeverityId")?,
            alert_severity_id: id_of("defaultAlertSeverityId")?,
            warning_alert_severity_id: Some(id_of("warningAlertSeverityId")?),
        };
        let cases = fixture["cases"].as_object().ok_or("cases")?;
        assert!(cases.len() >= 30);
        for (name, case) in cases {
            let monitor: ImportedMonitor = serde_json::from_value(case.clone())?;
            let built = match build_monitor(&monitor, &defaults) {
                Ok(built) => json!({
                    "monitorType": built.monitor_type,
                    "monitoringInterval": built.monitoring_interval,
                    "monitorSteps": built.monitor_steps.map(without_ids),
                }),
                Err(error) => json!({ "error": error }),
            };
            assert_eq!(built, fixture["built"][name], "{name}");
        }
        Ok(())
    }

    #[test]
    fn a_certificate_warning_without_a_warning_severity_uses_the_alert_severity(
    ) -> Result<(), String> {
        let mut defaults = defaults();
        defaults.warning_alert_severity_id = None;
        let built = build_monitor(
            &monitor("SSL Certificate", Some("https://example.com")),
            &defaults,
        )?;
        let warning = built
            .monitor_steps
            .as_ref()
            .and_then(|steps| {
                steps.pointer(
                    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/1/value",
                )
            })
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(
            warning["alerts"][0]["alertSeverityId"],
            object_id(&defaults.alert_severity_id)
        );
        Ok(())
    }

    #[test]
    fn a_link_local_address_with_its_zone_is_an_address() {
        assert!(is_ip("fe80::1%eth0"));
        assert!(is_ip("10.0.0.1"));
        assert!(!is_ip("010.0.0.1"));
        assert!(!is_ip("fe80::1%"));
        assert_eq!(
            monitor_problem(&monitor("Ping", Some("[fe80::1%eth0]"))),
            None
        );

        // hostname_from_authority + bracketed IPv6 + port + user@authority + error paths
        assert_eq!(
            hostname_from_authority("user@api.example.com:8443"),
            Ok("api.example.com:8443".to_string())
        );
        assert_eq!(
            hostname_from_authority("api.example.com:"),
            Ok("api.example.com".to_string())
        );
        assert_eq!(
            hostname_from_authority("[2001:db8::1]:443"),
            Ok("[2001:db8::1]:443".to_string())
        );
        assert_eq!(
            hostname_from_authority("[2001:db8::1]"),
            Ok("[2001:db8::1]".to_string())
        );
        assert!(hostname_from_authority("[not-ipv6]").is_err());
        assert!(hostname_from_authority("2001:db8::1").is_ok());

        // to_url_with_bracketed_ipv6_host + parse_destination + is_lookup_name
        assert_eq!(
            to_url_with_bracketed_ipv6_host("https://user@2001:db8::1/health"),
            "https://user@[2001:db8::1]/health"
        );
        assert!(parse_destination("  ", "Ping").is_err());
        assert!(parse_destination("example.com:", "Ping").is_err());
        assert!(parse_destination("https://example.com", "Manual").is_ok());
        assert!(is_lookup_name("_dmarc.example.com."));
        assert!(!is_lookup_name(""));
        assert!(!is_lookup_name("-bad.example.com"));

        // address_key_of across DNS, Port (object + number), Website (both pointer roots), and None
        assert_eq!(
            address_key_of(
                "DNS",
                Some(&json!({
                    "value": {
                        "monitorStepsInstanceArray": [{
                            "value": {
                                "dnsMonitor": { "queryName": "API.Example.Com.", "recordType": "AAAA" }
                            }
                        }]
                    }
                }))
            ),
            Some("api.example.com AAAA".to_string())
        );
        assert_eq!(
            address_key_of(
                "Port",
                Some(&json!({
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "monitorDestination": { "value": "DB.Internal" },
                            "monitorDestinationPort": { "value": 5432 }
                        }
                    }]
                }))
            ),
            Some("db.internal:5432".to_string())
        );
        assert_eq!(
            address_key_of(
                "Website",
                Some(&json!({
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "monitorDestination": "https://Example.COM/status",
                            "monitorDestinationPort": 443
                        }
                    }]
                }))
            ),
            Some("https://example.com/status".to_string())
        );
        assert_eq!(address_key_of("Website", None), None);
    }
}
