//! Read-only Windows WinRM / WMI (WS-Man) agentless host collector
//! (`packages/Probe/Utils/Host/WinRmHostCollector.ts` at `9d77202ce4e`).
//!
//! Security & operational invariants:
//! 1. Strictly read-only WS-Man WQL Enumerate/Pull queries against `root\cimv2`
//!    — never opens a remote shell, never invokes `cmd.exe` or `powershell.exe`.
//! 2. HTTPS (5986) by default with strict TLS certificate validation / SHA-256
//!    pinning BEFORE any credentials are sent.
//! 3. Single authentication attempt (Basic over HTTPS or NTLMv2 handshake on
//!    a keep-alive socket). HTTP 401 returns `AuthenticationFailed` immediately
//!    with zero retries so Active Directory accounts are never locked out.
//! 4. Emits standard OpenTelemetry host metrics (`system.*`, `process.*`,
//!    `windows.service.status`) identical to `otelcol-contrib` on Windows.
//! 5. Each part of a server is read by itself. What Windows does not give an account is left out
//!    and said in the summary's `warnings`; the rest is collected.

use crate::host::ntlm::{
    create_ntlm_type1_header, create_ntlm_type3_header, parse_ntlm_type2_headers, NtlmType3Params,
};
use crate::host::otlp::{
    build_host_otlp_metrics, HostCpuUtilizationSnapshot, HostDiskSnapshot, HostFilesystemSnapshot,
    HostMemorySnapshot, HostMetricsSnapshot, HostNetworkInterfaceSnapshot, HostProcessSnapshot,
    HostSwapSnapshot, HostWindowsServiceSnapshot,
};
use crate::host::tls::{
    HostHttpClient, HostHttpRequest, HostHttpResponse, HostTransportError, MappedHostError,
};
use crate::host::types::{
    HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob, HostCollectionOptions,
    HostCollectionProtocol, HostCollectionReport, HostCollectionSummary, HostConnectionTestJob,
    HostConnectionTestReport, HostCredentialAuthMethod, HostPresentedIdentity,
};
use crate::host::unread::{self, Part};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const WSMAN_PATH: &str = "/wsman";
const WSMAN_CONTENT_TYPE: &str = "application/soap+xml;charset=UTF-8";
const DEFAULT_MAX_PROCESSES: usize = 25;
const HARD_MAX_PROCESSES: usize = 100;
const MAX_PULL_PAGES: usize = 8;
/// The rows asked for in one page.
const PAGE_SIZE: usize = 512;

const CPU_WQL: &str = "SELECT Name, PercentProcessorTime, PercentUserTime, PercentPrivilegedTime, PercentIdleTime, PercentInterruptTime FROM Win32_PerfFormattedData_PerfOS_Processor WHERE Name='_Total'";
const SERVICES_WQL: &str = "SELECT Name, State, StartMode FROM Win32_Service";

/// What an account needs to read anything of a server.
const WMI_REFUSED: &str = r"Windows does not let this account read WMI. Add it to the group Remote Management Users, and allow it Enable Account and Remote Enable on the WMI namespace root\cimv2.";

/// How Windows says that an account may not have what it asks for: the name of the fault, its
/// words, and the numbers of Windows, of WMI and of WS-Management. The words are those of the
/// server's language, the name and the numbers are the same in each.
const REFUSALS: [&str; 19] = [
    "accessdenied",
    "access denied",
    "access is denied",
    r#"code="5""#,
    "0x80070005",
    "2147942405",
    "-2147024891",
    "0x80041003",
    "2147749891",
    "-2147217405",
    "0x80338104",
    "2150859012",
    "-2144108284",
    "0x80338105",
    "2150859013",
    "-2144108283",
    "0x80338106",
    "2150859014",
    "-2144108282",
];

/// One WMI object row mapped from property local-name to decoded string value.
pub type WmiRow = BTreeMap<String, String>;

#[derive(Debug)]
struct WinRmFailure {
    error_code: HostCollectionErrorCode,
    message: String,
    presented_identity: Option<Box<HostPresentedIdentity>>,
}

impl WinRmFailure {
    fn new(error_code: HostCollectionErrorCode, message: impl Into<String>) -> Self {
        Self {
            error_code,
            message: message.into(),
            presented_identity: None,
        }
    }

    /// What Windows answered in place of rows.
    fn from_windows(is_refused: bool, reason: String) -> Self {
        let error_code = if is_refused {
            HostCollectionErrorCode::PermissionDenied
        } else {
            HostCollectionErrorCode::ProtocolError
        };
        Self::new(error_code, reason)
    }

    fn from_transport(err: HostTransportError) -> Self {
        let mapped: MappedHostError = err.into_mapped();
        Self {
            error_code: mapped.error_code,
            message: mapped.error_message,
            presented_identity: mapped.presented_identity.map(Box::new),
        }
    }
}

fn escape_xml(value: &str) -> String {
    ou_config::escape::escape_xml(value)
}

/// The longest entity that is decoded, without its `&` and with its `;`: `#x10FFFF;`.
const MAX_ENTITY_LENGTH: usize = 9;

