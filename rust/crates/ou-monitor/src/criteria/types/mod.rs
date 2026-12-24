//! Criteria evaluators for all remaining monitor types beyond HTTP/Port/SSL/IncomingRequest:
//!
//! - **Probed types**: `Synthetic Monitor`, `Custom JavaScript Code`, `DNS`, `DNSSEC`,
//!   `NTP`, `Domain`, `SQL Query`, `Database`, `External Status Page`.
//! - **Operational types**: `Server`, `Incoming Email`, `Network Device`, `Probe Status`.
//! - **Telemetry & Infrastructure types**: `Logs`, `Traces`, `Exceptions`, `Profiles`,
//!   `Security Events`, `AI / LLM`, and metric-backed types (`Metrics`, `Kubernetes`,
//!   `Docker`, `Host`, `Podman`, `Docker Swarm`, `Proxmox`, `OpenStack`, `VMware`,
//!   `XCP-ng`, `Ceph`, `Storage Array`, `IoT Device`).

use crate::criteria::{
    convert_to_number, filter_type, heartbeat_minutes, js_number, judged_on_the_check,
    minutes_between, JudgedMonitor, NotJudged,
};
use crate::infra_scoping::aggregation_bucket_seconds;
use crate::json::truthy;
use crate::metric_eval::{
    convert_metric_unit, evaluate_metric_forecast, metric_window_shortfall, EverySeriesTimes,
    MetricForecastInput, MetricSeriesArrival, MetricWindowCoverageInput, WindowShortfall,
};
use crate::server_process_watch::{
    find_process, normalize as normalize_process_value, reported_processes, ProcessFilterKind,
    ProcessPresence,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
pub use ou_monitor_text::monitor_types::{
    is_metric_backed_monitor_type, METRIC_BACKED_MONITOR_TYPES,
};
use serde_json::{Map, Value};

/// Monitor type constants matching Node's `MonitorType` enum values verbatim.
pub mod monitor_type {
    pub const API: &str = "API";
    pub const SYNTHETIC_MONITOR: &str = "Synthetic Monitor";
    pub const CUSTOM_JS_CODE: &str = "Custom JavaScript Code";
    pub const DNS: &str = "DNS";
    pub const DNSSEC: &str = "DNSSEC";
    pub const NTP: &str = "NTP";
    pub const DOMAIN: &str = "Domain";
    pub const SQL_QUERY: &str = "SQL Query";
    pub const DATABASE: &str = "Database";
    pub const EXTERNAL_STATUS_PAGE: &str = "External Status Page";
    pub const SERVER: &str = "Server";
    pub const INCOMING_EMAIL: &str = "Incoming Email";
    pub const NETWORK_DEVICE: &str = "Network Device";
    pub const PROBE_STATUS: &str = "Probe Status";
    pub const LOGS: &str = "Logs";
    pub const METRICS: &str = "Metrics";
    pub const TRACES: &str = "Traces";
    pub const EXCEPTIONS: &str = "Exceptions";
    pub const PROFILES: &str = "Profiles";
    pub const SECURITY_EVENTS: &str = "Security Events";
    pub const LLM: &str = "AI / LLM";
    pub const KUBERNETES: &str = "Kubernetes";
    pub const DOCKER: &str = "Docker";
    pub const HOST: &str = "Host";
    pub const PODMAN: &str = "Podman";
    pub const DOCKER_SWARM: &str = "Docker Swarm";
    pub const PROXMOX: &str = "Proxmox";
    pub const OPENSTACK: &str = "OpenStack";
    pub const VMWARE: &str = "VMware";
    pub const XCP_NG: &str = "XCP-ng";
    pub const CEPH: &str = "Ceph";
    pub const STORAGE_ARRAY: &str = "Storage Array";
    pub const IOT_DEVICE: &str = "IoT Device";
}

/// All 19 telemetry & infrastructure monitor types evaluated on schedule against ClickHouse.
pub const TELEMETRY_MONITOR_TYPES: [&str; 19] = [
    monitor_type::LOGS,
    monitor_type::TRACES,
    monitor_type::EXCEPTIONS,
    monitor_type::PROFILES,
    monitor_type::SECURITY_EVENTS,
    monitor_type::LLM,
    monitor_type::METRICS,
    monitor_type::KUBERNETES,
    monitor_type::DOCKER,
    monitor_type::HOST,
    monitor_type::PODMAN,
    monitor_type::DOCKER_SWARM,
    monitor_type::PROXMOX,
    monitor_type::OPENSTACK,
    monitor_type::VMWARE,
    monitor_type::XCP_NG,
    monitor_type::CEPH,
    monitor_type::STORAGE_ARRAY,
    monitor_type::IOT_DEVICE,
];

/// Infrastructure monitor types whose empty telemetry windows represent agent/collector
/// silence rather than recovery (`MonitorTypeHelper.isInfrastructureMonitor`).
pub const INFRASTRUCTURE_MONITOR_TYPES: [&str; 12] = [
    monitor_type::KUBERNETES,
    monitor_type::DOCKER,
    monitor_type::HOST,
    monitor_type::PODMAN,
    monitor_type::DOCKER_SWARM,
    monitor_type::PROXMOX,
    monitor_type::OPENSTACK,
    monitor_type::VMWARE,
    monitor_type::XCP_NG,
    monitor_type::CEPH,
    monitor_type::STORAGE_ARRAY,
    monitor_type::IOT_DEVICE,
];

/// Returns `true` if `mt` is an infrastructure monitor type.
pub fn is_infrastructure_monitor_type(mt: &str) -> bool {
    INFRASTRUCTURE_MONITOR_TYPES.contains(&mt)
}

/// Returns `true` if `mt` is evaluated by `TelemetryMonitorEvaluator` against ClickHouse.
pub fn is_telemetry_monitor_type(mt: &str) -> bool {
    TELEMETRY_MONITOR_TYPES.contains(&mt)
}

/// Additional `FilterType` constants beyond those in `criteria::filter_type`.
pub mod extra_filter_type {
    pub const STARTS_WITH: &str = "Starts With";
    pub const ENDS_WITH: &str = "Ends With";
    pub const IS_EMPTY: &str = "Is Empty";
    pub const IS_NOT_EMPTY: &str = "Is Not Empty";
    pub const IS_EXECUTING: &str = "Is Executing";
    pub const IS_NOT_EXECUTING: &str = "Is Not Executing";
    pub const ANOMALOUSLY_HIGH: &str = "Anomalously High";
    pub const ANOMALOUSLY_LOW: &str = "Anomalously Low";
    pub const ANOMALOUS: &str = "Anomalous";
    pub const FORECAST_ABOVE: &str = "Forecast Above";
    pub const FORECAST_BELOW: &str = "Forecast Below";
}

/// Additional `CheckOn` constants for all remaining monitor types.
pub mod extra_check_on {
    // Custom code & Synthetic
    pub const RESULT_VALUE: &str = "Result Value";
    pub const ERROR: &str = "Error";
    pub const EXECUTION_TIME: &str = "Execution Time (in ms)";
    pub const SCREEN_SIZE_TYPE: &str = "Screen Size";
    pub const BROWSER_TYPE: &str = "Browser Type";

    // DNS
    pub const DNS_RESPONSE_TIME: &str = "DNS Response Time (in ms)";
    pub const DNS_IS_ONLINE: &str = "DNS Is Online";
    pub const DNS_RECORD_VALUE: &str = "DNS Record Value";
    pub const DNSSEC_IS_VALID: &str = "DNSSEC Is Valid";
    pub const DNS_RECORD_EXISTS: &str = "DNS Record Exists";

    // DNSSEC
    pub const DNSSEC_CHAIN_VALID: &str = "DNSSEC Chain Is Valid";
    pub const DNSSEC_DNSKEY_EXISTS: &str = "DNSSEC DNSKEY Record Exists";
    pub const DNSSEC_DS_EXISTS: &str = "DNSSEC DS Record Exists At Parent";
    pub const DNSSEC_SIGNATURE_EXPIRES_IN_DAYS: &str = "DNSSEC Signature Expires In Days";
    pub const DNSSEC_RESOLVER_CONSENSUS: &str = "DNSSEC Resolver Consensus (AD Flag)";
    pub const DNSSEC_NAMESERVER_CONSISTENT: &str = "DNSSEC Nameservers Are Consistent";

    // NTP
    pub const NTP_IS_ONLINE: &str = "NTP Is Online";
    pub const NTP_IS_SYNCHRONIZED: &str = "NTP Is Synchronized";
    pub const NTP_STRATUM: &str = "NTP Stratum";
    pub const NTP_CLOCK_OFFSET: &str = "NTP Clock Offset (in ms)";
    pub const NTP_RESPONSE_TIME: &str = "NTP Response Time (in ms)";
    pub const NTP_ROOT_DISPERSION: &str = "NTP Root Dispersion (in ms)";

    // Domain
    pub const DOMAIN_EXPIRES_DAYS_IN: &str = "Domain Expires In Days";
    pub const DOMAIN_REGISTRAR: &str = "Domain Registrar";
    pub const DOMAIN_NAME_SERVER: &str = "Domain Name Server";
    pub const DOMAIN_STATUS_CODE: &str = "Domain Status Code";
    pub const DOMAIN_IS_EXPIRED: &str = "Domain Is Expired";

    // SQL Query
    pub const SQL_IS_ONLINE: &str = "SQL Is Online";
    pub const SQL_QUERY_ROW_COUNT: &str = "SQL Query Row Count";
    pub const SQL_QUERY_SCALAR_VALUE: &str = "SQL Query Scalar Value";
    pub const SQL_QUERY_EXECUTION_TIME: &str = "SQL Query Execution Time (in ms)";
    pub const SQL_QUERY_ERROR: &str = "SQL Query Error";

    // Database
    pub const DATABASE_IS_ONLINE: &str = "Database Is Online";
    pub const DATABASE_METRIC: &str = "Database Metric";
    pub const DATABASE_COLLECTION_ERROR: &str = "Database Collection Error";

    // External Status Page
    pub const EXT_STATUS_IS_ONLINE: &str = "External Status Page Is Online";
    pub const EXT_STATUS_OVERALL: &str = "External Status Page Overall Status";
    pub const EXT_STATUS_COMPONENT: &str = "External Status Page Component Status";
    pub const EXT_STATUS_ACTIVE_INCIDENTS: &str = "External Status Page Active Incidents";
    pub const EXT_STATUS_RESPONSE_TIME: &str = "External Status Page Response Time (in ms)";

    // Server
    pub const CPU_USAGE_PERCENT: &str = "CPU Usage (in %)";
    pub const CPU_IO_WAIT_PERCENT: &str = "CPU IO Wait (in %)";
    pub const MEMORY_USAGE_PERCENT: &str = "Memory Usage (in %)";
    pub const SWAP_USAGE_PERCENT: &str = "Swap Usage (in %)";
    pub const DISK_USAGE_PERCENT: &str = "Disk Usage (in %)";
    pub const LOAD_AVERAGE_1M: &str = "Load Average (1 minute)";
    pub const LOAD_AVERAGE_5M: &str = "Load Average (5 minute)";
    pub const LOAD_AVERAGE_15M: &str = "Load Average (15 minute)";
    pub const SERVER_PROCESS_NAME: &str = "Server Process Name";
    pub const SERVER_PROCESS_COMMAND: &str = "Server Process Command";
    pub const SERVER_PROCESS_PID: &str = "Server Process PID";

    // Incoming Email
    pub const EMAIL_SUBJECT: &str = "Email Subject";
    pub const EMAIL_FROM: &str = "Email From Address";
    pub const EMAIL_BODY: &str = "Email Body";
    pub const EMAIL_TO: &str = "Email To Address";
    pub const EMAIL_RECEIVED_AT: &str = "Email Received";

    // Network Device (SNMP / ICMP)
    pub const SNMP_IS_ONLINE: &str = "SNMP Device Is Online";
    pub const SNMP_RESPONSE_TIME: &str = "SNMP Response Time (in ms)";
    pub const SNMP_OID_VALUE: &str = "SNMP OID Value";
    pub const SNMP_OID_EXISTS: &str = "SNMP OID Exists";
    pub const SNMP_OID_RATE: &str = "SNMP OID Rate (per second)";
    pub const SNMP_WALK_SUCCEEDING: &str = "SNMP Walk Is Succeeding";
    pub const SNMP_INTERFACE_IS_DOWN: &str = "SNMP Interface Is Down";
    pub const SNMP_INTERFACE_UTILIZATION: &str = "SNMP Interface Utilization (in %)";
    pub const SNMP_INTERFACE_ERRORS: &str = "SNMP Interface Errors (per second)";
    pub const SNMP_TRAP_RECEIVED: &str = "SNMP Trap Received (Trap OID)";
    pub const SNMP_TRAP_VARBIND: &str = "SNMP Trap Varbind Value";
    pub const SNMP_TABLE_VALUE: &str = "SNMP Table Value";
    pub const SNMP_TABLE_ROW_COUNT: &str = "SNMP Table Row Count";
    pub const SNMP_TABLE_ROW_UNHEALTHY: &str = "SNMP Table Row Is Unhealthy";
    pub const SNMP_FIBRE_CHANNEL_COUNTER: &str = "SNMP Fibre Channel Counter (per second)";
    pub const SNMP_TRANSCEIVER_NOT_DETECTED: &str = "SNMP Transceiver Not Detected";
    pub const SNMP_TRANSCEIVER_ALARM: &str = "SNMP Transceiver Past Alarm Threshold";
    pub const SNMP_TRANSCEIVER_WARNING: &str = "SNMP Transceiver Past Warning Threshold";
    pub const SNMP_TRANSCEIVER_READING: &str = "SNMP Transceiver Reading";
    pub const SNMP_TRANSCEIVER_RX_DROP: &str = "SNMP Transceiver RX Power Drop (in dB)";
    pub const ICMP_IS_REACHABLE: &str = "Device Is Reachable (ICMP)";
    pub const ICMP_RESPONSE_TIME: &str = "ICMP Response Time (in ms)";
    pub const ICMP_PACKET_LOSS: &str = "ICMP Packet Loss (in %)";

    // Probe Status
    pub const CONNECTED_PROBES: &str = "Connected Probes";
    pub const DISCONNECTED_PROBES: &str = "Disconnected Probes";
    pub const PROBES_BEHIND: &str = "Probes Behind";

    // Telemetry
    pub const LOG_COUNT: &str = "Log Count";
    pub const SPAN_COUNT: &str = "Span Count";
    pub const SECURITY_EVENT_COUNT: &str = "Security Event Count";
    pub const EXCEPTION_COUNT: &str = "Exception Count";
    pub const NEW_EXCEPTION_COUNT: &str = "New Exceptions";
    pub const REGRESSED_EXCEPTION_COUNT: &str = "Regressed Exceptions";
    pub const EXCEPTION_INCREASE_PERCENT: &str = "Exception Increase (in %)";
    pub const SESSIONS_WITH_EXCEPTIONS_PERCENT: &str = "Sessions With Exceptions (in %)";
    pub const SESSION_COUNT: &str = "Sessions";
    pub const INSTALLS_WITH_EXCEPTIONS_PERCENT: &str = "Installs With Exceptions (in %)";
    pub const INSTALL_COUNT: &str = "Installs";
    pub const PROFILE_COUNT: &str = "Profile Count";
    pub const PROFILE_FUNCTION_SHARE: &str = "Function Share (in %)";
    pub const LLM_BAD_ANSWER_PERCENT: &str = "Bad AI Answers (in %)";
    pub const LLM_BAD_ANSWER_COUNT: &str = "Bad AI Answers";
    pub const LLM_ANSWER_COUNT: &str = "AI Answers";
    pub const METRIC_VALUE: &str = "Metric Value";
}

/// Dispatches filter evaluation for all extended monitor types. Returns `Ok(Some(finding))`
/// when met, `Ok(None)` when not met, or `Err(NotJudged)` for unsupported types (e.g. `Manual`).
pub fn judge_extended_filter(
    monitor: JudgedMonitor<'_>,
    response: &Value,
    filter: &Map<String, Value>,
) -> Result<Option<String>, NotJudged> {
    judge_extended_filter_with_in_effect(monitor, response, filter, false)
}

/// Same as [`judge_extended_filter`] while propagating whether the enclosing criteria is
/// already in effect for the evaluated monitor/series (used by `MetricWindowCoverage` to
/// hold already-firing incidents across brief metric gaps).
pub(crate) fn judge_extended_filter_with_in_effect(
    monitor: JudgedMonitor<'_>,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Result<Option<String>, NotJudged> {
    judged_on_the_check(filter)?;

    match monitor.monitor_type {
        monitor_type::CUSTOM_JS_CODE => Ok(judge_custom_code_filter(response, filter)),
        monitor_type::SYNTHETIC_MONITOR => Ok(judge_synthetic_filter(response, filter)),
        monitor_type::DNS => Ok(judge_dns_filter(response, filter)),
        monitor_type::DNSSEC => Ok(judge_dnssec_filter(response, filter)),
        monitor_type::NTP => Ok(judge_ntp_filter(response, filter)),
        monitor_type::DOMAIN => Ok(judge_domain_filter(response, filter, monitor.now)),
        monitor_type::SQL_QUERY => Ok(judge_sql_filter(response, filter)),
        monitor_type::DATABASE => Ok(judge_database_filter(response, filter)),
        monitor_type::EXTERNAL_STATUS_PAGE => {
            Ok(judge_external_status_page_filter(response, filter))
        }
        monitor_type::SERVER => Ok(judge_server_filter(response, filter, monitor.now)),
        monitor_type::INCOMING_EMAIL => {
            Ok(judge_incoming_email_filter(response, filter, monitor.now))
        }
        monitor_type::NETWORK_DEVICE => Ok(judge_network_device_filter(response, filter)),
        monitor_type::PROBE_STATUS => Ok(judge_probe_status_filter(response, filter)),
        monitor_type::LOGS => Ok(judge_log_filter(response, filter)),
        monitor_type::TRACES => Ok(judge_trace_filter(response, filter)),
        monitor_type::EXCEPTIONS => Ok(judge_exception_filter(response, filter)),
        monitor_type::PROFILES => Ok(judge_profile_filter(response, filter)),
        monitor_type::SECURITY_EVENTS => Ok(judge_security_events_filter(response, filter)),
        monitor_type::LLM => Ok(judge_llm_filter(response, filter)),
        mt if is_metric_backed_monitor_type(mt) => Ok(judge_metric_filter(
            mt,
            response,
            filter,
            criteria_already_in_effect,
        )),
        other => Err(NotJudged(format!(
            "checks of {other} monitors are judged by criteria not ported yet"
        ))),
    }
}

// ============================================================================
// Common comparison helpers
// ============================================================================

fn text_of<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn val_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map(js_number).unwrap_or_else(|| n.to_string()),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn parse_float(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .or_else(|| convert_to_number(Some(&Value::String(s.clone()))))
            }
        }
        _ => None,
    }
}

