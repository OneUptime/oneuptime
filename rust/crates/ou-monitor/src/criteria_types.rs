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
    convert_to_number, filter_type, heartbeat_minutes, js_number, minutes_between, JudgedMonitor,
    NotJudged,
};
use crate::grouping::deep_find;
use crate::json::truthy;
use crate::metric_eval::{
    check_metric_window_coverage, convert_metric_unit, evaluate_anomaly_value,
    evaluate_count_anomaly, evaluate_metric_forecast, parse_learned_baseline,
    unit_conversion_factor,
};
use crate::server_process_watch::{
    find_process, normalize as normalize_process_value, reported_processes, ProcessFilterKind,
    ProcessPresence,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Map, Value};

/// Monitor type constants matching Node's `MonitorType` enum values verbatim.
pub mod monitor_type {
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

/// All 13 metric-backed monitor types (`MonitorTypeHelper.getMetricBackedMonitorTypes`).
pub const METRIC_BACKED_MONITOR_TYPES: [&str; 13] = [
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

/// Returns `true` if `mt` is a metric-backed monitor type.
pub fn is_metric_backed_monitor_type(mt: &str) -> bool {
    METRIC_BACKED_MONITOR_TYPES.contains(&mt)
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
    if filter.get("checkOn").and_then(Value::as_str) == Some("JavaScript Expression") {
        return Err(NotJudged(
            "a JavaScript expression filter runs in Node's script sandbox".to_string(),
        ));
    }
    if truthy(filter.get("evaluateOverTime")) && truthy(filter.get("evaluateOverTimeOptions")) {
        let check_on = filter
            .get("checkOn")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Err(NotJudged(format!(
            "the \"{check_on}\" filter is evaluated over time, from checks stored in ClickHouse"
        )));
    }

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
        mt if is_metric_backed_monitor_type(mt) => Ok(judge_metric_filter(response, filter)),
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
        if !key.is_empty() {
            current = current.as_object()?.get(key)?;
        }
        while !brackets.is_empty() {
            let rest = brackets.strip_prefix('[')?;
            let end = rest.find(']')?;
            let index: usize = rest[..end].parse().ok()?;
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

fn judge_single_custom_code(resp: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    match check_on {
        "Is Online" => cmp_bool(
            check_on,
            resp.get("isOnline")
                .and_then(Value::as_bool)
                .or_else(|| Some(resp.get("scriptError").is_none_or(Value::is_null))),
            ft,
        ),
        "Is Request Timeout" => {
            cmp_bool(check_on, resp.get("isTimeout").and_then(Value::as_bool), ft)
        }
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
                (Some(v), Some(p)) => resolve_result_value_path(v, p).or_else(|| deep_find(v, p)),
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
    let inner = response
        .get("customCodeMonitorResponse")
        .filter(|v| v.is_object())
        .unwrap_or(response);
    judge_single_custom_code(inner, filter).or_else(|| judge_single_custom_code(response, filter))
}

fn judge_synthetic_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    if matches!(check_on, "Is Online" | "Is Request Timeout") {
        let top = judge_single_custom_code(response, filter);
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
        if let Some(res) = judge_single_custom_code(entry, filter) {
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

// ============================================================================
// 7. Server Monitor (`#14430` Findings 2 & 3)
// ============================================================================

/// Normalizes a disk path or device string for case-insensitive, slash-normalized
/// comparison (`ServerMonitorCriteria.normalizeDiskPath`).
pub fn normalize_disk_path(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("").trim().to_lowercase();
    if s == "/" {
        return "/".to_string();
    }
    let replaced = s.replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Converts a user-configured disk path (e.g. `C:\`, `/mnt/data/`) to the canonical
/// form reported by the infrastructure agent (`C:`, `/mnt/data`).
pub fn to_agent_disk_path(raw: Option<&str>) -> String {
    let replaced = raw.unwrap_or("").trim().replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return trimmed.to_ascii_uppercase();
    }
    trimmed.to_string()
}

/// Finds a disk entry matching `wanted` first by normalized `diskPath`, falling back
/// to normalized `device` (e.g. `/dev/sda1`).
pub fn find_disk_metric<'a>(disks: &'a [Value], wanted: Option<&str>) -> Option<&'a Value> {
    let target = normalize_disk_path(wanted);
    if let Some(found) = disks.iter().find(|d| {
        d.get("diskPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|dp| normalize_disk_path(Some(dp)) == target)
    }) {
        return Some(found);
    }
    disks.iter().find(|d| {
        d.get("device")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|dev| normalize_disk_path(Some(dev)) == target)
    })
}

/// Computes disk usage percentage from `percentUsed`, `100 - percentFree`, or `used / total * 100`.
pub fn compute_disk_usage_percent(disk: &Value) -> Option<f64> {
    if let Some(pct) = disk
        .get("percentUsed")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
    {
        return Some(pct);
    }
    if let Some(free) = disk
        .get("percentFree")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
    {
        return Some((100.0 - free).clamp(0.0, 100.0));
    }
    let used = disk
        .get("used")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())?;
    let total = disk
        .get("total")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    Some((used / total) * 100.0)
}

fn judge_server_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let metrics = response.get("basicInfrastructureMetrics");

    if check_on == "Is Online" {
        let offline_minutes = if truthy(filter.get("evaluateOverTime")) {
            filter
                .get("evaluateOverTimeOptions")
                .and_then(|v| v.get("timeValueInMinutes"))
                .and_then(|v| convert_to_number(Some(v)))
                .filter(|&m| m > 0.0)
                .unwrap_or(3.0)
        } else {
            3.0
        };
        let is_online = if let Some(b) = response.get("isOnline").and_then(Value::as_bool) {
            b
        } else if let Some(received) = date_at(response.get("requestReceivedAt")) {
            let checked_at = date_at(response.get("timeNow")).unwrap_or(now);
            (minutes_between(received, checked_at) as f64) < offline_minutes
        } else {
            false
        };
        return cmp_bool(check_on, Some(is_online), ft);
    }

    // Background silence-only sweeps carry no metrics/process snapshot (`ServerMonitorCriteria.ts:230`).
    if response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true)) {
        return None;
    }

    match check_on {
        extra_check_on::CPU_USAGE_PERCENT => cmp_num(
            check_on,
            metrics
                .and_then(|m| m.pointer("/cpuMetrics/percentUsed"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::CPU_IO_WAIT_PERCENT => {
            // Agent omits zero `timeIoWaitPercent` via `skip_serializing_if`; when `cpuMetrics`
            // is an object, missing `timeIoWaitPercent` counts as 0.0 (`ServerMonitorCriteria.ts:299`).
            let cpu_obj = metrics
                .and_then(|m| m.get("cpuMetrics"))
                .and_then(Value::as_object)?;
            let val = cpu_obj
                .get("timeIoWaitPercent")
                .or_else(|| cpu_obj.get("ioWaitPercent"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            cmp_num(check_on, Some(val), parse_float(threshold), ft)
        }
        extra_check_on::MEMORY_USAGE_PERCENT => cmp_num(
            check_on,
            metrics
                .and_then(|m| m.pointer("/memoryMetrics/percentUsed"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SWAP_USAGE_PERCENT => {
            let mem_obj = metrics
                .and_then(|m| m.get("memoryMetrics"))
                .and_then(Value::as_object)?;
            let val = mem_obj
                .get("swapPercentUsed")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            cmp_num(check_on, Some(val), parse_float(threshold), ft)
        }
        extra_check_on::LOAD_AVERAGE_1M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load1")
                        .or_else(|| m.pointer("/loadMetrics/load1m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::LOAD_AVERAGE_5M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load5")
                        .or_else(|| m.pointer("/loadMetrics/load5m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::LOAD_AVERAGE_15M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load15")
                        .or_else(|| m.pointer("/loadMetrics/load15m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::DISK_USAGE_PERCENT => {
            let disks = metrics
                .and_then(|m| m.get("diskMetrics"))
                .and_then(Value::as_array)?;
            let wanted_path = filter
                .get("serverMonitorOptions")
                .and_then(|o| o.get("diskPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("/");
            if wanted_path == "*" {
                for disk in disks {
                    let dpath = disk.get("diskPath").and_then(Value::as_str).unwrap_or("");
                    let pct = compute_disk_usage_percent(disk);
                    if let Some(res) = cmp_num(check_on, pct, parse_float(threshold), ft) {
                        return Some(format!("Disk {dpath}: {res}"));
                    }
                }
                return None;
            }
            let disk = find_disk_metric(disks, Some(wanted_path))?;
            let dpath = disk
                .get("diskPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(wanted_path);
            let pct = compute_disk_usage_percent(disk);
            cmp_num(check_on, pct, parse_float(threshold), ft)
                .map(|res| format!("Disk {dpath}: {res}"))
        }
        extra_check_on::SERVER_PROCESS_NAME
        | extra_check_on::SERVER_PROCESS_COMMAND
        | extra_check_on::SERVER_PROCESS_PID => {
            let kind = ProcessFilterKind::of_written(check_on)?;
            let raw_wanted = threshold.map(val_to_string).unwrap_or_default();
            let wanted_norm = normalize_process_value(threshold.unwrap_or(&Value::Null));
            if wanted_norm.is_empty() {
                return None;
            }
            let procs = reported_processes(response)?;
            let process_count = metrics
                .and_then(|m| m.pointer("/hostMetrics/numProcesses"))
                .and_then(Value::as_f64);
            let presence = find_process(
                &procs,
                response.get("watchedProcesses"),
                process_count,
                kind,
                &wanted_norm,
            );
            let subject = match kind {
                ProcessFilterKind::Names => format!("Process {}", raw_wanted.trim()),
                ProcessFilterKind::Commands => {
                    format!("Process with command {}", raw_wanted.trim())
                }
                ProcessFilterKind::Pids => format!("Process with PID {}", raw_wanted.trim()),
            };
            match (ft, presence) {
                (extra_filter_type::IS_EXECUTING, ProcessPresence::Running) => {
                    Some(format!("{subject} is executing."))
                }
                (extra_filter_type::IS_NOT_EXECUTING, ProcessPresence::NotRunning) => {
                    Some(format!("{subject} is not executing."))
                }
                _ => None,
            }
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::SERVER,
                check_on = other,
                filter_type = ft,
                "unrecognized server monitor criteria filter; skipping"
            );
            None
        }
    }
}

// ============================================================================
// 8. Incoming Email Monitor
// ============================================================================

fn judge_incoming_email_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    match check_on {
        extra_check_on::EMAIL_RECEIVED_AT => {
            let received_at = date_at(response.get("emailReceivedAt"))?;
            let checked_at = date_at(response.get("checkedAt")).unwrap_or(now);
            let minutes = heartbeat_minutes(threshold)?;
            let silence = minutes_between(received_at, checked_at) as f64;
            let window = js_number(minutes);
            match ft {
                filter_type::RECEIVED_IN_MINUTES if silence <= minutes => Some(format!(
                    "Incoming email received in {window} minutes. It was received {} minutes ago.",
                    silence as i64
                )),
                filter_type::NOT_RECEIVED_IN_MINUTES if silence > minutes => Some(format!(
                    "Incoming email not received in {window} minutes. It was received {} minutes ago.",
                    silence as i64
                )),
                _ => None,
            }
        }
        extra_check_on::EMAIL_SUBJECT => {
            let s = response
                .get("emailSubject")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_FROM => {
            let s = response
                .get("emailFrom")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_TO => {
            let s = response
                .get("emailTo")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_BODY => {
            let s = response
                .get("emailBody")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        _ => None,
    }
}

// ============================================================================
// 9. Network Device (SNMP + ICMP + Traps + Tables + Transceivers) (`#14428`)
// ============================================================================

/// Normalizes an SNMP OID by trimming whitespace and stripping any leading dots
/// (`SnmpOidListUtil.normalizeOid`).
pub fn normalize_snmp_oid(oid: &str) -> String {
    oid.trim().trim_start_matches('.').to_string()
}

fn interface_matches_scope(iface: &Value, scope: Option<&str>) -> bool {
    let Some(wanted) = scope.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return true;
    };
    let name = iface
        .get("name")
        .or_else(|| iface.get("interfaceName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let alias = iface
        .get("alias")
        .or_else(|| iface.get("interfaceAlias"))
        .and_then(Value::as_str)
        .unwrap_or("");
    name.eq_ignore_ascii_case(wanted) || alias.eq_ignore_ascii_case(wanted)
}

fn interface_is_down(iface: &Value) -> Option<bool> {
    let admin_up = iface.get("isAdministrativelyUp").and_then(Value::as_bool);
    let oper_up = iface.get("isOperationallyUp").and_then(Value::as_bool);
    if admin_up.is_some() || oper_up.is_some() {
        // Admin-down ports are intentionally off and MUST NOT count as failures!
        return Some(admin_up.unwrap_or(true) && !oper_up.unwrap_or(true));
    }
    if let Some(d) = iface.get("isDown").and_then(Value::as_bool) {
        return Some(d);
    }
    iface
        .get("operStatus")
        .and_then(Value::as_str)
        .map(|s| !s.eq_ignore_ascii_case("up"))
}

fn snmp_table_row_matches(row: &Value, scope: Option<&str>) -> bool {
    let Some(wanted) = scope.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return true;
    };
    let row_index = row.get("index").and_then(Value::as_str).unwrap_or("");
    if let Some(idx_scope) = wanted.strip_prefix("index:") {
        return row_index == idx_scope.trim();
    }
    let row_label = row.get("label").and_then(Value::as_str).unwrap_or("");
    row_label.eq_ignore_ascii_case(wanted) || row_index.eq_ignore_ascii_case(wanted)
}

fn genuine_number(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

fn cmp_table_cell(
    subject: &str,
    cell: &Value,
    threshold: Option<&Value>,
    ft: &str,
) -> Option<String> {
    let is_numeric_only = matches!(
        ft,
        filter_type::GREATER_THAN
            | filter_type::GREATER_THAN_OR_EQUAL_TO
            | filter_type::LESS_THAN
            | filter_type::LESS_THAN_OR_EQUAL_TO
    );
    if is_numeric_only {
        let num = cell
            .get("numeric")
            .and_then(Value::as_f64)
            .or_else(|| cell.get("raw").and_then(genuine_number))
            .or_else(|| genuine_number(cell));
        return cmp_num(subject, num, parse_float(threshold), ft);
    }

    let raw_str = cell
        .get("raw")
        .map(val_to_string)
        .unwrap_or_else(|| val_to_string(cell));
    let display_str = cell
        .get("display")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| raw_str.clone());

    if matches!(ft, filter_type::EQUAL_TO | filter_type::NOT_EQUAL_TO) {
        if let (Some(n), Some(t)) = (
            cell.get("numeric")
                .and_then(Value::as_f64)
                .or_else(|| cell.get("raw").and_then(genuine_number)),
            parse_float(threshold),
        ) {
            if let Some(res) = cmp_num(subject, Some(n), Some(t), ft) {
                return Some(res);
            }
            if ft == filter_type::NOT_EQUAL_TO {
                return None;
            }
        }
    }

    let is_negative = matches!(ft, filter_type::NOT_EQUAL_TO | filter_type::NOT_CONTAINS);
    if is_negative {
        let r_ok = cmp_str(subject, &raw_str, threshold, ft)?;
        let _d_ok = cmp_str(subject, &display_str, threshold, ft)?;
        Some(r_ok)
    } else {
        cmp_str(subject, &display_str, threshold, ft)
            .or_else(|| cmp_str(subject, &raw_str, threshold, ft))
    }
}

fn judge_network_device_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let snmp = response.get("snmpResponse").filter(|v| !v.is_null());
    let ping = response.get("pingResponse").filter(|v| !v.is_null());
    let trap = response.get("snmpTrapResponse").filter(|v| !v.is_null());

    // Event / check separation (`SnmpMonitorCriteria.ts:491-565`):
    // SNMP traps are events, so ONLY trap conditions may match on a trap payload.
    if trap.is_some()
        && !matches!(
            check_on,
            extra_check_on::SNMP_TRAP_RECEIVED | extra_check_on::SNMP_TRAP_VARBIND
        )
    {
        return None;
    }

    // Walk-dependent gate (`SnmpMonitorCriteria.ts:581-588`):
    // If no SNMP walk ran (e.g. ping-only device or stale sweep), walk-dependent checks
    // are NOT evaluated.
    let is_walk_dependent = matches!(
        check_on,
        extra_check_on::SNMP_WALK_SUCCEEDING
            | extra_check_on::SNMP_RESPONSE_TIME
            | "Response Time (in ms)"
            | extra_check_on::SNMP_OID_EXISTS
            | extra_check_on::SNMP_OID_VALUE
            | extra_check_on::SNMP_OID_RATE
            | extra_check_on::SNMP_INTERFACE_IS_DOWN
            | extra_check_on::SNMP_INTERFACE_UTILIZATION
            | extra_check_on::SNMP_INTERFACE_ERRORS
            | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER
            | extra_check_on::SNMP_TABLE_VALUE
            | extra_check_on::SNMP_TABLE_ROW_COUNT
            | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
            | extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
            | extra_check_on::SNMP_TRANSCEIVER_ALARM
            | extra_check_on::SNMP_TRANSCEIVER_WARNING
            | extra_check_on::SNMP_TRANSCEIVER_READING
            | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
    );
    if is_walk_dependent && snmp.is_none() {
        return None;
    }

    match check_on {
        extra_check_on::SNMP_IS_ONLINE | "Is Online" => {
            // Top-level `isOnline` ("answered ping OR SNMP walk succeeded") takes strict
            // precedence (`SnmpMonitorCriteria.ts:662-671`)!
            let online = response
                .get("isOnline")
                .and_then(Value::as_bool)
                .or_else(|| {
                    if response.get("isStalePoll") == Some(&Value::Bool(true)) {
                        Some(false)
                    } else {
                        snmp.and_then(|s| s.get("isOnline"))
                            .and_then(Value::as_bool)
                            .or_else(|| {
                                ping.and_then(|p| {
                                    p.get("isReachable")
                                        .or_else(|| p.get("isOnline"))
                                        .and_then(Value::as_bool)
                                })
                            })
                    }
                });
            cmp_bool(check_on, online, ft)
        }
        extra_check_on::SNMP_RESPONSE_TIME | "Response Time (in ms)" => {
            let rt = snmp
                .and_then(|s| s.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::ICMP_IS_REACHABLE => {
            let reachable = ping
                .and_then(|p| p.get("isReachable"))
                .and_then(Value::as_bool)
                .or_else(|| {
                    ping.and_then(|p| p.get("packetLossPercent"))
                        .and_then(Value::as_f64)
                        .map(|loss| loss < 100.0)
                });
            cmp_bool(check_on, reachable, ft)
        }
        extra_check_on::ICMP_RESPONSE_TIME => cmp_num(
            check_on,
            ping.and_then(|p| p.get("avgRoundTripTimeInMs"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::ICMP_PACKET_LOSS => cmp_num(
            check_on,
            ping.and_then(|p| p.get("packetLossPercent"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SNMP_WALK_SUCCEEDING => {
            let ok = snmp
                .and_then(|s| s.get("isOnline").or_else(|| s.get("walkSucceeded")))
                .and_then(Value::as_bool);
            cmp_bool(check_on, ok, ft)
        }
        extra_check_on::SNMP_OID_EXISTS
        | extra_check_on::SNMP_OID_VALUE
        | extra_check_on::SNMP_OID_RATE => {
            let target_oid = filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("oid"))
                .and_then(Value::as_str)
                .map(normalize_snmp_oid)
                .filter(|s| !s.is_empty())?;
            let oids = snmp
                .and_then(|s| s.get("oidResponses"))
                .and_then(Value::as_array)?;
            let found = oids.iter().find(|o| {
                o.get("oid")
                    .and_then(Value::as_str)
                    .is_some_and(|oid| normalize_snmp_oid(oid) == target_oid)
            });
            match check_on {
                extra_check_on::SNMP_OID_EXISTS => {
                    // An OID with `value: null` does NOT exist (`SnmpMonitorCriteria.ts`).
                    let exists = found
                        .and_then(|o| o.get("value"))
                        .is_some_and(|v| !v.is_null());
                    cmp_bool(check_on, Some(exists), ft)
                }
                extra_check_on::SNMP_OID_RATE => {
                    let rate = found
                        .and_then(|o| o.get("ratePerSecond"))
                        .and_then(Value::as_f64);
                    cmp_num(check_on, rate, parse_float(threshold), ft)
                }
                _ => {
                    let val = found
                        .and_then(|o| o.get("value"))
                        .filter(|v| !v.is_null())?;
                    if let (Some(n), Some(t)) = (genuine_number(val), parse_float(threshold)) {
                        if let Some(res) = cmp_num(check_on, Some(n), Some(t), ft) {
                            return Some(res);
                        }
                        if matches!(
                            ft,
                            filter_type::GREATER_THAN
                                | filter_type::GREATER_THAN_OR_EQUAL_TO
                                | filter_type::LESS_THAN
                                | filter_type::LESS_THAN_OR_EQUAL_TO
                                | filter_type::EQUAL_TO
                                | filter_type::NOT_EQUAL_TO
                        ) {
                            return None;
                        }
                    }
                    cmp_str(check_on, &val_to_string(val), threshold, ft)
                }
            }
        }
        extra_check_on::SNMP_INTERFACE_IS_DOWN
        | extra_check_on::SNMP_INTERFACE_UTILIZATION
        | extra_check_on::SNMP_INTERFACE_ERRORS => {
            let iface_scope = filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("interfaceName"))
                .and_then(Value::as_str);
            let ifaces = snmp
                .and_then(|s| s.get("interfaces"))
                .and_then(Value::as_array)?;
            let in_scope: Vec<&Value> = ifaces
                .iter()
                .filter(|iface| interface_matches_scope(iface, iface_scope))
                .collect();
            if in_scope.is_empty() {
                return None;
            }
            match check_on {
                extra_check_on::SNMP_INTERFACE_IS_DOWN => {
                    let down_names: Vec<&str> = in_scope
                        .iter()
                        .filter(|i| interface_is_down(i) == Some(true))
                        .map(|i| i.get("name").and_then(Value::as_str).unwrap_or("interface"))
                        .collect();
                    let any_down = !down_names.is_empty();
                    let msg = cmp_bool(check_on, Some(any_down), ft)?;
                    if any_down {
                        Some(format!("Interface {}: {msg}", down_names.join(", ")))
                    } else {
                        Some(msg)
                    }
                }
                extra_check_on::SNMP_INTERFACE_UTILIZATION => {
                    let worst = in_scope
                        .iter()
                        .filter_map(|i| {
                            let val = i.get("utilizationPercent").and_then(Value::as_f64)?;
                            let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                            Some((name, val))
                        })
                        .max_by(|a, b| a.1.total_cmp(&b.1))?;
                    cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                        .map(|res| format!("Interface {}: {res}", worst.0))
                }
                extra_check_on::SNMP_INTERFACE_ERRORS => {
                    let worst = in_scope
                        .iter()
                        .filter_map(|i| {
                            let val = i.get("errorsPerSecond").and_then(Value::as_f64)?;
                            let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                            Some((name, val))
                        })
                        .max_by(|a, b| a.1.total_cmp(&b.1))?;
                    cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                        .map(|res| format!("Interface {}: {res}", worst.0))
                }
                _ => None,
            }
        }
        extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
            let opts = filter.get("snmpMonitorOptions")?;
            let iface_scope = opts.get("interfaceName").and_then(Value::as_str);
            let counter = opts
                .get("fibreChannelCounter")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let ifaces = snmp
                .and_then(|s| s.get("interfaces"))
                .and_then(Value::as_array)?;
            let worst = ifaces
                .iter()
                .filter(|i| interface_matches_scope(i, iface_scope))
                .filter_map(|i| {
                    let val = i
                        .get("fibreChannel")
                        .and_then(|fc| fc.get("ratesPerSecond"))
                        .and_then(|r| r.get(counter))
                        .and_then(Value::as_f64)?;
                    let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                    Some((name, val))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                .map(|res| format!("Interface {} ({counter}): {res}", worst.0))
        }
        extra_check_on::SNMP_TABLE_ROW_COUNT
        | extra_check_on::SNMP_TABLE_VALUE
        | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            let opts = filter.get("snmpMonitorOptions")?;
            let table_key = opts
                .get("tableKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let row_scope = opts.get("tableRow").and_then(Value::as_str);
            let tables_val = snmp.and_then(|s| s.get("tables"))?;

            // Primary format: Node's `tables: Vec<SnmpTableSnapshot>` (`[{ key, columns, rows, failureCause }]`).
            if let Some(tables_arr) = tables_val.as_array() {
                let snapshot = tables_arr.iter().find(|t| {
                    t.get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.trim().eq_ignore_ascii_case(table_key))
                })?;
                if snapshot
                    .get("failureCause")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    return None;
                }
                let all_rows = snapshot.get("rows").and_then(Value::as_array)?;
                let in_scope: Vec<&Value> = all_rows
                    .iter()
                    .filter(|r| snmp_table_row_matches(r, row_scope))
                    .collect();

                return match check_on {
                    extra_check_on::SNMP_TABLE_ROW_COUNT => cmp_num(
                        check_on,
                        Some(in_scope.len() as f64),
                        parse_float(threshold),
                        ft,
                    ),
                    extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
                        let status_col_oids: Vec<String> = snapshot
                            .get("columns")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter(|c| {
                                c.get("healthyValues")
                                    .and_then(Value::as_array)
                                    .is_some_and(|hv| !hv.is_empty())
                            })
                            .filter_map(|c| {
                                c.get("oid").and_then(Value::as_str).map(normalize_snmp_oid)
                            })
                            .collect();
                        if status_col_oids.is_empty() || in_scope.is_empty() {
                            return None;
                        }
                        let mut unhealthy_labels: Vec<String> = Vec::new();
                        for row in &in_scope {
                            let cells = row.get("cells").and_then(Value::as_object);
                            let is_bad = status_col_oids.iter().any(|col_oid| {
                                cells
                                    .and_then(|c| {
                                        c.iter().find(|(k, _)| normalize_snmp_oid(k) == *col_oid)
                                    })
                                    .and_then(|(_, cell)| cell.get("isHealthy"))
                                    .and_then(Value::as_bool)
                                    == Some(false)
                            });
                            if is_bad {
                                let label = row
                                    .get("label")
                                    .or_else(|| row.get("index"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("row");
                                unhealthy_labels.push(label.to_string());
                            }
                        }
                        let any_unhealthy = !unhealthy_labels.is_empty();
                        let msg = cmp_bool(check_on, Some(any_unhealthy), ft)?;
                        if any_unhealthy {
                            Some(format!(
                                "Table {table_key} ({}): {msg}",
                                unhealthy_labels.join(", ")
                            ))
                        } else {
                            Some(msg)
                        }
                    }
                    _ => {
                        let col_oid = opts
                            .get("tableColumnOid")
                            .and_then(Value::as_str)
                            .map(normalize_snmp_oid)
                            .filter(|s| !s.is_empty())?;
                        for row in &in_scope {
                            let Some(cells) = row.get("cells").and_then(Value::as_object) else {
                                continue;
                            };
                            let Some((_, cell)) =
                                cells.iter().find(|(k, _)| normalize_snmp_oid(k) == col_oid)
                            else {
                                continue;
                            };
                            if let Some(res) = cmp_table_cell(check_on, cell, threshold, ft) {
                                let label = row
                                    .get("label")
                                    .or_else(|| row.get("index"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("row");
                                return Some(format!("Table {table_key} ({label}): {res}"));
                            }
                        }
                        None
                    }
                };
            }

            // Legacy map fallback (`tables: { [tableKey]: [{ isUnhealthy, ... }] }`).
            let rows = tables_val.get(table_key).and_then(Value::as_array)?;
            match check_on {
                extra_check_on::SNMP_TABLE_ROW_COUNT => cmp_num(
                    check_on,
                    Some(rows.len() as f64),
                    parse_float(threshold),
                    ft,
                ),
                extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
                    let unhealthy = rows
                        .iter()
                        .any(|r| r.get("isUnhealthy") == Some(&Value::Bool(true)));
                    cmp_bool(check_on, Some(unhealthy), ft)
                }
                _ => {
                    let col = opts.get("tableColumnOid").and_then(Value::as_str)?;
                    for row in rows {
                        if let Some(val) = row.get(col) {
                            if let Some(res) = cmp_table_cell(check_on, val, threshold, ft) {
                                return Some(res);
                            }
                        }
                    }
                    None
                }
            }
        }
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
        | extra_check_on::SNMP_TRANSCEIVER_ALARM
        | extra_check_on::SNMP_TRANSCEIVER_WARNING
        | extra_check_on::SNMP_TRANSCEIVER_READING
        | extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
            let opts = filter.get("snmpMonitorOptions");
            let iface_scope = opts
                .and_then(|o| o.get("interfaceName"))
                .and_then(Value::as_str);
            let transceivers = snmp
                .and_then(|s| s.get("transceivers"))
                .and_then(Value::as_array)?;
            let in_scope: Vec<&Value> = transceivers
                .iter()
                .filter(|t| interface_matches_scope(t, iface_scope))
                .collect();
            if in_scope.is_empty() {
                return None;
            }
            match check_on {
                extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED => {
                    // Confirmed missing iff !isPresent && missingPolls >= 3 (`TRANSCEIVER_MISSING_CONFIRMATION_POLLS = 3`).
                    let missing: Vec<&str> = in_scope
                        .iter()
                        .filter(|t| {
                            t.get("isPresent") == Some(&Value::Bool(false))
                                && t.get("missingPolls").and_then(Value::as_u64).unwrap_or(0) >= 3
                        })
                        .map(|t| {
                            t.get("interfaceName")
                                .and_then(Value::as_str)
                                .unwrap_or("transceiver")
                        })
                        .collect();
                    let any_missing = !missing.is_empty();
                    let msg = cmp_bool(check_on, Some(any_missing), ft)?;
                    if any_missing {
                        Some(format!("Transceiver {}: {msg}", missing.join(", ")))
                    } else {
                        Some(msg)
                    }
                }
                extra_check_on::SNMP_TRANSCEIVER_ALARM
                | extra_check_on::SNMP_TRANSCEIVER_WARNING => {
                    let judged: Vec<&Value> = in_scope
                        .into_iter()
                        .filter(|t| {
                            t.get("isPresent") != Some(&Value::Bool(false))
                                && !matches!(
                                    t.get("health").and_then(Value::as_str).unwrap_or(""),
                                    "PortDisabled" | "NotJudged" | ""
                                )
                        })
                        .collect();
                    if judged.is_empty() {
                        return None;
                    }
                    let tripped: Vec<&str> = judged
                        .iter()
                        .filter(|t| {
                            let h = t.get("health").and_then(Value::as_str).unwrap_or("");
                            if check_on == extra_check_on::SNMP_TRANSCEIVER_ALARM {
                                h == "Alarm"
                            } else {
                                matches!(h, "Alarm" | "Warning")
                            }
                        })
                        .map(|t| {
                            t.get("interfaceName")
                                .and_then(Value::as_str)
                                .unwrap_or("transceiver")
                        })
                        .collect();
                    let any_tripped = !tripped.is_empty();
                    let msg = cmp_bool(check_on, Some(any_tripped), ft)?;
                    if any_tripped {
                        Some(format!("Transceiver {}: {msg}", tripped.join(", ")))
                    } else {
                        Some(msg)
                    }
                }
                extra_check_on::SNMP_TRANSCEIVER_READING => {
                    let kind = opts
                        .and_then(|o| o.get("transceiverReading"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let mut vals: Vec<(&str, f64)> = Vec::new();
                    for t in &in_scope {
                        if t.get("isPresent") == Some(&Value::Bool(false))
                            || t.get("health").and_then(Value::as_str) == Some("PortDisabled")
                        {
                            continue;
                        }
                        let iname = t
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .unwrap_or("transceiver");
                        if let Some(readings) = t
                            .get("measurements")
                            .and_then(|m| m.get(kind))
                            .and_then(|k| k.get("readings"))
                            .and_then(Value::as_array)
                        {
                            for r in readings {
                                if let Some(v) = r.get("value").and_then(Value::as_f64) {
                                    if v.is_finite() {
                                        vals.push((iname, v));
                                    }
                                }
                            }
                        }
                    }
                    if vals.is_empty() {
                        return None;
                    }
                    let pick_min = matches!(
                        ft,
                        filter_type::LESS_THAN | filter_type::LESS_THAN_OR_EQUAL_TO
                    );
                    let chosen = if pick_min {
                        vals.into_iter().min_by(|a, b| a.1.total_cmp(&b.1))?
                    } else {
                        vals.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?
                    };
                    cmp_num(check_on, Some(chosen.1), parse_float(threshold), ft)
                        .map(|res| format!("Transceiver {} ({kind}): {res}", chosen.0))
                }
                extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
                    let mut drops: Vec<(&str, f64)> = Vec::new();
                    for t in &in_scope {
                        if t.get("isPresent") == Some(&Value::Bool(false))
                            || t.get("health").and_then(Value::as_str) == Some("PortDisabled")
                        {
                            continue;
                        }
                        let iname = t
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .unwrap_or("transceiver");
                        let current_dbm = t
                            .pointer("/measurements/rxPower/readings")
                            .and_then(Value::as_array)
                            .and_then(|arr| {
                                arr.iter()
                                    .filter_map(|r| r.get("value").and_then(Value::as_f64))
                                    .min_by(|a, b| a.total_cmp(b))
                            });
                        let best_daily = t
                            .get("rxPowerHistory")
                            .and_then(Value::as_array)
                            .and_then(|hist| {
                                hist.iter()
                                    .filter_map(|d| {
                                        d.get("avgDbm")
                                            .or_else(|| d.get("averageDbm"))
                                            .or_else(|| d.get("value"))
                                            .and_then(Value::as_f64)
                                    })
                                    .max_by(|a, b| a.total_cmp(b))
                            });
                        if let (Some(curr), Some(best)) = (current_dbm, best_daily) {
                            drops.push((iname, best - curr));
                        }
                    }
                    let worst = drops.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
                    cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                        .map(|res| format!("Transceiver {}: {res}", worst.0))
                }
                _ => None,
            }
        }
        extra_check_on::SNMP_TRAP_RECEIVED => {
            let oid = trap
                .and_then(|t| t.get("trapOid"))
                .and_then(Value::as_str)
                .map(normalize_snmp_oid)?;
            let norm_threshold = threshold.map(|v| match v {
                Value::String(s) => Value::String(normalize_snmp_oid(s)),
                other => other.clone(),
            });
            cmp_str(check_on, &oid, norm_threshold.as_ref(), ft)
        }
        extra_check_on::SNMP_TRAP_VARBIND => {
            let varbinds = trap
                .and_then(|t| t.get("varbinds"))
                .and_then(Value::as_array)?;
            let target_oid = filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("oid"))
                .and_then(Value::as_str)
                .map(normalize_snmp_oid)
                .filter(|s| !s.is_empty());
            let matching_vbs: Vec<&Value> = varbinds
                .iter()
                .filter(|vb| {
                    let Some(ref scope) = target_oid else {
                        return true;
                    };
                    vb.get("oid").and_then(Value::as_str).is_some_and(|raw| {
                        let norm = normalize_snmp_oid(raw);
                        norm == *scope || norm.starts_with(&format!("{scope}."))
                    })
                })
                .collect();

            if ft == extra_filter_type::IS_EMPTY {
                let all_empty = matching_vbs.iter().all(|vb| {
                    vb.get("value")
                        .map(val_to_string)
                        .is_none_or(|s| s.trim().is_empty())
                });
                return all_empty.then(|| format!("{check_on} is empty."));
            }
            if ft == extra_filter_type::IS_NOT_EMPTY {
                let any_non_empty = matching_vbs.iter().any(|vb| {
                    vb.get("value")
                        .map(val_to_string)
                        .is_some_and(|s| !s.trim().is_empty())
                });
                return any_non_empty.then(|| format!("{check_on} is not empty."));
            }

            if matches!(ft, filter_type::NOT_EQUAL_TO | filter_type::NOT_CONTAINS) {
                if matching_vbs.is_empty() {
                    return None;
                }
                let positive_ft = if ft == filter_type::NOT_EQUAL_TO {
                    filter_type::EQUAL_TO
                } else {
                    filter_type::CONTAINS
                };
                let any_positive = matching_vbs.iter().any(|vb| {
                    vb.get("value")
                        .and_then(|val| {
                            cmp_str(check_on, &val_to_string(val), threshold, positive_ft)
                        })
                        .is_some()
                });
                return (!any_positive)
                    .then(|| format!("No matching {check_on} matched the excluded value."));
            }

            for vb in matching_vbs {
                if let Some(val) = vb.get("value") {
                    if let Some(res) = cmp_str(check_on, &val_to_string(val), threshold, ft) {
                        return Some(res);
                    }
                }
            }
            None
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::NETWORK_DEVICE,
                check_on = other,
                filter_type = ft,
                "unrecognized network device criteria filter; skipping"
            );
            None
        }
    }
}

// ============================================================================
// 10. Probe Status
// ============================================================================

fn judge_probe_status_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = parse_float(filter.get("value"));

    // Node's names (`ProbeStatusMonitorResponse`), then the ones this server once wrote.
    let count = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| response.get(*name).and_then(Value::as_f64))
    };
    let val = match check_on {
        extra_check_on::CONNECTED_PROBES => count(["connectedProbeCount", "connectedProbesCount"]),
        extra_check_on::DISCONNECTED_PROBES => {
            count(["disconnectedProbeCount", "disconnectedProbesCount"])
        }
        // An evaluation from before the count was kept: the probes behind, from its probes
        // (`ProbeStatusMonitorUtil.getBehindProbeCount`).
        extra_check_on::PROBES_BEHIND => {
            count(["behindProbeCount", "probesBehindCount"]).or_else(|| {
                response
                    .get("probes")
                    .and_then(Value::as_array)
                    .map(|probes| {
                        probes
                            .iter()
                            .filter(|probe| {
                                probe.get("isConnected") == Some(&Value::Bool(true))
                                    && probe.get("isBehind") == Some(&Value::Bool(true))
                            })
                            .count() as f64
                    })
            })
        }
        _ => None,
    };
    cmp_num(check_on, val, threshold, ft)
}

// ============================================================================
// 11. Telemetry & Infrastructure Monitors
// ============================================================================

fn is_anomaly_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::ANOMALOUSLY_HIGH
            | extra_filter_type::ANOMALOUSLY_LOW
            | extra_filter_type::ANOMALOUS
    )
}

fn is_forecast_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::FORECAST_ABOVE | extra_filter_type::FORECAST_BELOW
    )
}

fn judge_count_with_anomaly(
    subject: &str,
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let ft = text_of(filter, "filterType");
    if is_anomaly_filter_type(ft) {
        let baseline = parse_learned_baseline(response.get("countBaseline"))?;
        let anom_opts = filter
            .get("anomalyOptions")
            .or_else(|| filter.get("metricMonitorOptions"))
            .and_then(Value::as_object);
        let sensitivity = anom_opts
            .and_then(|o| o.get("sensitivity"))
            .and_then(Value::as_str);
        let method = anom_opts
            .and_then(|o| o.get("method"))
            .and_then(Value::as_str);
        let min_count = anom_opts
            .and_then(|o| o.get("minimumCount"))
            .and_then(|v| convert_to_number(Some(v)));
        return evaluate_count_anomaly(
            subject,
            count,
            &baseline,
            ft,
            sensitivity,
            method,
            min_count,
        );
    }
    cmp_num(subject, Some(count), parse_float(filter.get("value")), ft)
}

fn judge_log_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::LOG_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::LOGS,
            check_on,
            "unrecognized log monitor filter"
        );
        return None;
    }
    let count = response
        .get("logCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    judge_count_with_anomaly(check_on, count, response, filter)
}

fn judge_trace_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::SPAN_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::TRACES,
            check_on,
            "unrecognized trace monitor filter"
        );
        return None;
    }
    let count = response
        .get("spanCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    judge_count_with_anomaly(check_on, count, response, filter)
}

fn judge_exception_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let val = match check_on {
        extra_check_on::EXCEPTION_COUNT => response
            .get("exceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::NEW_EXCEPTION_COUNT => response
            .get("newExceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::REGRESSED_EXCEPTION_COUNT => response
            .get("regressedExceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::EXCEPTION_INCREASE_PERCENT => response
            .get("exceptionCountIncreasePercent")
            .and_then(Value::as_f64),
        extra_check_on::SESSIONS_WITH_EXCEPTIONS_PERCENT => response
            .get("sessionsWithExceptionsPercent")
            .and_then(Value::as_f64),
        extra_check_on::SESSION_COUNT => response
            .get("sessionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::INSTALLS_WITH_EXCEPTIONS_PERCENT => response
            .get("installsWithExceptionsPercent")
            .and_then(Value::as_f64),
        extra_check_on::INSTALL_COUNT => response
            .get("installCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        other => {
            tracing::warn!(
                monitor_type = monitor_type::EXCEPTIONS,
                check_on = other,
                "unrecognized exception monitor filter"
            );
            None
        }
    };
    if check_on == extra_check_on::EXCEPTION_COUNT && is_anomaly_filter_type(ft) {
        return judge_count_with_anomaly(check_on, val.unwrap_or(0.0), response, filter);
    }
    cmp_num(check_on, val, parse_float(filter.get("value")), ft)
}

fn judge_profile_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = parse_float(filter.get("value"));
    match check_on {
        extra_check_on::PROFILE_COUNT => cmp_num(
            check_on,
            Some(
                response
                    .get("profileCount")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
            ),
            threshold,
            ft,
        ),
        extra_check_on::PROFILE_FUNCTION_SHARE => {
            let sample_count = response
                .pointer("/functionShare/windowSampleCount")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if sample_count <= 0.0 {
                return None;
            }
            let share = response
                .pointer("/functionShare/sharePercent")
                .and_then(Value::as_f64);
            cmp_num(check_on, share, threshold, ft)
        }
        _ => None,
    }
}

fn judge_security_events_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::SECURITY_EVENT_COUNT {
        return None;
    }
    let count = response
        .get("securityEventCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    cmp_num(
        check_on,
        Some(count),
        parse_float(filter.get("value")),
        text_of(filter, "filterType"),
    )
}

fn judge_llm_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let val = match check_on {
        extra_check_on::LLM_BAD_ANSWER_PERCENT => response
            .get("llmBadAnswerPercent")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::LLM_BAD_ANSWER_COUNT => response
            .get("llmBadAnswerCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::LLM_ANSWER_COUNT => response
            .get("llmAnswerCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        _ => None,
    };
    cmp_num(
        check_on,
        val,
        parse_float(filter.get("value")),
        text_of(filter, "filterType"),
    )
}

struct MetricAliasMeta {
    index: Option<usize>,
    legend_unit: Option<String>,
    native_unit: Option<String>,
    query_aggregation_type: Option<String>,
}

fn resolve_metric_alias_meta(response: &Value, alias: Option<&str>) -> MetricAliasMeta {
    let query_configs = response
        .pointer("/metricViewConfig/queryConfigs")
        .and_then(Value::as_array);
    let formula_configs = response
        .pointer("/metricViewConfig/formulaConfigs")
        .and_then(Value::as_array);
    let results = response.get("metricResult").and_then(Value::as_array);
    let native_units = response
        .get("nativeUnitsByMetricName")
        .and_then(Value::as_object);

    let wanted = alias.map(|a| a.trim().trim_start_matches('$'));
    let mut index: Option<usize> = None;
    let mut legend_unit: Option<String> = None;
    let mut native_unit: Option<String> = None;
    let mut query_agg: Option<String> = None;

    if let Some(qcs) = query_configs {
        let q_idx = match wanted {
            Some(w) => qcs.iter().position(|c| {
                c.pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            }),
            None => (!qcs.is_empty()).then_some(0),
        };
        if let Some(i) = q_idx {
            index = Some(i);
            let qc = &qcs[i];
            legend_unit = qc
                .pointer("/metricAliasData/legendUnit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let metric_name = qc
                .pointer("/metricQueryData/filterData/metricName")
                .and_then(Value::as_str);
            native_unit = metric_name
                .and_then(|mn| native_units.and_then(|nu| nu.get(mn)))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            query_agg = qc
                .pointer("/metricQueryData/filterData/aggegationType")
                .or_else(|| qc.pointer("/metricQueryData/filterData/aggregationType"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }

    if index.is_none() {
        if let (Some(w), Some(fcs)) = (wanted, formula_configs) {
            let offset = query_configs.map_or(0, Vec::len);
            if let Some(fi) = fcs.iter().position(|f| {
                f.pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            }) {
                index = Some(offset + fi);
                legend_unit = fcs[fi]
                    .pointer("/metricAliasData/legendUnit")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
        }
    }

    if index.is_none() {
        if let (Some(w), Some(res)) = (wanted, results) {
            index = res.iter().position(|r| {
                r.get("alias")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            });
        }
    }

    MetricAliasMeta {
        index,
        legend_unit,
        native_unit,
        query_aggregation_type: query_agg,
    }
}

fn extract_metric_timestamped_points(
    response: &Value,
    target_index: Option<usize>,
) -> Vec<(Option<i64>, f64)> {
    let mut out = Vec::new();
    let Some(results) = response.get("metricResult").and_then(Value::as_array) else {
        if let Some(v) = response
            .get("value")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            out.push((None, v));
        }
        return out;
    };

    let slice: Vec<&Value> = match target_index.and_then(|i| results.get(i)) {
        Some(chosen) => vec![chosen],
        None => results.iter().take(1).collect(),
    };

    for item in slice {
        if let Some(data) = item.get("data").and_then(Value::as_array) {
            for pt in data {
                if let Some(v) = pt
                    .get("value")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                {
                    let ts_ms = pt.get("timestamp").and_then(|t| {
                        t.as_i64().or_else(|| {
                            t.as_str()
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .map(|dt| dt.timestamp_millis())
                        })
                    });
                    out.push((ts_ms, v));
                }
            }
        } else if let Some(vals) = item.get("values").and_then(Value::as_array) {
            for pt in vals {
                if let Some(v) = pt.as_f64().filter(|v| v.is_finite()) {
                    out.push((None, v));
                }
            }
        } else if let Some(v) = item
            .get("value")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            out.push((None, v));
        }
    }
    out
}

fn judge_metric_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::METRIC_VALUE {
        tracing::warn!(
            monitor_type = monitor_type::METRICS,
            check_on,
            "unrecognized metric monitor criteria filter; skipping"
        );
        return None;
    }
    let ft = text_of(filter, "filterType");
    let threshold = parse_float(filter.get("value"));
    let opts = filter
        .get("metricMonitorOptions")
        .and_then(Value::as_object);
    let alias = opts
        .and_then(|o| o.get("metricAlias"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Precedence (`MetricMonitorCriteria.ts:313-319`): evaluateOverTimeOptions overrides
    // metricMonitorOptions; default when unset is `"Any Value"` (NOT `"Average"`!).
    let agg_type = filter
        .get("evaluateOverTimeOptions")
        .and_then(|v| v.get("evaluateOverTimeType"))
        .and_then(Value::as_str)
        .or_else(|| {
            opts.and_then(|o| o.get("metricAggregationType"))
                .and_then(Value::as_str)
        })
        .unwrap_or("Any Value");
    let no_data_policy = opts
        .and_then(|o| o.get("onNoDataPolicy"))
        .and_then(Value::as_str)
        .unwrap_or("Ignore");

    let meta = resolve_metric_alias_meta(response, alias);
    let raw_points = extract_metric_timestamped_points(response, meta.index);

    // Data presence (`Is Empty` / `Is Not Empty`) MUST run BEFORE threshold parsing and
    // BEFORE `onNoDataPolicy` (`MonitorCriteriaInstance.ts:537, 2402`).
    if ft == extra_filter_type::IS_EMPTY {
        return raw_points.is_empty().then(|| {
            format!(
                "No data received for {} in the evaluation window.",
                alias.unwrap_or("metric")
            )
        });
    }
    if ft == extra_filter_type::IS_NOT_EMPTY {
        return (!raw_points.is_empty()).then(|| {
            format!(
                "{} sent {} value(s) in the evaluation window.",
                alias.unwrap_or("Metric"),
                raw_points.len()
            )
        });
    }

    // Unit conversion (`MetricMonitorCriteria.ts` + `MetricUnitUtil.ts`):
    // Fetch stage already converts native -> legendUnit when legendUnit is set (or raw if unset),
    // so sample_unit = legend_unit ?? native_unit; display_unit = thresholdUnit ?? sample_unit.
    let sample_unit = meta.legend_unit.as_deref().or(meta.native_unit.as_deref());
    let threshold_unit = opts
        .and_then(|o| o.get("thresholdUnit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let display_unit = threshold_unit.or(sample_unit);

    let converted_points: Vec<(Option<i64>, f64)> = raw_points
        .into_iter()
        .map(|(ts, v)| (ts, convert_metric_unit(v, sample_unit, display_unit)))
        .collect();
    let values: Vec<f64> = converted_points.iter().map(|(_, v)| *v).collect();

    if values.is_empty() {
        return match no_data_policy {
            "Trigger" => Some("No metric data received in the evaluation window.".to_string()),
            "Treat As Zero" => cmp_num(check_on, Some(0.0), threshold, ft),
            _ => None,
        };
    }

    // Window bounds (if present on response) for Forecast, Anomaly partial-bucket guard, and Coverage.
    let window_start_ms = response
        .pointer("/startAndEndDate/startValue")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    let window_end_ms = response
        .pointer("/startAndEndDate/endValue")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    // How long one data point stands for: the width of the time buckets the response was read
    // in (`dataPointIntervalMs`, `MetricWindowCoverage.getDataPointMs`).
    let bucket_ms = response
        .get("dataPointIntervalMs")
        .or_else(|| response.get("bucketSizeInMs"))
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0)
        .unwrap_or(60_000);

    // Anomaly conditions (`Anomalously High`, `Anomalously Low`, `Anomalous`).
    if is_anomaly_filter_type(ft) {
        let baseline_val = alias
            .and_then(|a| {
                response
                    .get("metricBaselinesByAlias")
                    .and_then(|m| m.get(a.trim_start_matches('$')))
            })
            .or_else(|| response.get("metricBaseline"));
        let baseline = parse_learned_baseline(baseline_val)?;
        let anom_opts = filter
            .get("anomalyOptions")
            .or_else(|| opts.and_then(|o| o.get("anomalyOptions")))
            .and_then(Value::as_object);
        let sensitivity = anom_opts
            .and_then(|o| o.get("sensitivity"))
            .or_else(|| opts.and_then(|o| o.get("anomalySensitivity")))
            .and_then(Value::as_str);
        let method = anom_opts
            .and_then(|o| o.get("method"))
            .or_else(|| opts.and_then(|o| o.get("anomalyMethod")))
            .and_then(Value::as_str);
        let min_count = anom_opts
            .and_then(|o| o.get("minimumCount"))
            .and_then(|v| convert_to_number(Some(v)));
        let baseline_scale = unit_conversion_factor(meta.native_unit.as_deref(), display_unit);
        let is_additive = matches!(
            meta.query_aggregation_type.as_deref(),
            Some("Sum") | Some("Count")
        );
        for (ts_opt, val) in &converted_points {
            let allow_low = if is_additive {
                match (ts_opt, window_start_ms, window_end_ms) {
                    (Some(ts), Some(ws), Some(we)) => *ts >= ws && (*ts + 2 * bucket_ms) <= we,
                    _ => true,
                }
            } else {
                true
            };
            if let Some(msg) = evaluate_anomaly_value(
                alias.unwrap_or(check_on),
                *val,
                &baseline,
                ft,
                sensitivity,
                method,
                min_count,
                allow_low,
                baseline_scale,
            ) {
                return Some(msg);
            }
        }
        return None;
    }

    // Forecast conditions (`Forecast Above`, `Forecast Below`).
    if is_forecast_filter_type(ft) {
        let th = threshold?;
        let horizon_hours = filter
            .get("forecastOptions")
            .and_then(|v| v.get("horizonInHours"))
            .or_else(|| opts.and_then(|o| o.get("forecastHorizonInHours")))
            .and_then(|v| convert_to_number(Some(v)))
            .unwrap_or(24.0);
        let timed: Vec<(i64, f64)> = converted_points
            .iter()
            .filter_map(|(ts, v)| ts.map(|t| (t, *v)))
            .collect();
        if timed.len() < 3 {
            return None;
        }
        let ws =
            window_start_ms.unwrap_or_else(|| timed.iter().map(|(t, _)| *t).min().unwrap_or(0));
        let we =
            window_end_ms.unwrap_or_else(|| timed.iter().map(|(t, _)| *t).max().unwrap_or(ws + 1));
        let freshness_ref = response
            .get("monitorNewestDataPointMs")
            .and_then(Value::as_i64)
            .unwrap_or(we);
        return evaluate_metric_forecast(
            alias.unwrap_or(check_on),
            &timed,
            ws,
            we,
            horizon_hours,
            th,
            ft,
            bucket_ms,
            freshness_ref,
        );
    }

    // MetricWindowCoverage check for `All Values` and `Average` when window bounds are known.
    if let (Some(ws), Some(we)) = (window_start_ms, window_end_ms) {
        let mut sorted_ts: Vec<i64> = converted_points.iter().filter_map(|(ts, _)| *ts).collect();
        if !sorted_ts.is_empty() {
            sorted_ts.sort_unstable();
            let already_in_effect =
                response.get("criteriaAlreadyInEffect") == Some(&Value::Bool(true));
            let monitor_iv = response.get("monitorIntervalMs").and_then(Value::as_i64);
            let freshness_ref = response
                .get("monitorNewestDataPointMs")
                .and_then(Value::as_i64)
                .unwrap_or(we);
            if !check_metric_window_coverage(
                agg_type,
                &sorted_ts,
                ws,
                we,
                bucket_ms,
                monitor_iv,
                freshness_ref,
                already_in_effect,
            ) {
                return None;
            }
        }
    }

    match agg_type {
        "All Values" => {
            let mut last_msg = None;
            for v in &values {
                let msg = cmp_num(check_on, Some(*v), threshold, ft)?;
                last_msg = Some(msg);
            }
            last_msg
        }
        "Any Value" => values
            .iter()
            .find_map(|v| cmp_num(check_on, Some(*v), threshold, ft)),
        "Sum" => {
            let sum: f64 = values.iter().sum();
            cmp_num(check_on, Some(sum), threshold, ft)
        }
        "Maximum Value" => {
            let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            cmp_num(check_on, Some(max), threshold, ft)
        }
        "Minimum Value" => {
            let min = values.iter().copied().fold(f64::INFINITY, f64::min);
            cmp_num(check_on, Some(min), threshold, ft)
        }
        "Average" => {
            let avg = values.iter().sum::<f64>() / (values.len() as f64);
            cmp_num(check_on, Some(avg), threshold, ft)
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::METRICS,
                aggregation_type = other,
                filter_type = ft,
                "unrecognized metric aggregation type; falling back to Any Value"
            );
            values
                .iter()
                .find_map(|v| cmp_num(check_on, Some(*v), threshold, ft))
        }
    }
}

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
}