/// Decodes XML standard and numeric (`&#x...;`, `&#...;`) character entities.
pub fn decode_xml_entities(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let mut nearest = after.bytes().take(MAX_ENTITY_LENGTH);
        if let Some(semi) = nearest.position(|byte| byte == b';') {
            let entity = &after[..semi];
            let decoded_char = if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                if (1..=6).contains(&hex.len()) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else {
                    None
                }
            } else if let Some(dec) = entity.strip_prefix('#') {
                if (1..=7).contains(&dec.len()) {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            } else {
                match entity {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "amp" => Some('&'),
                    _ => None,
                }
            };
            if let Some(ch) = decoded_char {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn build_wsman_enumerate_envelope(endpoint_url: &str, wql: &str, max_elements: usize) -> String {
    let message_id = format!("uuid:{}", Uuid::new_v4());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration"><s:Header><a:To>{}</a:To><w:ResourceURI s:mustUnderstand="true">http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/*</w:ResourceURI><a:ReplyTo><a:Address s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo><a:Action s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/09/enumeration/Enumerate</a:Action><w:MaxEnvelopeSize s:mustUnderstand="true">512000</w:MaxEnvelopeSize><a:MessageID>{message_id}</a:MessageID><w:OperationTimeout>PT20S</w:OperationTimeout></s:Header><s:Body><n:Enumerate><w:OptimizeEnumeration/><w:MaxElements>{max_elements}</w:MaxElements><w:Filter Dialect="http://schemas.microsoft.com/wbem/wsman/1/WQL">{}</w:Filter></n:Enumerate></s:Body></s:Envelope>"#,
        escape_xml(endpoint_url),
        escape_xml(wql)
    )
}

fn build_wsman_pull_envelope(
    endpoint_url: &str,
    enumeration_context: &str,
    max_elements: usize,
) -> String {
    let message_id = format!("uuid:{}", Uuid::new_v4());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration"><s:Header><a:To>{}</a:To><w:ResourceURI s:mustUnderstand="true">http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/*</w:ResourceURI><a:ReplyTo><a:Address s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo><a:Action s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/09/enumeration/Pull</a:Action><w:MaxEnvelopeSize s:mustUnderstand="true">512000</w:MaxEnvelopeSize><a:MessageID>{message_id}</a:MessageID><w:OperationTimeout>PT20S</w:OperationTimeout></s:Header><s:Body><n:Pull><n:EnumerationContext>{}</n:EnumerationContext><n:MaxElements>{max_elements}</n:MaxElements></n:Pull></s:Body></s:Envelope>"#,
        escape_xml(endpoint_url),
        escape_xml(enumeration_context)
    )
}

fn strip_xml_namespace(tag_name: &str) -> &str {
    tag_name
        .split_once(':')
        .map_or(tag_name, |(_, local)| local)
}

fn find_tag_blocks(xml: &str, local_tag_name: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut cursor = 0usize;
    while cursor < xml.len() {
        let Some(rel_lt) = xml[cursor..].find('<') else {
            break;
        };
        let lt = cursor + rel_lt;
        let Some(rel_gt) = xml[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let tag_header = xml[lt + 1..gt].trim();

        if tag_header.starts_with('/') || tag_header.starts_with('?') || tag_header.starts_with('!')
        {
            cursor = gt + 1;
            continue;
        }
        let self_closing = tag_header.ends_with('/');
        let raw_name = tag_header
            .split(char::is_whitespace)
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let local_name = strip_xml_namespace(raw_name);
        if local_name != local_tag_name {
            cursor = gt + 1;
            continue;
        }
        if self_closing {
            results.push(String::new());
            cursor = gt + 1;
            continue;
        }
        let close_token = format!("</{raw_name}>");
        let Some(rel_close) = xml[gt + 1..].find(&close_token) else {
            cursor = gt + 1;
            continue;
        };
        let close_idx = gt + 1 + rel_close;
        results.push(xml[gt + 1..close_idx].to_string());
        cursor = close_idx + close_token.len();
    }
    results
}

fn parse_direct_child_properties(inner_xml: &str) -> WmiRow {
    let mut row = WmiRow::new();
    let mut cursor = 0usize;
    while cursor < inner_xml.len() {
        let Some(rel_lt) = inner_xml[cursor..].find('<') else {
            break;
        };
        let lt = cursor + rel_lt;
        let Some(rel_gt) = inner_xml[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let tag_header = inner_xml[lt + 1..gt].trim();
        if tag_header.starts_with('/') || tag_header.starts_with('?') || tag_header.starts_with('!')
        {
            cursor = gt + 1;
            continue;
        }
        let self_closing = tag_header.ends_with('/');
        let raw_name = tag_header
            .split(char::is_whitespace)
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let local_name = strip_xml_namespace(raw_name);
        if self_closing {
            cursor = gt + 1;
            continue;
        }
        let close_token = format!("</{raw_name}>");
        let Some(rel_close) = inner_xml[gt + 1..].find(&close_token) else {
            cursor = gt + 1;
            continue;
        };
        let close_idx = gt + 1 + rel_close;
        let body = &inner_xml[gt + 1..close_idx];
        if body.contains('<') {
            let dt_blocks = find_tag_blocks(body, "Datetime");
            if let Some(first) = dt_blocks
                .first()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                row.insert(local_name.to_string(), decode_xml_entities(first));
            }
        } else {
            row.insert(local_name.to_string(), decode_xml_entities(body.trim()));
        }
        cursor = close_idx + close_token.len();
    }
    row
}

/// One parsed page from a WS-Man `Enumerate` or `Pull` SOAP response.
#[derive(Debug, Clone)]
pub struct ParsedWsManPage {
    /// Decoded WMI rows in this page.
    pub rows: Vec<WmiRow>,
    /// Optional continuation context when `end_of_sequence == false`.
    pub enumeration_context: Option<String>,
    /// Whether `<EndOfSequence/>` was present.
    pub end_of_sequence: bool,
    /// Optional SOAP `<Fault>` text.
    pub fault_reason: Option<String>,
    /// Whether the fault says that this account may not have what it asked for.
    pub is_refused: bool,
}

/// Whether Windows says in this fault that an account may not have what it asked for.
fn is_refusal(fault: &str) -> bool {
    let fault = fault.to_ascii_lowercase();
    REFUSALS.iter().any(|refusal| fault.contains(refusal))
}

/// Parses a WS-Man XML response using a linear scanner (`parseWsManXmlResponse`).
pub fn parse_wsman_xml_response(xml: &str) -> ParsedWsManPage {
    let faults = find_tag_blocks(xml, "Fault");
    if let Some(fault_xml) = faults.first() {
        let texts = find_tag_blocks(fault_xml, "Text");
        let reason = texts
            .first()
            .map(|t| decode_xml_entities(t.trim()))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "WinRM SOAP Fault returned by host.".to_string());
        return ParsedWsManPage {
            rows: Vec::new(),
            enumeration_context: None,
            end_of_sequence: true,
            fault_reason: Some(reason),
            is_refused: is_refusal(fault_xml),
        };
    }

    let items_containers = find_tag_blocks(xml, "Items");
    let mut rows = Vec::new();
    for container in &items_containers {
        let mut cursor = 0usize;
        while cursor < container.len() {
            let Some(rel_lt) = container[cursor..].find('<') else {
                break;
            };
            let lt = cursor + rel_lt;
            let Some(rel_gt) = container[lt + 1..].find('>') else {
                break;
            };
            let gt = lt + 1 + rel_gt;
            let tag_header = container[lt + 1..gt].trim();
            if tag_header.starts_with('/')
                || tag_header.starts_with('?')
                || tag_header.starts_with('!')
            {
                cursor = gt + 1;
                continue;
            }
            let self_closing = tag_header.ends_with('/');
            let raw_name = tag_header
                .split(char::is_whitespace)
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if self_closing {
                cursor = gt + 1;
                continue;
            }
            let close_token = format!("</{raw_name}>");
            let Some(rel_close) = container[gt + 1..].find(&close_token) else {
                break;
            };
            let close_idx = gt + 1 + rel_close;
            let item_body = &container[gt + 1..close_idx];
            let parsed_row = parse_direct_child_properties(item_body);
            if !parsed_row.is_empty() {
                rows.push(parsed_row);
            }
            cursor = close_idx + close_token.len();
        }
    }

    let end_of_sequence = !find_tag_blocks(xml, "EndOfSequence").is_empty();
    let ctx_blocks = find_tag_blocks(xml, "EnumerationContext");
    let enumeration_context = if !end_of_sequence {
        ctx_blocks
            .first()
            .map(|s| decode_xml_entities(s.trim()))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    ParsedWsManPage {
        rows,
        enumeration_context,
        end_of_sequence,
        fault_reason: None,
        is_refused: false,
    }
}

/// Parses an ISO-8601 or WMI CIM datetime (`YYYYMMDDHHMMSS.ffffff±OOO`) to Unix milliseconds.
pub fn parse_wmi_datetime_to_ms(value: Option<&str>) -> Option<i64> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 11 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[10] == b'T' {
        return DateTime::parse_from_rfc3339(trimmed)
            .ok()
            .map(|dt| dt.timestamp_millis());
    }
    // WMI CIM datetime: 25 chars `YYYYMMDDHHMMSS.ffffff±OOO`
    let bytes = trimmed.as_bytes();
    if !trimmed.is_ascii()
        || bytes.len() != 25
        || bytes[14] != b'.'
        || (bytes[21] != b'+' && bytes[21] != b'-')
    {
        return None;
    }
    let year: i32 = trimmed[0..4].parse().ok()?;
    let month: u32 = trimmed[4..6].parse().ok()?;
    let day: u32 = trimmed[6..8].parse().ok()?;
    let hour: u32 = trimmed[8..10].parse().ok()?;
    let minute: u32 = trimmed[10..12].parse().ok()?;
    let second: u32 = trimmed[12..14].parse().ok()?;
    let _micros: u32 = trimmed[15..21].parse().ok()?;
    let tz_mins: i64 = trimmed[22..25].parse().ok()?;
    let sign: i64 = if bytes[21] == b'-' { -1 } else { 1 };

    let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, second)?;
    let utc_ms = naive.and_utc().timestamp_millis() - sign * tz_mins * 60 * 1000;
    Some(utc_ms)
}