fn format_num(value: f64) -> String {
    if value.fract() == 0.0 {
        return js_number(value);
    }
    format!("{value:.2}")
        .parse::<f64>()
        .map(js_number)
        .unwrap_or_default()
}

fn cmp_num(label: &str, value: Option<f64>, threshold: Option<f64>, ft: &str) -> Option<String> {
    let value = value.filter(|v| v.is_finite())?;
    let threshold = threshold.filter(|v| v.is_finite())?;
    let (met, phrase) = match ft {
        filter_type::GREATER_THAN => (value > threshold, "above the"),
        filter_type::GREATER_THAN_OR_EQUAL_TO => (value >= threshold, "at or above the"),
        filter_type::LESS_THAN => (value < threshold, "below the"),
        filter_type::LESS_THAN_OR_EQUAL_TO => (value <= threshold, "at or below the"),
        filter_type::EQUAL_TO => ((value - threshold).abs() < f64::EPSILON, "equal to the"),
        filter_type::NOT_EQUAL_TO => (
            (value - threshold).abs() >= f64::EPSILON,
            "different from the",
        ),
        _ => return None,
    };
    met.then(|| {
        format!(
            "{label} was {}, {phrase} {} threshold.",
            format_num(value),
            format_num(threshold)
        )
    })
}

fn cmp_bool(label: &str, value: Option<bool>, ft: &str) -> Option<String> {
    let value = value?;
    let wanted = match ft {
        filter_type::TRUE => true,
        filter_type::FALSE => false,
        _ => return None,
    };
    (value == wanted).then(|| format!("{label} is {wanted}."))
}

fn cmp_empty(label: &str, value: Option<&str>, ft: &str) -> Option<String> {
    let is_empty = value.is_none_or(|s| s.trim().is_empty());
    match ft {
        extra_filter_type::IS_EMPTY if is_empty => Some(format!("{label} is empty.")),
        extra_filter_type::IS_NOT_EMPTY if !is_empty => Some(format!("{label} is not empty.")),
        _ => None,
    }
}

fn cmp_str(label: &str, actual: &str, threshold: Option<&Value>, ft: &str) -> Option<String> {
    if let Some(empty_res) = cmp_empty(label, Some(actual), ft) {
        return Some(empty_res);
    }
    let expected = threshold.map(val_to_string).unwrap_or_default();
    if expected.is_empty() && matches!(ft, filter_type::CONTAINS | filter_type::NOT_CONTAINS) {
        return None;
    }
    let a_low = actual.to_ascii_lowercase();
    let e_low = expected.to_ascii_lowercase();
    match ft {
        filter_type::EQUAL_TO if a_low == e_low => Some(format!("{label} is equal to {expected}.")),
        filter_type::NOT_EQUAL_TO if a_low != e_low => {
            Some(format!("{label} is not equal to {expected}."))
        }
        filter_type::CONTAINS if a_low.contains(&e_low) => {
            Some(format!("{label} contains {expected}."))
        }
        filter_type::NOT_CONTAINS if !a_low.contains(&e_low) => {
            Some(format!("{label} does not contain {expected}."))
        }
        extra_filter_type::STARTS_WITH if a_low.starts_with(&e_low) => {
            Some(format!("{label} starts with {expected}."))
        }
        extra_filter_type::ENDS_WITH if a_low.ends_with(&e_low) => {
            Some(format!("{label} ends with {expected}."))
        }
        _ => None,
    }
}