/// Maps Windows `Win32_Service.State` to Win32 `SERVICE_STATUS.dwCurrentState` (`1..=7`).
pub fn map_windows_service_state_code(state: Option<&str>) -> u8 {
    match state.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "stopped" => 1,
        "start pending" => 2,
        "stop pending" => 3,
        "running" => 4,
        "continue pending" => 5,
        "pause pending" => 6,
        "paused" => 7,
        _ => 1,
    }
}

/// Maps Windows `Win32_Service.StartMode` to OTel `startup_mode`.
pub fn map_windows_service_start_mode(mode: Option<&str>) -> Option<String> {
    match mode.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "auto" | "automatic" => Some("auto_start".to_string()),
        "manual" => Some("demand_start".to_string()),
        "disabled" => Some("disabled".to_string()),
        "boot" => Some("boot_start".to_string()),
        "system" => Some("system_start".to_string()),
        _ => None,
    }
}

fn read_num(row: Option<&WmiRow>, key: &str) -> Option<f64> {
    let raw = row?.get(key)?;
    if raw.is_empty() {
        return None;
    }
    raw.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Collected WMI query tables from a WinRM session.
#[derive(Debug, Default)]
pub struct WinRmCollectedWmiData {
    /// `Win32_OperatingSystem` rows.
    pub os_rows: Vec<WmiRow>,
    /// `Win32_ComputerSystem` rows.
    pub computer_rows: Vec<WmiRow>,
    /// `Win32_PerfFormattedData_PerfOS_Processor` rows.
    pub cpu_rows: Vec<WmiRow>,
    /// `Win32_LogicalDisk` rows.
    pub logical_disk_rows: Vec<WmiRow>,
    /// `Win32_PerfRawData_Tcpip_NetworkInterface` rows.
    pub network_rows: Vec<WmiRow>,
    /// `Win32_PerfRawData_PerfDisk_LogicalDisk` rows.
    pub disk_io_rows: Vec<WmiRow>,
    /// `Win32_Service` rows.
    pub service_rows: Vec<WmiRow>,
    /// `Win32_PerfFormattedData_PerfProc_Process` rows.
    pub process_rows: Vec<WmiRow>,
}

/// Converts collected WMI tables into [`HostMetricsSnapshot`] + [`HostCollectionSummary`]
/// (`buildWinRmHostSnapshot`).
pub fn build_winrm_host_snapshot(
    data: &WinRmCollectedWmiData,
    host_identifier: &str,
    collected_at_ms: i64,
    options: &HostCollectionOptions,
) -> (HostMetricsSnapshot, HostCollectionSummary) {
    let os_row = data.os_rows.first();
    let comp_row = data.computer_rows.first();
    let cpu_row = data.cpu_rows.first();

    // The whole host name, which a collector on the server sends as `host.name`. `CSName` and
    // `Name` are its NetBIOS name: the first 15 characters.
    let named = |row: Option<&WmiRow>, column: &str| {
        row.and_then(|r| r.get(column))
            .filter(|s| !s.is_empty())
            .cloned()
    };
    let hostname = named(comp_row, "DNSHostName")
        .or_else(|| named(os_row, "CSName"))
        .or_else(|| named(comp_row, "Name"));
    let os_description = os_row
        .and_then(|r| r.get("Caption"))
        .filter(|s| !s.is_empty())
        .cloned();
    let os_version = os_row
        .and_then(|r| r.get("Version"))
        .filter(|s| !s.is_empty())
        .cloned();
    let arch = os_row
        .and_then(|r| r.get("OSArchitecture"))
        .filter(|s| !s.is_empty())
        .map(|raw| {
            let lower = raw.to_ascii_lowercase();
            if lower.contains("64") {
                "amd64".to_string()
            } else if lower.contains("arm") {
                "arm64".to_string()
            } else {
                raw.clone()
            }
        });

    let cpu_cores = read_num(comp_row, "NumberOfLogicalProcessors");
    let (cpu_utilization, memory, swap) = extract_winrm_cpu_and_memory(os_row, cpu_row);

    // Uptime
    let boot_ms = parse_wmi_datetime_to_ms(
        os_row
            .and_then(|r| r.get("LastBootUpTime"))
            .map(String::as_str),
    );
    let local_ms = parse_wmi_datetime_to_ms(
        os_row
            .and_then(|r| r.get("LocalDateTime"))
            .map(String::as_str),
    );
    let uptime_seconds = boot_ms.and_then(|b| {
        let ref_ms = local_ms.unwrap_or(collected_at_ms);
        (ref_ms >= b).then_some(((ref_ms - b) / 1000) as f64)
    });

    let filesystems = extract_winrm_filesystems(&data.logical_disk_rows, options);
    let (network_interfaces, disks) = extract_winrm_network_and_disks(data, collected_at_ms);

    // Process count
    let mut process_counts_by_status = BTreeMap::new();
    if let Some(n) = read_num(os_row, "NumberOfProcesses").filter(|n| *n > 0.0) {
        process_counts_by_status.insert("running".to_string(), n.round() as u64);
    }

    let (windows_services, processes) =
        extract_winrm_services_and_processes(data, cpu_cores, options);

    let cpu_percent = cpu_utilization
        .as_ref()
        .map(|c| ((c.user + c.system) * 1000.0).round() / 10.0);
    let (total_memory_bytes, memory_percent) = match &memory {
        Some(m) if m.total_bytes > 0.0 => (
            Some(m.total_bytes.round() as u64),
            Some(((m.used_bytes / m.total_bytes) * 1000.0).round() / 10.0),
        ),
        _ => (None, None),
    };

    let summary = HostCollectionSummary {
        hostname,
        os_type: Some("windows".to_string()),
        os_description: os_description.clone(),
        os_version: os_version.clone(),
        arch: arch.clone(),
        cpu_cores: cpu_cores.map(|c| c.round().max(0.0) as u64),
        cpu_percent,
        memory_percent,
        total_memory_bytes,
        filesystem_count: Some(filesystems.len()),
        service_count: Some(windows_services.len()),
        ..HostCollectionSummary::default()
    };

    let snapshot = HostMetricsSnapshot {
        host_identifier: host_identifier.to_string(),
        collected_at_ms,
        protocol: HostCollectionProtocol::WinRm,
        os_type: Some("windows".to_string()),
        os_description,
        os_version,
        arch,
        ip_addresses: Vec::new(),
        cpu_cores,
        cpu_utilization,
        memory,
        swap,
        load_average: None,
        uptime_seconds,
        filesystems,
        network_interfaces,
        disks,
        process_counts_by_status,
        processes,
        systemd_units: Vec::new(),
        windows_services,
        hardware_metrics: Vec::new(),
        extra_resource_attributes: BTreeMap::new(),
    };

    (snapshot, summary)
}

fn extract_winrm_cpu_and_memory(
    os_row: Option<&WmiRow>,
    cpu_row: Option<&WmiRow>,
) -> (
    Option<HostCpuUtilizationSnapshot>,
    Option<HostMemorySnapshot>,
    Option<HostSwapSnapshot>,
) {
    let cpu_utilization = cpu_row.and_then(|row| {
        let user_pct = read_num(Some(row), "PercentUserTime");
        let priv_pct = read_num(Some(row), "PercentPrivilegedTime");
        let idle_pct = read_num(Some(row), "PercentIdleTime");
        let interrupt_pct = read_num(Some(row), "PercentInterruptTime");
        let proc_pct = read_num(Some(row), "PercentProcessorTime");
        if user_pct.is_none() && priv_pct.is_none() && proc_pct.is_none() {
            return None;
        }
        let user = (user_pct.or(proc_pct).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let system = (priv_pct.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let idle = match idle_pct {
            Some(i) => (i / 100.0).clamp(0.0, 1.0),
            None => (1.0 - user - system).max(0.0),
        };
        Some(HostCpuUtilizationSnapshot {
            user,
            system,
            idle,
            wait: None,
            nice: None,
            steal: None,
            interrupt: interrupt_pct.map(|i| (i / 100.0).clamp(0.0, 1.0)),
        })
    });

    // Memory (Win32_OperatingSystem reports KB)
    let total_mem_kb = read_num(os_row, "TotalVisibleMemorySize");
    let free_mem_kb = read_num(os_row, "FreePhysicalMemory");
    let memory = total_mem_kb.filter(|k| *k > 0.0).map(|total_kb| {
        let total_bytes = total_kb * 1024.0;
        let free_bytes = (free_mem_kb.unwrap_or(0.0) * 1024.0).min(total_bytes);
        let used_bytes = (total_bytes - free_bytes).max(0.0);
        HostMemorySnapshot {
            total_bytes,
            used_bytes,
            free_bytes,
            inactive_bytes: None,
            cached_bytes: None,
            buffered_bytes: None,
            slab_reclaimable_bytes: None,
            slab_unreclaimable_bytes: None,
        }
    });

    // Pagefile / swap derived from Virtual - Visible physical memory
    let total_virt_kb = read_num(os_row, "TotalVirtualMemorySize");
    let free_virt_kb = read_num(os_row, "FreeVirtualMemory");
    let swap = match (total_virt_kb, total_mem_kb) {
        (Some(tv), Some(tm)) if tv > tm => {
            let swap_total_bytes = (tv - tm) * 1024.0;
            let swap_free_bytes = ((free_virt_kb.unwrap_or(0.0) - free_mem_kb.unwrap_or(0.0))
                * 1024.0)
                .max(0.0)
                .min(swap_total_bytes);
            let swap_used_bytes = (swap_total_bytes - swap_free_bytes).max(0.0);
            Some(HostSwapSnapshot {
                used_bytes: swap_used_bytes,
                free_bytes: swap_free_bytes,
                device: Some("pagefile".to_string()),
            })
        }
        _ => None,
    };

    (cpu_utilization, memory, swap)
}

fn extract_winrm_filesystems(
    logical_disk_rows: &[WmiRow],
    options: &HostCollectionOptions,
) -> Vec<HostFilesystemSnapshot> {
    let include_set: Option<HashSet<&str>> = options
        .include_mountpoints
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(String::as_str).collect());
    let exclude_set: HashSet<&str> = options
        .exclude_mountpoints
        .as_ref()
        .map(|v| v.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut filesystems = Vec::new();
    for row in logical_disk_rows {
        let drive_id = row.get("DeviceID").map(|s| s.trim()).unwrap_or("");
        let Some(total_bytes) = read_num(Some(row), "Size").filter(|s| *s > 0.0) else {
            continue;
        };
        let Some(free_bytes) = read_num(Some(row), "FreeSpace") else {
            continue;
        };
        if drive_id.is_empty() || exclude_set.contains(drive_id) {
            continue;
        }
        if include_set
            .as_ref()
            .is_some_and(|inc| !inc.contains(drive_id))
        {
            continue;
        }
        let used_bytes = (total_bytes - free_bytes).max(0.0);
        filesystems.push(HostFilesystemSnapshot {
            mountpoint: drive_id.to_string(),
            device: drive_id.to_string(),
            fs_type: row.get("FileSystem").filter(|s| !s.is_empty()).cloned(),
            total_bytes,
            used_bytes,
            free_bytes,
            inodes_used: None,
            inodes_free: None,
        });
    }
    filesystems
}

fn extract_winrm_network_and_disks(
    data: &WinRmCollectedWmiData,
    collected_at_ms: i64,
) -> (Vec<HostNetworkInterfaceSnapshot>, Vec<HostDiskSnapshot>) {
    let mut network_interfaces = Vec::new();
    for row in &data.network_rows {
        let name = row.get("Name").map(|s| s.trim()).unwrap_or("");
        let (Some(rx), Some(tx)) = (
            read_num(Some(row), "BytesReceivedPersec"),
            read_num(Some(row), "BytesSentPersec"),
        ) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        network_interfaces.push(HostNetworkInterfaceSnapshot {
            device: name.to_string(),
            receive_bytes: rx,
            transmit_bytes: tx,
            start_time_ms: Some(collected_at_ms),
        });
    }

    let mut disks = Vec::new();
    for row in &data.disk_io_rows {
        let name = row.get("Name").map(|s| s.trim()).unwrap_or("");
        if name.is_empty() || name == "_Total" {
            continue;
        }
        let (Some(r), Some(w)) = (
            read_num(Some(row), "DiskReadBytesPersec"),
            read_num(Some(row), "DiskWriteBytesPersec"),
        ) else {
            continue;
        };
        disks.push(HostDiskSnapshot {
            device: name.to_string(),
            read_bytes: r,
            write_bytes: w,
            start_time_ms: Some(collected_at_ms),
        });
    }

    (network_interfaces, disks)
}

fn extract_winrm_services_and_processes(
    data: &WinRmCollectedWmiData,
    cpu_cores: Option<f64>,
    options: &HostCollectionOptions,
) -> (Vec<HostWindowsServiceSnapshot>, Vec<HostProcessSnapshot>) {
    let mut windows_services = Vec::new();
    for row in &data.service_rows {
        let name = row.get("Name").map(|s| s.trim()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        windows_services.push(HostWindowsServiceSnapshot {
            name: name.to_string(),
            status_code: map_windows_service_state_code(row.get("State").map(String::as_str)),
            startup_mode: map_windows_service_start_mode(row.get("StartMode").map(String::as_str)),
        });
    }

    let effective_cores = cpu_cores.unwrap_or(1.0).max(1.0);
    let max_procs = options
        .max_processes
        .unwrap_or(DEFAULT_MAX_PROCESSES)
        .clamp(1, HARD_MAX_PROCESSES);
    let mut processes: Vec<HostProcessSnapshot> = data
        .process_rows
        .iter()
        .filter(|row| {
            let name = row.get("Name").map(|s| s.trim()).unwrap_or("");
            !name.is_empty() && name != "_Total" && name != "Idle"
        })
        .map(|row| {
            let pcpu = read_num(Some(row), "PercentProcessorTime").unwrap_or(0.0);
            let rss = read_num(Some(row), "WorkingSetPrivate").filter(|r| *r >= 0.0);
            HostProcessSnapshot {
                pid: row
                    .get("IDProcess")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("0")
                    .to_string(),
                executable_name: row.get("Name").map(|s| s.trim()).unwrap_or("").to_string(),
                command: None,
                owner: None,
                cpu_utilization: Some((pcpu / (100.0 * effective_cores)).clamp(0.0, 1.0)),
                memory_rss_bytes: rss.map(f64::round),
            }
        })
        .collect();
    processes.sort_by(|a, b| {
        b.cpu_utilization
            .unwrap_or(0.0)
            .total_cmp(&a.cpu_utilization.unwrap_or(0.0))
    });
    processes.truncate(max_procs);

    (windows_services, processes)
}

/// What is said of a part that Windows gives only to some of the accounts it lets in.
fn windows_refusal(part: Part) -> Option<&'static str> {
    match part {
        Part::Services => Some(unread::WINDOWS_SERVICES),
        Part::CpuUsage | Part::NetworkTraffic | Part::DiskActivity | Part::Processes => {
            Some(unread::WINDOWS_COUNTERS)
        }
        Part::Computer | Part::Memory | Part::LoadAverage | Part::Uptime | Part::Disks => None,
    }
}

/// What an answer without a fault still lacks. Windows leaves out of its lists what an account may
/// not see, and no server is without counters or services: the one that answered the probe is
/// among them.
fn missing_in(part: Part, rows: &[WmiRow]) -> Option<&'static str> {
    if rows.is_empty() {
        return windows_refusal(part);
    }
    let answers_the_probe = |row: &WmiRow| {
        row.get("Name")
            .is_some_and(|name| name.eq_ignore_ascii_case("WinRM"))
    };
    (part == Part::Services && !rows.iter().any(answers_the_probe))
        .then_some(unread::SOME_WINDOWS_SERVICES)
}

struct WinRmSession<'a> {
    client: &'a dyn HostHttpClient,
    endpoint_url: String,
    credentials: &'a HostCollectionCredentials,
    now: &'a (dyn Fn() -> DateTime<Utc> + Send + Sync),
    ntlm_authenticated: bool,
    /// What could not be read, and why.
    left_out: Vec<String>,
}

impl<'a> WinRmSession<'a> {
    fn new(
        client: &'a dyn HostHttpClient,
        address: &str,
        port: u16,
        use_tls: bool,
        credentials: &'a HostCollectionCredentials,
        now: &'a (dyn Fn() -> DateTime<Utc> + Send + Sync),
    ) -> Self {
        let scheme = if use_tls { "https" } else { "http" };
        Self {
            client,
            endpoint_url: format!("{scheme}://{address}:{port}{WSMAN_PATH}"),
            credentials,
            now,
            ntlm_authenticated: false,
            left_out: Vec::new(),
        }
    }

    fn basic_auth_header(&self) -> String {
        let raw = format!(
            "{}:{}",
            self.credentials.username.as_deref().unwrap_or(""),
            self.credentials.password.as_deref().unwrap_or("")
        );
        format!("Basic {}", STANDARD.encode(raw.as_bytes()))
    }

    async fn post_soap(&mut self, soap_body: &str) -> Result<String, WinRmFailure> {
        if self.credentials.auth_method == HostCredentialAuthMethod::WinRmBasic {
            let mut headers = BTreeMap::new();
            headers.insert("Content-Type".to_string(), WSMAN_CONTENT_TYPE.to_string());
            headers.insert("Authorization".to_string(), self.basic_auth_header());
            let response = self
                .client
                .request(HostHttpRequest {
                    method: "POST".to_string(),
                    path: WSMAN_PATH.to_string(),
                    headers,
                    body: Some(soap_body.to_string()),
                })
                .await
                .map_err(WinRmFailure::from_transport)?;
            return self.validate_soap_http_response(&response);
        }

        if self.credentials.auth_method != HostCredentialAuthMethod::WinRmNtlm {
            return Err(WinRmFailure::new(
                HostCollectionErrorCode::AuthenticationFailed,
                format!(
                    "Unsupported WinRM auth method: {}.",
                    self.credentials.auth_method.as_str()
                ),
            ));
        }

        if self.ntlm_authenticated {
            let mut headers = BTreeMap::new();
            headers.insert("Content-Type".to_string(), WSMAN_CONTENT_TYPE.to_string());
            let direct = self
                .client
                .request(HostHttpRequest {
                    method: "POST".to_string(),
                    path: WSMAN_PATH.to_string(),
                    headers,
                    body: Some(soap_body.to_string()),
                })
                .await
                .map_err(WinRmFailure::from_transport)?;
            if direct.status_code != 401 {
                return self.validate_soap_http_response(&direct);
            }
            self.ntlm_authenticated = false;
        }

        // Step 1: NTLM Type 1 Negotiate (no credentials sent).
        let mut t1_headers = BTreeMap::new();
        t1_headers.insert("Content-Type".to_string(), WSMAN_CONTENT_TYPE.to_string());
        t1_headers.insert(
            "Authorization".to_string(),
            create_ntlm_type1_header(self.credentials.win_rm_domain.as_deref(), None),
        );
        let type1_res = self
            .client
            .request(HostHttpRequest {
                method: "POST".to_string(),
                path: WSMAN_PATH.to_string(),
                headers: t1_headers,
                body: Some(String::new()),
            })
            .await
            .map_err(WinRmFailure::from_transport)?;

        if type1_res.status_code != 401 {
            return self.validate_soap_http_response(&type1_res);
        }

        let www_auth = type1_res
            .headers
            .get("www-authenticate")
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let Some(challenge) = parse_ntlm_type2_headers(www_auth) else {
            return Err(WinRmFailure::new(
                HostCollectionErrorCode::AuthenticationFailed,
                r#"Windows WinRM server did not advertise an NTLM challenge. Verify NTLM auth is enabled on the WinRM service (`winrm set winrm/config/service/auth @{Negotiate="true"}`)."#,
            ));
        };

        // Step 2: Single NTLM Type 3 Authenticate on the same keep-alive socket.
        let type3_header = create_ntlm_type3_header(&NtlmType3Params {
            username: self.credentials.username.as_deref().unwrap_or(""),
            password: self.credentials.password.as_deref().unwrap_or(""),
            domain: self.credentials.win_rm_domain.as_deref(),
            workstation: None,
            challenge: &challenge,
            client_challenge: None,
            now_ms: (self.now)().timestamp_millis(),
        });

        let mut t3_headers = BTreeMap::new();
        t3_headers.insert("Content-Type".to_string(), WSMAN_CONTENT_TYPE.to_string());
        t3_headers.insert("Authorization".to_string(), type3_header);
        let type3_res = self
            .client
            .request(HostHttpRequest {
                method: "POST".to_string(),
                path: WSMAN_PATH.to_string(),
                headers: t3_headers,
                body: Some(soap_body.to_string()),
            })
            .await
            .map_err(WinRmFailure::from_transport)?;

        // An account that is refused what it asked for was let in all the same.
        self.ntlm_authenticated = type3_res.status_code != 401;
        self.validate_soap_http_response(&type3_res)
    }

    fn validate_soap_http_response(&self, res: &HostHttpResponse) -> Result<String, WinRmFailure> {
        if res.status_code == 401 {
            return Err(WinRmFailure::new(
                HostCollectionErrorCode::AuthenticationFailed,
                "WinRM authentication was rejected by the Windows host (HTTP 401). Polling has been paused to prevent Active Directory account lockout. Check the username, domain, or password and click Try again.",
            ));
        }
        if (400..600).contains(&res.status_code) {
            let is_refused = res.status_code == 403 || is_refusal(&res.body);
            let reason = parse_wsman_xml_response(&res.body)
                .fault_reason
                .unwrap_or_else(|| format!("WinRM returned HTTP {}.", res.status_code));
            return Err(WinRmFailure::from_windows(is_refused, reason));
        }
        Ok(res.body.clone())
    }

    /// The rows Windows gives, and what ended them early, if anything did.
    async fn query_wql(&mut self, wql: &str) -> (Vec<WmiRow>, Option<WinRmFailure>) {
        let mut rows = Vec::new();
        let mut envelope = build_wsman_enumerate_envelope(&self.endpoint_url, wql, PAGE_SIZE);
        for _ in 0..MAX_PULL_PAGES {
            let page = match self.post_soap(&envelope).await {
                Ok(xml) => parse_wsman_xml_response(&xml),
                Err(failure) => return (rows, Some(failure)),
            };
            if let Some(reason) = page.fault_reason {
                let failure = WinRmFailure::from_windows(page.is_refused, reason);
                return (rows, Some(failure));
            }
            rows.extend(page.rows);
            let Some(context) = page.enumeration_context else {
                break;
            };
            envelope = build_wsman_pull_envelope(&self.endpoint_url, &context, PAGE_SIZE);
        }
        (rows, None)
    }

    /// Reads what a collection and a test begin with. An account that is refused this may read
    /// nothing of the server.
    async fn read_system(&mut self, wql: &str) -> Result<Vec<WmiRow>, WinRmFailure> {
        let (rows, failure) = self.query_wql(wql).await;
        let Some(mut failure) = failure else {
            return Ok(rows);
        };
        if failure.error_code == HostCollectionErrorCode::PermissionDenied {
            failure.message = format!("{WMI_REFUSED} Windows said: {}", failure.message);
        }
        Err(failure)
    }

    /// Reads one part of the server. What is not given is left out and said; only a password that
    /// is no longer taken ends the rest, as more tries would lock the account.
    async fn read_part(&mut self, part: Part, wql: &str) -> Result<Vec<WmiRow>, WinRmFailure> {
        let (rows, failure) = self.query_wql(wql).await;
        let missing = match (failure, windows_refusal(part)) {
            (None, _) => missing_in(part, &rows).map(str::to_string),
            (Some(failure), _)
                if failure.error_code == HostCollectionErrorCode::AuthenticationFailed =>
            {
                return Err(failure);
            }
            (Some(failure), Some(refusal))
                if failure.error_code == HostCollectionErrorCode::PermissionDenied =>
            {
                Some(refusal.to_string())
            }
            (Some(failure), _) => Some(part.missing_because(&failure.message)),
        };
        if let Some(missing) = missing {
            if !self.left_out.contains(&missing) {
                self.left_out.push(missing);
            }
        }
        Ok(rows)
    }

    /// What could not be read, for the summary.
    fn warnings(self) -> Option<Vec<String>> {
        (!self.left_out.is_empty()).then_some(self.left_out)
    }
}

/// Runs a full read-only WinRM / WMI collection (`WinRmHostCollector.collect`).
pub async fn collect_winrm_host<F, Fut>(
    job: &HostCollectionJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostCollectionReport
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    let started_at = now();
    let res = collect_winrm_inner(job, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok((resource_metrics, summary)) => HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: true,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: Some(resource_metrics),
            summary: Some(summary),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Err(failure) => HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: false,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: None,
            summary: None,
            error_code: Some(failure.error_code),
            error_message: Some(failure.message),
            presented_identity: failure.presented_identity.map(|id| *id),
        },
    }
}