fn date_at(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    let text = value.get("value").unwrap_or(value).as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(text) {
        return Some(dt.with_timezone(&Utc));
    }
    let clean = text
        .strip_suffix(" UTC")
        .or_else(|| text.strip_suffix(" GMT"))
        .or_else(|| text.strip_suffix('Z'))
        .unwrap_or(text)
        .trim();
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%d-%b-%Y %H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(clean, fmt) {
            return Some(ndt.and_utc());
        }
    }
    for fmt in ["%Y-%m-%d", "%d-%b-%Y", "%Y.%m.%d", "%Y/%m/%d"] {
        if let Ok(nd) = NaiveDate::parse_from_str(clean, fmt) {
            if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                return Some(ndt.and_utc());
            }
        }
    }
    None
}

/// Resolves a dotted/bracketed path (`"status"`, `"data.items[0].value"`, `"matrix[1][2]"`)
/// inside a Custom JS / Synthetic monitor result (`CustomCodeMonitorCriteria.resolveValueAtPath`).
fn resolve_result_value_path<'a>(val: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = val;
    for piece in path.split('.') {
        if piece.is_empty() {
            return None;
        }
        let (key, mut brackets) = match piece.find('[') {
            Some(idx) => (&piece[..idx], &piece[idx..]),
            None => (piece, ""),
        };
        if key.contains(']') {
            return None;
        }
        if !key.is_empty() {
            current = current.as_object()?.get(key)?;
        }
        while !brackets.is_empty() {
            let rest = brackets.strip_prefix('[')?;
            let end = rest.find(']')?;
            let index_str = &rest[..end];
            if index_str.is_empty() || !index_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let index: usize = index_str.parse().ok()?;
            current = current.as_array()?.get(index)?;
            brackets = &rest[end + 1..];
        }
    }
    Some(current)
}

fn with_result_path_context(message: String, path: Option<&str>) -> String {
    match path {
        Some(p) => format!("Result value at \"{p}\": {message}"),
        None => message,
    }
}

// ============================================================================
// 1. Custom JavaScript Code & Synthetic Monitor
// ============================================================================

fn judge_single_custom_code(
    resp: &Value,
    outer: Option<&Value>,
    filter: &Map<String, Value>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    match check_on {
        "Is Online" => cmp_bool(
            check_on,
            resp.get("isOnline")
                .and_then(Value::as_bool)
                .or_else(|| {
                    outer
                        .and_then(|o| o.get("isOnline"))
                        .and_then(Value::as_bool)
                })
                .or_else(|| Some(resp.get("scriptError").is_none_or(Value::is_null))),
            ft,
        ),
        "Is Request Timeout" => cmp_bool(
            check_on,
            resp.get("isTimeout").and_then(Value::as_bool).or_else(|| {
                outer
                    .and_then(|o| o.get("isTimeout"))
                    .and_then(Value::as_bool)
            }),
            ft,
        ),
        extra_check_on::EXECUTION_TIME => cmp_num(
            check_on,
            resp.get("executionTimeInMS")
                .or_else(|| resp.get("executionTimeInMs"))
                .and_then(Value::as_f64)
                .or(Some(0.0)),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::ERROR => {
            let err_str = resp.get("scriptError").and_then(Value::as_str);
            cmp_empty(check_on, err_str, ft)
                .or_else(|| err_str.and_then(|s| cmp_str(check_on, s, threshold, ft)))
        }
        extra_check_on::RESULT_VALUE => {
            let result_val = resp.get("result");
            let path = filter
                .get("customCodeMonitorOptions")
                .and_then(|o| o.get("resultValuePath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let target = match (result_val, path) {
                (Some(v), Some(p)) => resolve_result_value_path(v, p),
                (None, Some(_)) => None,
                (v, None) => v,
            };
            let target_str = target.filter(|v| !v.is_null()).map(val_to_string);
            if let Some(res) = cmp_empty(check_on, target_str.as_deref(), ft) {
                return Some(with_result_path_context(res, path));
            }
            if let Some(Value::Bool(b)) = target {
                if let Some(res) = cmp_bool(check_on, Some(*b), ft) {
                    return Some(with_result_path_context(res, path));
                }
            }
            if let (Some(num_val), Some(num_thresh)) = (parse_float(target), parse_float(threshold))
            {
                if let Some(res) = cmp_num(check_on, Some(num_val), Some(num_thresh), ft) {
                    return Some(with_result_path_context(res, path));
                }
            }
            target_str
                .and_then(|s| cmp_str(check_on, &s, threshold, ft))
                .map(|res| with_result_path_context(res, path))
        }
        _ => None,
    }
}

fn judge_custom_code_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    if let Some(inner) = response
        .get("customCodeMonitorResponse")
        .filter(|v| v.is_object())
    {
        return judge_single_custom_code(inner, Some(response), filter);
    }

    // Without a `customCodeMonitorResponse` object (e.g., probe failed before running the script),
    // never fall back to evaluating script fields (`Error`, `Execution Time`, `Result Value`)
    // against the outer `ProbeMonitorResponse` (`MonitorCriteriaEvaluator.ts:3140-3151`).
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    match check_on {
        "Is Online" => cmp_bool(
            check_on,
            response.get("isOnline").and_then(Value::as_bool),
            ft,
        ),
        "Is Request Timeout" => cmp_bool(
            check_on,
            response.get("isTimeout").and_then(Value::as_bool),
            ft,
        ),
        _ => None,
    }
}

fn judge_synthetic_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    if matches!(check_on, "Is Online" | "Is Request Timeout") {
        let top = judge_single_custom_code(response, None, filter);
        if top.is_some() {
            return top;
        }
    }

    let entries: Vec<&Value> = match response.get("syntheticMonitorResponse") {
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(obj @ Value::Object(_)) => vec![obj],
        _ => vec![response],
    };

    for entry in entries {
        if let Some(res) = judge_single_custom_code(entry, None, filter) {
            return Some(res);
        }
        if check_on == extra_check_on::SCREEN_SIZE_TYPE {
            if let Some(sz) = entry.get("screenSizeType").and_then(Value::as_str) {
                if let Some(res) = cmp_str(check_on, sz, threshold, ft) {
                    return Some(res);
                }
            }
        }
        if check_on == extra_check_on::BROWSER_TYPE {
            if let Some(bt) = entry.get("browserType").and_then(Value::as_str) {
                if let Some(res) = cmp_str(check_on, bt, threshold, ft) {
                    return Some(res);
                }
            }
        }
    }
    None
}

// ============================================================================
// 2. DNS & DNSSEC
// ============================================================================