async fn collect_winrm_inner<F, Fut>(
    job: &HostCollectionJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<(Vec<Value>, HostCollectionSummary), WinRmFailure>
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    if job
        .credentials
        .username
        .as_deref()
        .is_none_or(str::is_empty)
        || job
            .credentials
            .password
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(WinRmFailure::new(
            HostCollectionErrorCode::AuthenticationFailed,
            "WinRM requires both a username and password.",
        ));
    }

    let client = create_client(
        &job.address,
        job.port,
        job.use_tls,
        job.trusted_identity_fingerprint.as_deref(),
    )
    .await
    .map_err(WinRmFailure::from_transport)?;

    let mut session = WinRmSession::new(
        client.as_ref(),
        &job.address,
        job.port,
        job.use_tls,
        &job.credentials,
        now,
    );

    let os_rows = session
        .read_system("SELECT Caption, Version, TotalVisibleMemorySize, FreePhysicalMemory, TotalVirtualMemorySize, FreeVirtualMemory, LastBootUpTime, LocalDateTime, NumberOfProcesses, OSArchitecture, CSName FROM Win32_OperatingSystem")
        .await?;
    let computer_rows = session
        .read_part(Part::Computer, "SELECT Name, DNSHostName, Domain, NumberOfLogicalProcessors, TotalPhysicalMemory FROM Win32_ComputerSystem")
        .await?;
    let cpu_rows = session.read_part(Part::CpuUsage, CPU_WQL).await?;
    let logical_disk_rows = session
        .read_part(Part::Disks, "SELECT DeviceID, VolumeName, FileSystem, Size, FreeSpace, DriveType FROM Win32_LogicalDisk WHERE DriveType=3")
        .await?;
    let network_rows = session
        .read_part(Part::NetworkTraffic, "SELECT Name, BytesReceivedPersec, BytesSentPersec FROM Win32_PerfRawData_Tcpip_NetworkInterface")
        .await?;
    let disk_io_rows = session
        .read_part(Part::DiskActivity, "SELECT Name, DiskReadBytesPersec, DiskWriteBytesPersec FROM Win32_PerfRawData_PerfDisk_LogicalDisk")
        .await?;
    let service_rows = if job.options.collect_services != Some(false) {
        session.read_part(Part::Services, SERVICES_WQL).await?
    } else {
        Vec::new()
    };
    let process_rows = if job.options.collect_processes == Some(true) {
        session
            .read_part(Part::Processes, "SELECT IDProcess, Name, PercentProcessorTime, WorkingSetPrivate FROM Win32_PerfFormattedData_PerfProc_Process")
            .await?
    } else {
        Vec::new()
    };

    let finished_at_ms = now().timestamp_millis();
    let (snapshot, mut summary) = build_winrm_host_snapshot(
        &WinRmCollectedWmiData {
            os_rows,
            computer_rows,
            cpu_rows,
            logical_disk_rows,
            network_rows,
            disk_io_rows,
            service_rows,
            process_rows,
        },
        &job.host_identifier,
        finished_at_ms,
        &job.options,
    );

    let built = build_host_otlp_metrics(&snapshot);
    summary.resource_count = Some(built.resource_count);
    summary.datapoint_count = Some(built.datapoint_count);
    summary.warnings = session.warnings();
    Ok((built.resource_metrics, summary))
}

/// Runs a lightweight WinRM / WMI connection test (`WinRmHostCollector.test`).
pub async fn test_winrm_host<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostConnectionTestReport
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    let started_at = now();
    let res = test_winrm_inner(job, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok(summary) => HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: true,
            duration_ms,
            summary: Some(summary),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Err(failure) => HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: false,
            duration_ms,
            summary: None,
            error_code: Some(failure.error_code),
            error_message: Some(failure.message),
            presented_identity: failure.presented_identity.map(|id| *id),
        },
    }
}

async fn test_winrm_inner<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<HostCollectionSummary, WinRmFailure>
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    if job
        .credentials
        .username
        .as_deref()
        .is_none_or(str::is_empty)
        || job
            .credentials
            .password
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(WinRmFailure::new(
            HostCollectionErrorCode::AuthenticationFailed,
            "WinRM requires both a username and password.",
        ));
    }

    let client = create_client(
        &job.address,
        job.port,
        job.use_tls,
        job.trusted_identity_fingerprint.as_deref(),
    )
    .await
    .map_err(WinRmFailure::from_transport)?;

    let mut session = WinRmSession::new(
        client.as_ref(),
        &job.address,
        job.port,
        job.use_tls,
        &job.credentials,
        now,
    );

    let os_rows = session
        .read_system("SELECT Caption, Version, TotalVisibleMemorySize, FreePhysicalMemory, OSArchitecture, CSName FROM Win32_OperatingSystem")
        .await?;
    let computer_rows = session
        .read_part(
            Part::Computer,
            "SELECT Name, DNSHostName, NumberOfLogicalProcessors FROM Win32_ComputerSystem",
        )
        .await?;
    let logical_disk_rows = session
        .read_part(
            Part::Disks,
            "SELECT DeviceID, FileSystem, Size, FreeSpace FROM Win32_LogicalDisk WHERE DriveType=3",
        )
        .await?;
    // Windows gives these to some of the accounts it lets in. One that lacks them is told here, and
    // not by a host without them.
    let cpu_rows = session.read_part(Part::CpuUsage, CPU_WQL).await?;
    let service_rows = session.read_part(Part::Services, SERVICES_WQL).await?;

    let (_, mut summary) = build_winrm_host_snapshot(
        &WinRmCollectedWmiData {
            os_rows,
            computer_rows,
            cpu_rows,
            logical_disk_rows,
            service_rows,
            ..WinRmCollectedWmiData::default()
        },
        &job.address,
        now().timestamp_millis(),
        &HostCollectionOptions::default(),
    );
    summary.warnings = session.warnings();
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wsman_items_cim_datetimes_pagination_and_faults() {
        let xml = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration" xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_OperatingSystem" xmlns:cim="http://schemas.dmtf.org/wbem/wscim/1/common"><s:Body><n:EnumerateResponse><n:EnumerationContext>ctx-42</n:EnumerationContext><w:Items><p:Win32_OperatingSystem><p:Caption>Microsoft Windows Server &amp; 2022</p:Caption><p:LastBootUpTime><cim:Datetime>2026-01-01T00:00:00Z</cim:Datetime></p:LastBootUpTime><p:CSName>WIN-01</p:CSName></p:Win32_OperatingSystem></w:Items></n:EnumerateResponse></s:Body></s:Envelope>"#;
        let page = parse_wsman_xml_response(xml);
        assert!(!page.end_of_sequence);
        assert_eq!(page.enumeration_context.as_deref(), Some("ctx-42"));
        assert_eq!(page.rows.len(), 1);
        assert_eq!(
            page.rows[0].get("Caption").map(String::as_str),
            Some("Microsoft Windows Server & 2022")
        );
        assert_eq!(
            page.rows[0].get("LastBootUpTime").map(String::as_str),
            Some("2026-01-01T00:00:00Z")
        );

        let wmi_ms = parse_wmi_datetime_to_ms(Some("20260101010000.000000+060"));
        let iso_ms = parse_wmi_datetime_to_ms(Some("2026-01-01T00:00:00Z"));
        assert_eq!(wmi_ms, iso_ms);
        // As many bytes, some of them of letters no date has.
        assert_eq!(
            parse_wmi_datetime_to_ms(Some("202é101010000.000000+060")),
            None
        );

        let fault = parse_wsman_xml_response(
            r#"<s:Envelope><s:Body><s:Fault><s:Reason><s:Text xml:lang="en-US">Access is denied (0x80070005)</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>"#,
        );
        assert_eq!(
            fault.fault_reason.as_deref(),
            Some("Access is denied (0x80070005)")
        );
    }
}