fn judge_dns_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let dns = response.get("dnsResponse");

    match check_on {
        extra_check_on::DNS_IS_ONLINE | "Is Online" => {
            let online = dns
                .and_then(|d| d.get("isOnline"))
                .and_then(Value::as_bool)
                .or_else(|| response.get("isOnline").and_then(Value::as_bool));
            cmp_bool(check_on, online, ft)
        }
        "Is Request Timeout" => cmp_bool(
            check_on,
            response.get("isTimeout").and_then(Value::as_bool),
            ft,
        ),
        extra_check_on::DNS_RESPONSE_TIME | "Response Time (in ms)" => {
            let rt = dns
                .and_then(|d| d.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::DNS_RECORD_EXISTS => {
            let exists = dns
                .and_then(|d| d.get("records"))
                .and_then(Value::as_array)
                .is_some_and(|r| !r.is_empty());
            cmp_bool(check_on, Some(exists), ft)
        }
        extra_check_on::DNSSEC_IS_VALID => {
            let valid = dns
                .and_then(|d| d.get("isDnssecValid"))
                .and_then(Value::as_bool);
            cmp_bool(check_on, valid, ft)
        }
        extra_check_on::DNS_RECORD_VALUE => {
            let records = dns
                .and_then(|d| d.get("records"))
                .and_then(Value::as_array)?;
            if records.is_empty() {
                return None;
            }
            // Matches `DnsMonitorCriteria.ts`: evaluate per record (trying numeric comparison
            // first when both threshold and record value are numeric, then string comparison),
            // so `Not Equal To` / `Not Contains` matches when any record differs.
            for rec in records {
                let rec_val = rec
                    .get("value")
                    .map(val_to_string)
                    .unwrap_or_else(|| val_to_string(rec));
                let rec_type = rec.get("type").and_then(Value::as_str);
                if let (Some(num_val), Some(num_thresh)) = (
                    rec_val.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
                    parse_float(threshold),
                ) {
                    if let Some(res) = cmp_num(check_on, Some(num_val), Some(num_thresh), ft) {
                        return Some(match rec_type {
                            Some(t) => format!("DNS record ({t}): {res}"),
                            None => res,
                        });
                    }
                }
                if let Some(res) = cmp_str(check_on, &rec_val, threshold, ft) {
                    return Some(match rec_type {
                        Some(t) => format!("DNS record ({t}): {res}"),
                        None => res,
                    });
                }
            }
            None
        }
        _ => None,
    }
}

fn judge_dnssec_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let dnssec = response.get("dnssecResponse")?;
    let domain = dnssec
        .get("domainName")
        .and_then(Value::as_str)
        .unwrap_or("domain");

    match check_on {
        "Is Online" => cmp_bool(
            check_on,
            response.get("isOnline").and_then(Value::as_bool),
            ft,
        ),
        extra_check_on::DNSSEC_CHAIN_VALID => {
            let valid = dnssec.get("isChainValid").and_then(Value::as_bool)?;
            match (valid, ft) {
                (true, filter_type::TRUE) => Some(format!("DNSSEC chain is valid for {domain}.")),
                (false, filter_type::FALSE) => {
                    Some(format!("DNSSEC chain validation failed for {domain}."))
                }
                _ => None,
            }
        }
        extra_check_on::DNSSEC_DNSKEY_EXISTS => {
            let exists = dnssec
                .get("dnskeys")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            match (exists, ft) {
                (true, filter_type::TRUE) => Some(format!("DNSKEY records present for {domain}.")),
                (false, filter_type::FALSE) => {
                    Some(format!("No DNSKEY records found for {domain}."))
                }
                _ => None,
            }
        }
        extra_check_on::DNSSEC_DS_EXISTS => {
            let present = dnssec.get("isParentDsPresent").and_then(Value::as_bool)?;
            match (present, ft) {
                (true, filter_type::TRUE) => {
                    Some(format!("DS records present at parent zone for {domain}."))
                }
                (false, filter_type::FALSE) => Some(format!(
                    "No DS records found at the parent zone for {domain}."
                )),
                _ => None,
            }
        }
        extra_check_on::DNSSEC_RESOLVER_CONSENSUS => {
            let consensus = dnssec.get("resolverConsensusAd").and_then(Value::as_bool)?;
            match (consensus, ft) {
                (true, filter_type::TRUE) => Some(format!(
                    "All resolvers report DNSSEC-valid (AD flag) for {domain}."
                )),
                (false, filter_type::FALSE) => Some(format!(
                    "Resolvers do not agree on DNSSEC validity for {domain}."
                )),
                _ => None,
            }
        }
        extra_check_on::DNSSEC_NAMESERVER_CONSISTENT => {
            let consistent = dnssec
                .get("isNameserverConsistent")
                .and_then(Value::as_bool)?;
            match (consistent, ft) {
                (true, filter_type::TRUE) => Some(format!(
                    "Authoritative nameservers are consistent for {domain}."
                )),
                (false, filter_type::FALSE) => Some(format!(
                    "Authoritative nameservers are inconsistent for {domain}."
                )),
                _ => None,
            }
        }
        extra_check_on::DNSSEC_SIGNATURE_EXPIRES_IN_DAYS => cmp_num(
            check_on,
            dnssec
                .get("daysUntilSignatureExpiry")
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        _ => None,
    }
}

// ============================================================================
// 3. NTP
// ============================================================================

fn judge_ntp_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let ntp = response.get("ntpResponse");
    let is_online = ntp
        .and_then(|n| n.get("isOnline"))
        .and_then(Value::as_bool)
        .or_else(|| response.get("isOnline").and_then(Value::as_bool));

    let is_answered = is_online.unwrap_or(false);

    match check_on {
        extra_check_on::NTP_IS_ONLINE | "Is Online" => cmp_bool(check_on, is_online, ft),
        // Matches `NtpMonitorCriteria.ts`: synchronization, stratum, offset, dispersion, and
        // response time are judged only when the NTP server answered (`isAnswered`).
        extra_check_on::NTP_IS_SYNCHRONIZED => {
            if !is_answered {
                return None;
            }
            let sync = ntp
                .and_then(|n| n.get("isSynchronized"))
                .and_then(Value::as_bool);
            cmp_bool(check_on, sync, ft)
        }
        extra_check_on::NTP_STRATUM => {
            if !is_answered {
                return None;
            }
            let raw = ntp.and_then(|n| n.get("stratum")).and_then(Value::as_f64)?;
            // Effective stratum: kiss-o'-death 0 counts as 16 (matching NtpMonitorUtil.getEffectiveStratum).
            let effective = if raw == 0.0 { 16.0 } else { raw };
            cmp_num(check_on, Some(effective), parse_float(threshold), ft)
        }
        extra_check_on::NTP_CLOCK_OFFSET => {
            if !is_answered {
                return None;
            }
            let offset = ntp
                .and_then(|n| n.get("clockOffsetInMs"))
                .and_then(Value::as_f64)
                .map(f64::abs);
            cmp_num(check_on, offset, parse_float(threshold), ft)
        }
        extra_check_on::NTP_RESPONSE_TIME | "Response Time (in ms)" => {
            if !is_answered {
                return None;
            }
            let rt = ntp
                .and_then(|n| n.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::NTP_ROOT_DISPERSION => {
            if !is_answered {
                return None;
            }
            let disp = ntp
                .and_then(|n| n.get("rootDispersionInMs"))
                .and_then(Value::as_f64);
            cmp_num(check_on, disp, parse_float(threshold), ft)
        }
        _ => None,
    }
}

// ============================================================================
// 4. Domain Registration
// ============================================================================

fn judge_domain_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let domain = response.get("domainResponse");

    match check_on {
        "Is Online" => cmp_bool(
            check_on,
            response.get("isOnline").and_then(Value::as_bool),
            ft,
        ),
        "Is Request Timeout" => cmp_bool(
            check_on,
            response.get("isTimeout").and_then(Value::as_bool),
            ft,
        ),
        extra_check_on::DOMAIN_EXPIRES_DAYS_IN => {
            let days = domain
                .and_then(|d| d.get("daysUntilExpiry"))
                .and_then(Value::as_f64)
                .or_else(|| {
                    let exp = date_at(domain.and_then(|d| d.get("expiresDate")))?;
                    // Matches `DomainMonitorCriteria.ts:119`: `Math.ceil(diffMs / 86_400_000)`.
                    Some(((exp - now).num_milliseconds() as f64 / 86_400_000.0).ceil())
                });
            cmp_num(check_on, days, parse_float(threshold), ft)
        }
        extra_check_on::DOMAIN_IS_EXPIRED => {
            let exp_text = domain
                .and_then(|d| d.get("expiresDate"))
                .and_then(Value::as_str);
            let expired = domain
                .and_then(|d| d.get("isExpired"))
                .and_then(Value::as_bool)
                .or_else(|| {
                    date_at(domain.and_then(|d| d.get("expiresDate"))).map(|exp| exp < now)
                })?;
            match (expired, ft) {
                (true, filter_type::TRUE) => Some(match exp_text {
                    Some(t) => format!("Domain is expired (expired on {t})."),
                    None => "Domain is expired.".to_string(),
                }),
                (false, filter_type::FALSE) => Some(match exp_text {
                    Some(t) => format!("Domain is not expired (expires on {t})."),
                    None => "Domain is not expired.".to_string(),
                }),
                _ => None,
            }
        }
        extra_check_on::DOMAIN_REGISTRAR => {
            let registrar = domain
                .and_then(|d| d.get("registrar"))
                .and_then(Value::as_str)?;
            cmp_str(check_on, registrar, threshold, ft)
        }
        extra_check_on::DOMAIN_NAME_SERVER => {
            let list = domain
                .and_then(|d| d.get("nameServers"))
                .and_then(Value::as_array)?;
            for ns in list {
                if let Some(s) = ns.as_str() {
                    if let Some(res) = cmp_str(check_on, s, threshold, ft) {
                        return Some(res);
                    }
                }
            }
            None
        }
        extra_check_on::DOMAIN_STATUS_CODE => {
            let list = domain
                .and_then(|d| d.get("domainStatus"))
                .and_then(Value::as_array)?;
            for st in list {
                if let Some(s) = st.as_str() {
                    if let Some(res) = cmp_str(check_on, s, threshold, ft) {
                        return Some(res);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

// ============================================================================
// 5. SQL Query & Database Health
// ============================================================================

fn judge_sql_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    // Probe wire field is `sqlQueryMonitorResponse`; accept legacy alias `sqlResponse` too.
    let sql = response
        .get("sqlQueryMonitorResponse")
        .or_else(|| response.get("sqlResponse"));

    match check_on {
        extra_check_on::SQL_IS_ONLINE | "Is Online" => {
            let online = sql
                .and_then(|s| s.get("isOnline"))
                .and_then(Value::as_bool)
                .or_else(|| response.get("isOnline").and_then(Value::as_bool));
            cmp_bool(check_on, online, ft)
        }
        extra_check_on::SQL_QUERY_ROW_COUNT => cmp_num(
            check_on,
            sql.and_then(|s| s.get("rowCount")).and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SQL_QUERY_EXECUTION_TIME | "Response Time (in ms)" => {
            let rt = sql
                .and_then(|s| s.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::SQL_QUERY_SCALAR_VALUE => {
            let scalar = sql.and_then(|s| s.get("scalarValue"));
            if let (Some(n), Some(t)) = (parse_float(scalar), parse_float(threshold)) {
                if let Some(res) = cmp_num(check_on, Some(n), Some(t), ft) {
                    return Some(res);
                }
            }
            let text = scalar.map(val_to_string);
            cmp_empty(check_on, text.as_deref(), ft)
                .or_else(|| text.and_then(|s| cmp_str(check_on, &s, threshold, ft)))
        }
        extra_check_on::SQL_QUERY_ERROR => {
            let err_str = sql
                .and_then(|s| s.get("queryError"))
                .and_then(Value::as_str);
            cmp_empty(check_on, err_str, ft)
                .or_else(|| err_str.and_then(|s| cmp_str(check_on, s, threshold, ft)))
        }
        _ => None,
    }
}

fn judge_database_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    // Probe wire field is `databaseMonitorResponse`; accept legacy alias `databaseResponse` too.
    let db = response
        .get("databaseMonitorResponse")
        .or_else(|| response.get("databaseResponse"));

    match check_on {
        extra_check_on::DATABASE_IS_ONLINE | "Is Online" => {
            let online = db
                .and_then(|d| d.get("isOnline"))
                .and_then(Value::as_bool)
                .or_else(|| response.get("isOnline").and_then(Value::as_bool));
            cmp_bool(check_on, online, ft)
        }
        extra_check_on::DATABASE_METRIC => {
            let metric_type = filter
                .get("databaseMonitorOptions")
                .and_then(|o| o.get("metricType"))
                .and_then(Value::as_str)?;
            let val = db
                .and_then(|d| d.get("metrics"))
                .and_then(|m| m.get(metric_type))
                .and_then(Value::as_f64);
            cmp_num(metric_type, val, parse_float(threshold), ft)
        }
        extra_check_on::DATABASE_COLLECTION_ERROR => {
            let err_text = db
                .and_then(|d| d.get("unavailableGroups"))
                .and_then(Value::as_array)
                .and_then(|groups| {
                    let msgs: Vec<String> = groups
                        .iter()
                        .filter_map(|g| {
                            if let Some(s) = g.as_str() {
                                return Some(s.to_string());
                            }
                            let msg = g
                                .get("message")
                                .or_else(|| g.get("error"))
                                .or_else(|| g.get("reason"))
                                .and_then(Value::as_str)?;
                            match g.get("group").and_then(Value::as_str) {
                                Some(group) => Some(format!("{group}: {msg}")),
                                None => Some(msg.to_string()),
                            }
                        })
                        .collect();
                    (!msgs.is_empty()).then(|| msgs.join("; "))
                })
                .or_else(|| {
                    db.and_then(|d| {
                        d.get("collectionError")
                            .or_else(|| d.get("connectionError"))
                    })
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string)
                });
            cmp_empty(check_on, err_text.as_deref(), ft)
                .or_else(|| err_text.and_then(|s| cmp_str(check_on, &s, threshold, ft)))
        }
        _ => None,
    }
}

// ============================================================================
// 6. External Status Page
// ============================================================================

fn judge_external_status_page_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let ext = response.get("externalStatusPageResponse");

    match check_on {
        extra_check_on::EXT_STATUS_IS_ONLINE | "Is Online" => {
            let online = ext
                .and_then(|e| e.get("isOnline"))
                .and_then(Value::as_bool)
                .or_else(|| response.get("isOnline").and_then(Value::as_bool));
            cmp_bool(check_on, online, ft)
        }
        extra_check_on::EXT_STATUS_RESPONSE_TIME | "Response Time (in ms)" => {
            let rt = ext
                .and_then(|e| e.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::EXT_STATUS_OVERALL => {
            let status = ext
                .and_then(|e| e.get("overallStatus"))
                .and_then(Value::as_str)?;
            cmp_str(check_on, status, threshold, ft)
        }
        extra_check_on::EXT_STATUS_COMPONENT => {
            let comps = ext
                .and_then(|e| e.get("componentStatuses"))
                .and_then(Value::as_array)?;
            for comp in comps {
                let status = comp.get("status").and_then(Value::as_str).unwrap_or("");
                if let Some(res) = cmp_str(check_on, status, threshold, ft) {
                    let name = comp
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Component");
                    return Some(format!("Component \"{name}\": {res}"));
                }
            }
            None
        }
        extra_check_on::EXT_STATUS_ACTIVE_INCIDENTS => {
            let count = ext
                .and_then(|e| e.get("activeIncidentCount"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let msg = cmp_num(check_on, Some(count), parse_float(threshold), ft)?;
            let names: Vec<&str> = ext
                .and_then(|e| e.get("activeIncidentNames"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if names.is_empty() || count <= 0.0 {
                return Some(msg);
            }
            let shown: Vec<String> = names.iter().take(3).map(|n| format!("\"{n}\"")).collect();
            let label = if (count as usize).max(names.len()) == 1 {
                "Incident"
            } else {
                "Incidents"
            };
            Some(format!("{msg} {label}: {}.", shown.join(", ")))
        }
        _ => None,
    }
}

mod anomalies;
mod infra_and_network;
mod snmp_value;
mod telemetry;

pub(crate) use anomalies::{interfaces_with_utilization, judge_interface_anomaly};
use anomalies::{judge_count_anomaly, judge_exception_anomaly, judge_metric_anomaly, Counted};
use infra_and_network::*;
pub use infra_and_network::{
    compute_disk_usage_percent, find_disk_metric, normalize_disk_path, normalize_snmp_oid,
    to_agent_disk_path,
};
pub(crate) use infra_and_network::{
    device_says_nothing_of, interface_matches_scope, is_check_of_trap, is_only_missed,
    row_index_of_scope, snmp_table_row_matches,
};
use telemetry::*;
pub(crate) use telemetry::{
    compared_result, every_series_times, is_anomaly_filter_type, is_met_without_spans,
    judges_freshness, option_number, percentile_of, query_of_condition, waits_for_window,
    ComparedResult, DEFAULT_PERCENTILE, EVERY_SERIES_TIMES,
};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use serde_json::json;

    fn filter_map(val: Value) -> Map<String, Value> {
        val.as_object().cloned().unwrap_or_default()
    }

    fn monitor(monitor_type: &str, now: DateTime<Utc>) -> JudgedMonitor<'_> {
        JudgedMonitor { monitor_type, now }
    }

    #[test]
    fn sql_and_database_criteria_read_probe_wire_fields_and_unavailable_groups() {
        let now = Utc.with_ymd_and_hms(2026, 4, 15, 12, 0, 0).single();
        let now = now.unwrap_or_else(Utc::now);

        // Real probe wire shape for SQL Query uses `sqlQueryMonitorResponse` (#14432 Finding 1).
        let sql_check = json!({
            "sqlQueryMonitorResponse": {
                "isOnline": true,
                "responseTimeInMs": 42,
                "rowCount": 7,
                "scalarValue": 15,
                "firstRow": { "active_users": 15, "status": "ok" }
            }
        });
        let row_cnt = judge_extended_filter(
            monitor(monitor_type::SQL_QUERY, now),
            &sql_check,
            &filter_map(json!({
                "checkOn": extra_check_on::SQL_QUERY_ROW_COUNT,
                "filterType": "Greater Than",
                "value": 5
            })),
        )
        .ok()
        .flatten();
        assert!(row_cnt.is_some());

        // Real probe wire shape for Database uses `databaseMonitorResponse` and
        // `unavailableGroups: [{ group, message }]` (#14432 Finding 1).
        let db_check = json!({
            "databaseMonitorResponse": {
                "isOnline": true,
                "engineVersion": "PostgreSQL 16.2",
                "metrics": { "connections.active": 120.0 },
                "unavailableGroups": [
                    { "group": "replication", "message": "pg_stat_replication permission denied" }
                ]
            }
        });
        let metric_met = judge_extended_filter(
            monitor(monitor_type::DATABASE, now),
            &db_check,
            &filter_map(json!({
                "checkOn": extra_check_on::DATABASE_METRIC,
                "filterType": "Greater Than",
                "value": 100,
                "databaseMonitorOptions": { "metricType": "connections.active" }
            })),
        )
        .ok()
        .flatten();
        assert!(metric_met.is_some());

        let unavail_met = judge_extended_filter(
            monitor(monitor_type::DATABASE, now),
            &db_check,
            &filter_map(json!({
                "checkOn": extra_check_on::DATABASE_COLLECTION_ERROR,
                "filterType": "Contains",
                "value": "replication: pg_stat_replication permission denied"
            })),
        )
        .ok()
        .flatten();
        assert!(unavail_met.is_some());
    }

    #[test]
    fn custom_code_result_value_handles_array_brackets_booleans_and_path_prefix() {
        let now = Utc::now();
        let check = json!({
            "customCodeMonitorResponse": {
                "isOnline": true,
                "result": { "items": [{ "healthy": false, "count": 3 }] }
            }
        });
        let bool_met = judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::RESULT_VALUE,
                "filterType": "False",
                "customCodeMonitorOptions": { "resultValuePath": "items[0].healthy" }
            })),
        )
        .ok()
        .flatten();
        assert!(bool_met
            .as_deref()
            .is_some_and(|s| s.starts_with(r#"Result value at "items[0].healthy": "#)));

        let num_met = judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::RESULT_VALUE,
                "filterType": "Equal To",
                "value": 3,
                "customCodeMonitorOptions": { "resultValuePath": "items[0].count" }
            })),
        )
        .ok()
        .flatten();
        assert!(num_met.is_some());
    }

    #[test]
    fn ntp_unanswered_gates_sync_and_response_time_and_dns_handles_numeric_and_not_equal() {
        let now = Utc::now();
        // Unanswered NTP check must NOT trigger Is Synchronized or Response Time (#14432 Finding 6).
        let ntp_offline = json!({
            "ntpResponse": {
                "isOnline": false,
                "isSynchronized": false,
                "responseTimeInMs": 0
            }
        });
        assert!(judge_extended_filter(
            monitor(monitor_type::NTP, now),
            &ntp_offline,
            &filter_map(json!({
                "checkOn": extra_check_on::NTP_IS_SYNCHRONIZED,
                "filterType": "False"
            })),
        )
        .ok()
        .flatten()
        .is_none());
        assert!(judge_extended_filter(
            monitor(monitor_type::NTP, now),
            &ntp_offline,
            &filter_map(json!({
                "checkOn": extra_check_on::NTP_RESPONSE_TIME,
                "filterType": "Less Than",
                "value": 100
            })),
        )
        .ok()
        .flatten()
        .is_none());

        // DNS Not Equal To matches when any record differs; numeric comparison works (#14432 Finding 6).
        let dns_check = json!({
            "dnsResponse": {
                "isOnline": true,
                "records": [
                    { "type": "A", "value": "1.2.3.4", "ttl": 300 },
                    { "type": "A", "value": "5.6.7.8", "ttl": 300 }
                ]
            }
        });
        let neq = judge_extended_filter(
            monitor(monitor_type::DNS, now),
            &dns_check,
            &filter_map(json!({
                "checkOn": extra_check_on::DNS_RECORD_VALUE,
                "filterType": "Not Equal To",
                "value": "1.2.3.4"
            })),
        )
        .ok()
        .flatten();
        assert!(neq
            .as_deref()
            .is_some_and(|s| s.starts_with("DNS record (A): ")));
    }

    #[test]
    fn domain_expiry_rounds_up_with_ceil_and_network_device_stale_poll_is_offline() {
        let now = DateTime::parse_from_rfc3339("2026-04-15T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        // 2 days + 1 hour until expiry -> ceil() = 3 days (NOT 2!).
        let domain_check = json!({
            "domainResponse": {
                "isOnline": true,
                "expiresDate": "2026-04-17T01:00:00Z"
            }
        });
        assert!(judge_extended_filter(
            monitor(monitor_type::DOMAIN, now),
            &domain_check,
            &filter_map(json!({
                "checkOn": extra_check_on::DOMAIN_EXPIRES_DAYS_IN,
                "filterType": "Equal To",
                "value": 3
            })),
        )
        .ok()
        .flatten()
        .is_some());

        // Stale Network Device poll fires SNMP Device Is Online = False (#14425 Finding 6).
        let stale_nd = json!({
            "isStalePoll": true,
            "pingResponse": { "isOnline": false }
        });
        assert!(judge_extended_filter(
            monitor(monitor_type::NETWORK_DEVICE, now),
            &stale_nd,
            &filter_map(json!({
                "checkOn": extra_check_on::SNMP_IS_ONLINE,
                "filterType": "False"
            })),
        )
        .ok()
        .flatten()
        .is_some());
    }

    #[test]
    fn custom_code_does_not_fall_back_to_outer_probe_response_or_deep_find() {
        let now = Utc::now();
        // A4-T7-01: outer ProbeMonitorResponse lacks `scriptError`, `executionTimeInMS`, and `result`.
        // Evaluating against `customCodeMonitorResponse` must NEVER fall back to outer fields.
        let check = json!({
            "isOnline": true,
            "isTimeout": false,
            "customCodeMonitorResponse": {
                "scriptError": "ReferenceError: boom",
                "executionTimeInMS": 500.0,
                "result": {
                    "nested": { "secret": "found" }
                }
            }
        });
        // Error Is Empty must NOT match when inner scriptError is non-empty.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::ERROR,
                "filterType": extra_filter_type::IS_EMPTY
            })),
        )
        .ok()
        .flatten()
        .is_none());
        // Execution Time < 100 must NOT match when inner executionTimeInMS is 500.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::EXECUTION_TIME,
                "filterType": filter_type::LESS_THAN,
                "value": 100
            })),
        )
        .ok()
        .flatten()
        .is_none());
        // Result Value Is Empty (no path) must NOT match when inner result is present.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::RESULT_VALUE,
                "filterType": extra_filter_type::IS_EMPTY
            })),
        )
        .ok()
        .flatten()
        .is_none());
        // Is Online / Is Request Timeout still pull from outer response when absent on inner.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": "Is Online",
                "filterType": filter_type::TRUE
            })),
        )
        .ok()
        .flatten()
        .is_some());
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": "Is Request Timeout",
                "filterType": filter_type::FALSE
            })),
        )
        .ok()
        .flatten()
        .is_some());

        // Missing customCodeMonitorResponse must not falsely fire Error Is Empty / Execution Time < N.
        let no_inner = json!({
            "isOnline": false,
            "isTimeout": true,
            "failureCause": "Probe unreachable"
        });
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &no_inner,
            &filter_map(json!({
                "checkOn": extra_check_on::ERROR,
                "filterType": extra_filter_type::IS_EMPTY
            })),
        )
        .ok()
        .flatten()
        .is_none());
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &no_inner,
            &filter_map(json!({
                "checkOn": extra_check_on::EXECUTION_TIME,
                "filterType": filter_type::LESS_THAN,
                "value": 100
            })),
        )
        .ok()
        .flatten()
        .is_none());
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &no_inner,
            &filter_map(json!({
                "checkOn": "Is Request Timeout",
                "filterType": filter_type::TRUE
            })),
        )
        .ok()
        .flatten()
        .is_some());

        // A4-T7-10: explicit `resultValuePath` must NOT recursively deep_find into nested objects.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::RESULT_VALUE,
                "filterType": filter_type::EQUAL_TO,
                "value": "found",
                "customCodeMonitorOptions": { "resultValuePath": "secret" }
            })),
        )
        .ok()
        .flatten()
        .is_none());
        // Exact dotted path still resolves cleanly.
        assert!(judge_extended_filter(
            monitor(monitor_type::CUSTOM_JS_CODE, now),
            &check,
            &filter_map(json!({
                "checkOn": extra_check_on::RESULT_VALUE,
                "filterType": filter_type::EQUAL_TO,
                "value": "found",
                "customCodeMonitorOptions": { "resultValuePath": "nested.secret" }
            })),
        )
        .ok()
        .flatten()
        .is_some());
    }

    #[test]
    fn incoming_email_silence_sweep_skips_content_filters() {
        let now = Utc::now();
        let old = (now - chrono::Duration::minutes(30)).to_rfc3339();
        let sweep_payload = json!({
            "onlyCheckForIncomingEmailReceivedAt": true,
            "emailReceivedAt": old,
            "checkedAt": now.to_rfc3339(),
            "emailSubject": "CRITICAL alert",
            "emailFrom": "ops@example.com",
            "emailTo": "monitor@example.com",
            "emailBody": "disk full"
        });
        // A4-T7-06: EmailReceivedAt still triggers during silence sweeps.
        assert!(judge_extended_filter(
            monitor(monitor_type::INCOMING_EMAIL, now),
            &sweep_payload,
            &filter_map(json!({
                "checkOn": extra_check_on::EMAIL_RECEIVED_AT,
                "filterType": filter_type::NOT_RECEIVED_IN_MINUTES,
                "value": 10
            })),
        )
        .ok()
        .flatten()
        .is_some());
        // Subject, From, To, and Body must NOT evaluate during silence sweeps.
        for (co, val) in [
            (extra_check_on::EMAIL_SUBJECT, "CRITICAL"),
            (extra_check_on::EMAIL_FROM, "ops@example.com"),
            (extra_check_on::EMAIL_TO, "monitor@example.com"),
            (extra_check_on::EMAIL_BODY, "disk full"),
        ] {
            assert!(
                judge_extended_filter(
                    monitor(monitor_type::INCOMING_EMAIL, now),
                    &sweep_payload,
                    &filter_map(json!({
                        "checkOn": co,
                        "filterType": filter_type::CONTAINS,
                        "value": val
                    })),
                )
                .ok()
                .flatten()
                .is_none(),
                "expected {co} to be ignored when onlyCheckForIncomingEmailReceivedAt is true"
            );
        }
        // When flag is false/absent, content filters evaluate normally.
        let normal_payload = json!({
            "emailReceivedAt": old,
            "emailSubject": "CRITICAL alert",
            "emailFrom": "ops@example.com",
            "emailTo": "monitor@example.com",
            "emailBody": "disk full"
        });
        assert!(judge_extended_filter(
            monitor(monitor_type::INCOMING_EMAIL, now),
            &normal_payload,
            &filter_map(json!({
                "checkOn": extra_check_on::EMAIL_SUBJECT,
                "filterType": filter_type::CONTAINS,
                "value": "CRITICAL"
            })),
        )
        .ok()
        .flatten()
        .is_some());
    }
}
