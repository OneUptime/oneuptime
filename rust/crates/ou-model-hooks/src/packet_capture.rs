//! Packet capture capability sanitization, BPF filter validation, pcap inspection,
//! base64 decoding, and PostgreSQL recording matching Node's
//! `Common/Types/PacketCapture/*`, `Common/Server/Utils/PacketCapture/PcapFile.ts`,
//! `Common/Server/Services/PacketCaptureService.ts`, and
//! `App/FeatureSet/Telemetry/API/ProbeIngest/PacketCapture.ts` (`#15709`).

use crate::js;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::net::IpAddr;
use uuid::Uuid;

/// Hard minimum capture duration in seconds (`PACKET_CAPTURE_MIN_DURATION_IN_SECONDS`).
pub const PACKET_CAPTURE_MIN_DURATION_IN_SECONDS: i64 = 5;
/// Hard maximum capture duration in seconds (`PACKET_CAPTURE_MAX_DURATION_IN_SECONDS`).
pub const PACKET_CAPTURE_MAX_DURATION_IN_SECONDS: i64 = 30 * 60;
/// Hard minimum packet count (`PACKET_CAPTURE_MIN_PACKETS`).
pub const PACKET_CAPTURE_MIN_PACKETS: i64 = 1;
/// Hard maximum packet count (`PACKET_CAPTURE_MAX_PACKETS`).
pub const PACKET_CAPTURE_MAX_PACKETS: i64 = 1_000_000;
/// Hard minimum capture file size in MB (`PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB`).
pub const PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB: i64 = 1;
/// Hard maximum capture file size in MB (`PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB`).
pub const PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB: i64 = 25;
/// Bytes per megabyte (`BYTES_IN_A_MEGABYTE`).
pub const BYTES_IN_A_MEGABYTE: usize = 1024 * 1024;
/// Largest base64 capture payload accepted (`PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH`).
pub const PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH: usize =
    ((PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB as usize * BYTES_IN_A_MEGABYTE).div_ceil(3)) * 4;
/// Maximum BPF filter length (`PACKET_CAPTURE_MAX_FILTER_LENGTH`).
pub const PACKET_CAPTURE_MAX_FILTER_LENGTH: usize = 500;
/// Maximum interfaces kept in a capability report (`MAX_REPORTED_INTERFACES`).
pub const MAX_REPORTED_INTERFACES: usize = 128;
/// Maximum addresses kept per interface (`MAX_REPORTED_ADDRESSES_PER_INTERFACE`).
pub const MAX_REPORTED_ADDRESSES_PER_INTERFACE: usize = 16;
/// Maximum tool version string length (`MAX_TOOL_VERSION_LENGTH`).
pub const MAX_TOOL_VERSION_LENGTH: usize = 120;
/// Maximum stored status message length (`ColumnLength.LongText`).
pub const LONG_TEXT_LENGTH: usize = 500;
/// Maximum `"File"."name"` column length (`ColumnLength.ShortText`).
const FILE_NAME_MAX_LENGTH: usize = 100;

/// Length of a classic libpcap global header (`PCAP_GLOBAL_HEADER_LENGTH`).
pub const PCAP_GLOBAL_HEADER_LENGTH: usize = 24;
/// Length of a classic libpcap packet record header (`PCAP_RECORD_HEADER_LENGTH`).
pub const PCAP_RECORD_HEADER_LENGTH: usize = 16;
/// Maximum packet length allowed in a libpcap record (`PCAP_MAX_RECORD_LENGTH`).
pub const PCAP_MAX_RECORD_LENGTH: usize = 262_144;

const MAGIC_MICROSECONDS: u32 = 0xa1b2_c3d4;
const MAGIC_NANOSECONDS: u32 = 0xa1b2_3c4d;
const MAGIC_MICROSECONDS_SWAPPED: u32 = 0xd4c3_b2a1;
const MAGIC_NANOSECONDS_SWAPPED: u32 = 0x4d3c_b2a1;

/// Known `PacketCaptureEndReason` values (`PacketCaptureEndReasonUtil.getAll`).
pub const KNOWN_END_REASONS: [&str; 5] = [
    "DurationReached",
    "PacketLimitReached",
    "FileSizeLimitReached",
    "StoppedFromDashboard",
    "CaptureToolStopped",
];

/// Message returned when a global probe reports packet capture capability
/// (`GLOBAL_PROBE_REPORT_MESSAGE`).
pub const GLOBAL_PROBE_REPORT_MESSAGE: &str = "Packet capture runs only on a project's own probes. This is a global probe, so its captures stay off.";

/// Failure reason when a claimed capture names an invalid interface (`findUnrunnableReason`).
pub const UNRUNNABLE_INTERFACE_MESSAGE: &str =
    "This capture names an interface the probe cannot capture on.";

/// Refusal when a probe reports completion or failure for a capture that is no longer Running.
pub const NOT_RUNNING_CAPTURE_MESSAGE: &str = "No running packet capture with this id for this probe. It may have been stopped, deleted or timed out.";

/// Refusal when an uploaded capture file does not start with a libpcap global header
/// (`NOT_A_PCAP_MESSAGE`).
pub const NOT_A_PCAP_MESSAGE: &str = "The uploaded file is not a pcap capture.";

/// Refusal when an uploaded capture file exceeds the capture's `maxFileSizeInMB`
/// (`FILE_TOO_LARGE_MESSAGE`).
pub const FILE_TOO_LARGE_MESSAGE: &str =
    "The uploaded file is larger than the capture's size limit.";

/// Default failure status message when the probe sent none (`recordFailure`).
pub const DEFAULT_FAILURE_MESSAGE: &str = "The probe could not run this capture.";

const UPDATE_THE_PROBE: &str =
    "Update the probe to the release this OneUptime server runs, then restart it.";

/// Formats `getUnreadableProbeReport` matching `Common/Types/Probe/ProbeConnectionRefusals.ts`.
pub fn unreadable_probe_report(report: &str, problem: &str) -> String {
    format!(
        "This probe sent {report} this OneUptime server cannot read ({problem}). {UPDATE_THE_PROBE}"
    )
}

/// Standard base64 decoder matching Node's `Buffer.from(text, "base64")` after strict
/// alphabet/padding validation (`PcapFile.decodeBase64`).
const NODE_COMPAT_BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

/// Sanitized capture limits (`PacketCaptureLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SanitizedCaptureLimits {
    pub max_duration_in_seconds: i64,
    pub max_packets: i64,
    pub max_file_size_in_mb: i64,
}

impl SanitizedCaptureLimits {
    pub const HARD_MAX: Self = Self {
        max_duration_in_seconds: PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
        max_packets: PACKET_CAPTURE_MAX_PACKETS,
        max_file_size_in_mb: PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
    };

    pub fn to_json_value(self) -> Value {
        json!({
            "maxDurationInSeconds": self.max_duration_in_seconds,
            "maxPackets": self.max_packets,
            "maxFileSizeInMB": self.max_file_size_in_mb,
        })
    }
}

/// Sanitized capture interface (`PacketCaptureInterface`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedCaptureInterface {
    pub name: String,
    pub addresses: Vec<String>,
    pub is_up: Option<bool>,
    pub is_loopback: Option<bool>,
}

impl SanitizedCaptureInterface {
    pub fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert(
            "addresses".to_string(),
            Value::Array(
                self.addresses
                    .iter()
                    .map(|addr| Value::String(addr.clone()))
                    .collect(),
            ),
        );
        if let Some(is_up) = self.is_up {
            obj.insert("isUp".to_string(), Value::Bool(is_up));
        }
        if let Some(is_loopback) = self.is_loopback {
            obj.insert("isLoopback".to_string(), Value::Bool(is_loopback));
        }
        Value::Object(obj)
    }
}

/// Sanitized probe packet capture capability (`PacketCaptureCapability`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedCapability {
    pub is_enabled: bool,
    pub is_tool_available: bool,
    pub tool_version: Option<String>,
    pub interfaces: Vec<SanitizedCaptureInterface>,
    pub limits: SanitizedCaptureLimits,
}

impl SanitizedCapability {
    /// Whether a capture can be started on a probe with this report
    /// (`PacketCaptureCapabilityUtil.canCapture`).
    pub fn can_capture(&self) -> bool {
        self.is_enabled && self.is_tool_available && !self.interfaces.is_empty()
    }

    /// Serializes into Node's exact JSON shape (known keys only).
    pub fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("isEnabled".to_string(), Value::Bool(self.is_enabled));
        obj.insert(
            "isToolAvailable".to_string(),
            Value::Bool(self.is_tool_available),
        );
        if let Some(ref version) = self.tool_version {
            obj.insert("toolVersion".to_string(), Value::String(version.clone()));
        }
        obj.insert(
            "interfaces".to_string(),
            Value::Array(
                self.interfaces
                    .iter()
                    .map(SanitizedCaptureInterface::to_json_value)
                    .collect(),
            ),
        );
        obj.insert("limits".to_string(), self.limits.to_json_value());
        Value::Object(obj)
    }
}

/// Validates a packet capture interface name (`PacketCaptureCapabilityUtil.isInterfaceName`):
/// `^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,63}$`.
pub fn is_interface_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'+' | b'-'))
}

/// Validates an IPv4 or IPv6 address, alone or with `/prefix` (`PacketCaptureCapabilityUtil.isAddress`).
pub fn is_capture_address(value: &str) -> bool {
    if value.is_empty() || value.len() > 70 {
        return false;
    }
    match value.split_once('/') {
        Some((addr, prefix)) => {
            if addr.len() < 2
                || addr.len() > 64
                || addr.contains('/')
                || addr.chars().any(char::is_whitespace)
            {
                return false;
            }
            if prefix.is_empty() || prefix.len() > 3 || !prefix.bytes().all(|b| b.is_ascii_digit())
            {
                return false;
            }
            let Ok(prefix_len) = prefix.parse::<u8>() else {
                return false;
            };
            match addr.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => prefix_len <= 32,
                Ok(IpAddr::V6(_)) => prefix_len <= 128,
                Err(_) => false,
            }
        }
        None => value.parse::<IpAddr>().is_ok(),
    }
}

fn lower_limit_to(hard_maximum: i64, minimum: i64, reported: Option<&Value>) -> i64 {
    match reported.and_then(Value::as_f64) {
        Some(value)
            if value.is_finite()
                && value.fract() == 0.0
                && value >= minimum as f64
                && value <= i64::MAX as f64 =>
        {
            (value as i64).min(hard_maximum)
        }
        _ => hard_maximum,
    }
}

fn sanitize_limits(reported: Option<&Map<String, Value>>) -> SanitizedCaptureLimits {
    let get = |key: &str| reported.and_then(|limits| limits.get(key));
    SanitizedCaptureLimits {
        max_duration_in_seconds: lower_limit_to(
            PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
            PACKET_CAPTURE_MIN_DURATION_IN_SECONDS,
            get("maxDurationInSeconds"),
        ),
        max_packets: lower_limit_to(
            PACKET_CAPTURE_MAX_PACKETS,
            PACKET_CAPTURE_MIN_PACKETS,
            get("maxPackets"),
        ),
        max_file_size_in_mb: lower_limit_to(
            PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
            PACKET_CAPTURE_MIN_FILE_SIZE_IN_MB,
            get("maxFileSizeInMB"),
        ),
    }
}

fn sanitize_interface(value: &Value) -> Option<SanitizedCaptureInterface> {
    let obj = value.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| is_interface_name(name))?;

    let mut addresses: Vec<String> = Vec::new();
    if let Some(raw_addrs) = obj.get("addresses").and_then(Value::as_array) {
        for raw in raw_addrs {
            if addresses.len() >= MAX_REPORTED_ADDRESSES_PER_INTERFACE {
                break;
            }
            if let Some(addr) = raw.as_str() {
                if is_capture_address(addr) && !addresses.iter().any(|seen| seen == addr) {
                    addresses.push(addr.to_string());
                }
            }
        }
    }

    let is_up = obj.get("isUp").and_then(Value::as_bool);
    let is_loopback = obj.get("isLoopback").and_then(Value::as_bool);

    Some(SanitizedCaptureInterface {
        name: name.to_string(),
        addresses,
        is_up,
        is_loopback,
    })
}

/// Sanitizes a probe's packet capture capability report (`PacketCaptureCapabilityUtil.sanitize`).
/// Returns `None` if `value` is not an object with boolean `isEnabled`.
pub fn sanitize_capability(value: Option<&Value>) -> Option<SanitizedCapability> {
    let obj = value?.as_object()?;
    let is_enabled = obj.get("isEnabled")?.as_bool()?;

    if !is_enabled {
        return Some(SanitizedCapability {
            is_enabled: false,
            is_tool_available: false,
            tool_version: None,
            interfaces: Vec::new(),
            limits: SanitizedCaptureLimits::HARD_MAX,
        });
    }

    let mut interfaces: Vec<SanitizedCaptureInterface> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(raw_interfaces) = obj.get("interfaces").and_then(Value::as_array) {
        for raw in raw_interfaces {
            if interfaces.len() >= MAX_REPORTED_INTERFACES {
                break;
            }
            let Some(iface) = sanitize_interface(raw) else {
                continue;
            };
            if seen.insert(iface.name.clone()) {
                interfaces.push(iface);
            }
        }
    }

    let tool_version = obj
        .get("toolVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let first_line = s.split('\n').next().unwrap_or("");
            let trimmed = js::trim(first_line);
            js::slice(trimmed, MAX_TOOL_VERSION_LENGTH).to_string()
        });

    Some(SanitizedCapability {
        is_enabled: true,
        is_tool_available: obj.get("isToolAvailable") == Some(&Value::Bool(true)),
        tool_version,
        interfaces,
        limits: sanitize_limits(obj.get("limits").and_then(Value::as_object)),
    })
}

/// Normalizes a BPF filter (`PacketCaptureFilterUtil.normalize`): trimmed, runs of ASCII
/// spaces collapsed to one.
pub fn normalize_filter(expression: &str) -> String {
    let trimmed = js::trim(expression);
    let mut normalized = String::with_capacity(trimmed.len());
    let mut last_was_space = false;
    for c in trimmed.chars() {
        if c == ' ' {
            if !last_was_space {
                normalized.push(' ');
            }
            last_was_space = true;
        } else {
            normalized.push(c);
            last_was_space = false;
        }
    }
    normalized
}

fn is_filter_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || " .:/()[]!&|<>=+*%^_-".contains(c)
}

fn find_bracket_error(filter: &str) -> Option<String> {
    let mut open: Vec<char> = Vec::new();
    for (at, c) in filter.char_indices() {
        match c {
            '(' | '[' => open.push(c),
            ')' | ']' => {
                let expected = if c == ')' { '(' } else { '[' };
                if open.last() != Some(&expected) {
                    return Some(format!(
                        "The filter closes a \"{c}\" that was never opened."
                    ));
                }
                open.pop();
                if c == ')' && filter[..at].trim_end().ends_with('(') {
                    return Some("The filter has an empty \"()\".".to_string());
                }
            }
            _ => {}
        }
    }
    open.last()
        .map(|c| format!("The filter has a \"{c}\" that is never closed."))
}

/// Validates a BPF filter expression (`PacketCaptureFilterUtil.validate`).
pub fn validate_filter(expression: Option<&Value>) -> Option<String> {
    let expression = match expression {
        None | Some(Value::Null) => return None,
        Some(Value::String(expression)) => expression,
        Some(_) => return Some("The filter must be text.".to_string()),
    };
    if expression
        .chars()
        .any(|c| (c as u32) < 32 || c as u32 == 127)
    {
        return Some("Write the filter on one line.".to_string());
    }
    let filter = normalize_filter(expression);
    if filter.is_empty() {
        return None;
    }
    if js::length(&filter) > PACKET_CAPTURE_MAX_FILTER_LENGTH {
        return Some(format!(
            "The filter is longer than {PACKET_CAPTURE_MAX_FILTER_LENGTH} characters."
        ));
    }
    if let Some(c) = filter.chars().find(|c| !is_filter_character(*c)) {
        return Some(format!(
            "The filter can't contain \"{c}\". A BPF filter is written with letters, numbers, spaces and . : / ( ) [ ] ! & | < > = + - * % ^ _"
        ));
    }
    if filter.starts_with('-') {
        return Some("The filter can't start with \"-\".".to_string());
    }
    if let Some(err) = find_bracket_error(&filter) {
        return Some(err);
    }
    let words: Vec<&str> = filter
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|word| !word.is_empty())
        .collect();
    let joining = ["and", "or", "&&", "||"];
    if let Some(first) = words
        .first()
        .filter(|w| joining.contains(&w.to_lowercase().as_str()))
    {
        return Some(format!("The filter can't start with \"{first}\"."));
    }
    if let Some(last) = words.last().filter(|w| {
        let lower = w.to_lowercase();
        joining.contains(&lower.as_str()) || matches!(lower.as_str(), "not" | "!")
    }) {
        return Some(format!(
            "The filter ends with \"{last}\": add what should follow it."
        ));
    }
    None
}

/// Checks whether a claimed capture can be handed safely to a probe
/// (`ProbeIngest/PacketCapture.ts`'s `findUnrunnableReason`).
pub fn find_unrunnable_reason(interface_name: &str, bpf_filter: &str) -> Option<String> {
    if !is_interface_name(interface_name) {
        return Some(UNRUNNABLE_INTERFACE_MESSAGE.to_string());
    }
    validate_filter(Some(&Value::String(bpf_filter.to_string())))
}

/// Parses a `PacketCaptureEndReason` (`PacketCaptureEndReasonUtil.parse`).
/// Any unknown or non-string value returns `None`.
pub fn parse_end_reason(value: Option<&Value>) -> Option<&'static str> {
    let text = value?.as_str()?;
    KNOWN_END_REASONS
        .iter()
        .copied()
        .find(|&known| known == text)
}

/// Parses a `PacketCaptureEndReason` from an optional string slice.
pub fn parse_end_reason_str(value: Option<&str>) -> Option<&'static str> {
    let text = value?;
    KNOWN_END_REASONS
        .iter()
        .copied()
        .find(|&known| known == text)
}

fn is_base64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'/'
}

/// Decodes standard base64 strictly matching Node's `PcapFile.decodeBase64`:
/// rejects whitespace, non-standard characters, invalid padding, and lengths not divisible by 4.
pub fn decode_pcap_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut end = bytes.len();
    let mut padding = 0;
    while padding < 2 && end > 0 && bytes[end - 1] == b'=' {
        end -= 1;
        padding += 1;
    }
    if end == 0 {
        return None;
    }
    if !bytes[..end].iter().all(|&b| is_base64_byte(b)) {
        return None;
    }
    NODE_COMPAT_BASE64.decode(bytes).ok()
}

/// Result of inspecting a candidate libpcap file (`PcapInspection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcapInspection {
    /// Whether the buffer starts with a recognized classic libpcap global header.
    pub is_pcap: bool,
    /// Number of complete packet records counted from the header.
    pub packet_count: usize,
    /// Byte length up to the end of the last complete packet record.
    pub whole_length: usize,
    /// Link-layer header type declared in the global header (e.g. 1 = Ethernet, 113 = Linux SLL).
    pub link_type: Option<u32>,
}

/// Inspects a classic libpcap buffer record by record (`PcapFile.inspect`), stopping at the
/// first truncated record or record declaring a length above [`PCAP_MAX_RECORD_LENGTH`].
pub fn inspect_pcap(buf: &[u8]) -> PcapInspection {
    if buf.len() < PCAP_GLOBAL_HEADER_LENGTH {
        return PcapInspection {
            is_pcap: false,
            packet_count: 0,
            whole_length: 0,
            link_type: None,
        };
    }

    let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let big_endian = match magic {
        MAGIC_MICROSECONDS | MAGIC_NANOSECONDS => false,
        MAGIC_MICROSECONDS_SWAPPED | MAGIC_NANOSECONDS_SWAPPED => true,
        _ => {
            return PcapInspection {
                is_pcap: false,
                packet_count: 0,
                whole_length: 0,
                link_type: None,
            };
        }
    };

    let read_u32 = |offset: usize| -> u32 {
        let slice = [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ];
        if big_endian {
            u32::from_be_bytes(slice)
        } else {
            u32::from_le_bytes(slice)
        }
    };

    let mut offset = PCAP_GLOBAL_HEADER_LENGTH;
    let mut packet_count = 0usize;

    while offset + PCAP_RECORD_HEADER_LENGTH <= buf.len() {
        let captured_length = read_u32(offset + 8) as usize;
        if captured_length > PCAP_MAX_RECORD_LENGTH {
            break;
        }
        let Some(record_end) = offset
            .checked_add(PCAP_RECORD_HEADER_LENGTH)
            .and_then(|n| n.checked_add(captured_length))
        else {
            break;
        };
        if record_end > buf.len() {
            break;
        }
        offset = record_end;
        packet_count += 1;
    }

    PcapInspection {
        is_pcap: true,
        packet_count,
        whole_length: offset,
        link_type: Some(read_u32(20)),
    }
}

fn slug_part(value: &str) -> String {
    let mut out = String::new();
    let mut in_dash = false;
    for ch in value.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            in_dash = false;
        } else if !out.is_empty() && !in_dash {
            out.push('-');
            in_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    trimmed.chars().take(40).collect()
}

/// Builds the download file name for a completed packet capture (`getPacketCaptureFileName`):
/// `"packet-capture-<probe>-<interface>-<YYYY-MM-DDTHH-MM-SSZ>.pcap"`.
pub fn packet_capture_file_name(
    probe_name: Option<&str>,
    interface_name: &str,
    started_at: DateTime<Utc>,
) -> String {
    let timestamp = started_at.format("%Y-%m-%dT%H-%M-%SZ").to_string();
    let probe_slug = slug_part(probe_name.unwrap_or(""));
    let iface_slug = slug_part(interface_name);

    let mut parts: Vec<&str> = Vec::with_capacity(4);
    parts.push("packet-capture");
    if !probe_slug.is_empty() {
        parts.push(&probe_slug);
    }
    if !iface_slug.is_empty() {
        parts.push(&iface_slug);
    }
    parts.push(&timestamp);

    let full = format!("{}.pcap", parts.join("-"));
    if full.len() <= FILE_NAME_MAX_LENGTH {
        full
    } else {
        // Keep the `.pcap` suffix inside `"File"."name"` (`varchar(100)`).
        let stem_max = FILE_NAME_MAX_LENGTH - ".pcap".len();
        let stem: String = full.chars().take(stem_max).collect();
        format!("{}.pcap", stem.trim_end_matches('-'))
    }
}

/// Trims and clips a status message to `ColumnLength.LongText` (`PacketCaptureService.cutMessage`).
pub fn cut_status_message(message: Option<&str>) -> Option<String> {
    let trimmed = js::trim(message.unwrap_or(""));
    if trimmed.is_empty() {
        return None;
    }
    if js::length(trimmed) > LONG_TEXT_LENGTH {
        Some(format!("{}…", js::slice(trimmed, LONG_TEXT_LENGTH - 1)))
    } else {
        Some(trimmed.to_string())
    }
}

/// Result of recording a packet capture completion on PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionRecordResult {
    /// The Running capture belonged to the probe and was marked Completed.
    Recorded,
    /// No Running capture with this id existed for this probe.
    NotRunning,
}

/// Failure modes when recording a packet capture completion.
#[derive(Debug)]
pub enum PacketCaptureDbError {
    /// Client/probe uploaded an invalid pcap file or one past the capture's size limit (HTTP 400).
    BadData(&'static str),
    /// Database error (HTTP 500).
    Database(sqlx::Error),
}

impl From<sqlx::Error> for PacketCaptureDbError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err)
    }
}

/// Persists a sanitized packet capture capability onto `"Probe"`
/// (`PacketCaptureService.recordProbeCapability`).
///
/// Returns `Ok(false)` when the probe does not exist, is a global probe, or has no project.
/// Writes only when `packetCaptureCapability IS DISTINCT FROM` the new value.
pub async fn record_probe_capability_pg(
    pool: &PgPool,
    probe_id: Uuid,
    capability: &SanitizedCapability,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "projectId", COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
           FROM "Probe"
           WHERE "_id" = $1
             AND "deletedAt" IS NULL"#,
    )
    .bind(probe_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(false);
    };
    let project_id: Option<Uuid> = row.try_get("projectId")?;
    let is_global_probe: bool = row.try_get("isGlobalProbe")?;
    if project_id.is_none() || is_global_probe {
        return Ok(false);
    }

    let sanitized_json = capability.to_json_value();
    sqlx::query(
        r#"UPDATE "Probe"
           SET "packetCaptureCapability" = $2::jsonb,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1
             AND "projectId" IS NOT NULL
             AND COALESCE("isGlobalProbe", FALSE) = FALSE
             AND "deletedAt" IS NULL
             AND "packetCaptureCapability" IS DISTINCT FROM $2::jsonb"#,
    )
    .bind(probe_id)
    .bind(&sanitized_json)
    .execute(pool)
    .await?;

    Ok(true)
}

/// Records a Running packet capture as Failed for `probe_id`
/// (`PacketCaptureService.recordFailure`). Returns `Ok(false)` when no Running capture
/// matches `(capture_id, probe_id)`.
pub async fn record_failure_pg(
    pool: &PgPool,
    probe_id: Uuid,
    capture_id: Uuid,
    status_message: &str,
) -> Result<bool, sqlx::Error> {
    let message = cut_status_message(Some(status_message))
        .unwrap_or_else(|| DEFAULT_FAILURE_MESSAGE.to_string());

    let updated: Option<Uuid> = sqlx::query_scalar(
        r#"UPDATE "PacketCapture"
           SET "status" = 'Failed',
               "statusMessage" = $3,
               "completedAt" = now(),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "probeId" = $2
             AND "status" = 'Running'
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(capture_id)
    .bind(probe_id)
    .bind(message)
    .fetch_optional(pool)
    .await?;

    Ok(updated.is_some())
}

/// Records a Running packet capture as Completed for `probe_id`, validating the uploaded pcap,
/// enforcing the capture's `maxFileSizeInMB`, trimming any half-written trailing packet,
/// storing the private `"File"` with Node's naming scheme, and cleaning up the file if the
/// capture stopped or was deleted mid-upload (`PacketCaptureService.recordCompletion`).
pub async fn record_completion_pg(
    pool: &PgPool,
    probe_id: Uuid,
    capture_id: Uuid,
    pcap: Option<&[u8]>,
    end_reason: Option<&str>,
    status_message: Option<&str>,
) -> Result<CompletionRecordResult, PacketCaptureDbError> {
    let row = sqlx::query(
        r#"SELECT c."projectId",
                  c."interfaceName",
                  c."maxFileSizeInMB",
                  c."startedAt",
                  c."createdAt",
                  p."name" AS "probeName"
           FROM "PacketCapture" c
           LEFT JOIN "Probe" p ON p."_id" = c."probeId"
           WHERE c."_id" = $1
             AND c."probeId" = $2
             AND c."status" = 'Running'
             AND c."deletedAt" IS NULL"#,
    )
    .bind(capture_id)
    .bind(probe_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(CompletionRecordResult::NotRunning);
    };
    let Some(project_id) = row.try_get::<Option<Uuid>, _>("projectId")? else {
        return Ok(CompletionRecordResult::NotRunning);
    };
    let interface_name: String = row
        .try_get::<Option<String>, _>("interfaceName")?
        .unwrap_or_default();
    let max_file_size_in_mb: Option<i32> = row.try_get("maxFileSizeInMB")?;
    let started_at: Option<DateTime<Utc>> = row.try_get("startedAt")?;
    let created_at: Option<DateTime<Utc>> = row.try_get("createdAt")?;
    let probe_name: Option<String> = row.try_get("probeName")?;

    let mut packet_count: i32 = 0;
    let mut file_size_in_bytes: i32 = 0;
    let mut file_id: Option<Uuid> = None;

    if let Some(bytes) = pcap.filter(|b| !b.is_empty()) {
        let inspection = inspect_pcap(bytes);
        if !inspection.is_pcap {
            return Err(PacketCaptureDbError::BadData(NOT_A_PCAP_MESSAGE));
        }

        let max_mb = max_file_size_in_mb
            .map(i64::from)
            .filter(|&mb| mb > 0)
            .unwrap_or(PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB)
            .min(PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB);
        let max_bytes = (max_mb as usize) * BYTES_IN_A_MEGABYTE;
        if bytes.len() > max_bytes {
            return Err(PacketCaptureDbError::BadData(FILE_TOO_LARGE_MESSAGE));
        }

        packet_count = i32::try_from(inspection.packet_count).unwrap_or(i32::MAX);

        if inspection.packet_count > 0 {
            let whole_file = &bytes[..inspection.whole_length];
            file_size_in_bytes = i32::try_from(whole_file.len()).unwrap_or(i32::MAX);

            let new_file_id = Uuid::new_v4();
            let file_name = packet_capture_file_name(
                probe_name.as_deref(),
                &interface_name,
                started_at.or(created_at).unwrap_or_else(Utc::now),
            );
            let slug = format!("pcap-{}", new_file_id.simple());

            sqlx::query(
                r#"INSERT INTO "File" (
                       "_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdAt", "updatedAt", "createdByActorType"
                   ) VALUES ($1, $2, $3, $4, 'application/vnd.tcpdump.pcap', $5, FALSE, 1, now(), now(),
                'System')"#,
            )
            .bind(new_file_id)
            .bind(project_id)
            .bind(whole_file)
            .bind(&file_name)
            .bind(&slug)
            .execute(pool)
            .await?;

            file_id = Some(new_file_id);
        }
    }

    let valid_end_reason = parse_end_reason_str(end_reason);
    let cut_msg = cut_status_message(status_message);

    let updated: Option<Uuid> = sqlx::query_scalar(
        r#"UPDATE "PacketCapture"
           SET "status" = 'Completed',
               "endReason" = $3,
               "statusMessage" = $4,
               "packetCount" = $5,
               "fileSizeInBytes" = $6,
               "fileId" = $7,
               "completedAt" = now(),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "probeId" = $2
             AND "status" = 'Running'
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(capture_id)
    .bind(probe_id)
    .bind(valid_end_reason)
    .bind(cut_msg)
    .bind(packet_count)
    .bind(file_size_in_bytes)
    .bind(file_id)
    .fetch_optional(pool)
    .await?;

    if updated.is_none() {
        // The capture was settled or deleted while the file was being stored.
        if let Some(fid) = file_id {
            let _ = sqlx::query(r#"DELETE FROM "File" WHERE "_id" = $1"#)
                .bind(fid)
                .execute(pool)
                .await;
        }
        return Ok(CompletionRecordResult::NotRunning);
    }

    Ok(CompletionRecordResult::Recorded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn tiny_pcap_with_packets(payloads: &[&[u8]], big_endian: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        let magic = if big_endian {
            MAGIC_MICROSECONDS_SWAPPED
        } else {
            MAGIC_MICROSECONDS
        };
        buf.extend_from_slice(&magic.to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]);
        let link_type = 1u32;
        if big_endian {
            buf.extend_from_slice(&link_type.to_be_bytes());
        } else {
            buf.extend_from_slice(&link_type.to_le_bytes());
        }
        for payload in payloads {
            buf.extend_from_slice(&[0u8; 8]);
            let len = payload.len() as u32;
            if big_endian {
                buf.extend_from_slice(&len.to_be_bytes());
                buf.extend_from_slice(&len.to_be_bytes());
            } else {
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(&len.to_le_bytes());
            }
            buf.extend_from_slice(payload);
        }
        buf
    }

    #[test]
    fn sanitizes_capability_drops_unknown_keys_and_lowers_limits() {
        assert!(sanitize_capability(None).is_none());
        assert!(sanitize_capability(Some(&json!("on"))).is_none());
        assert!(sanitize_capability(Some(&json!({ "interfaces": [] }))).is_none());

        let disabled = sanitize_capability(Some(&json!({
            "isEnabled": false,
            "isToolAvailable": true,
            "toolVersion": "tcpdump 4.99",
            "interfaces": [{ "name": "eth0", "addresses": ["10.0.0.1/24"] }],
            "extra": "dropped"
        })))
        .unwrap_or_else(|| SanitizedCapability {
            is_enabled: true,
            is_tool_available: false,
            tool_version: None,
            interfaces: Vec::new(),
            limits: SanitizedCaptureLimits::HARD_MAX,
        });
        assert!(!disabled.is_enabled);
        assert!(!disabled.can_capture());
        assert_eq!(
            disabled.to_json_value(),
            json!({
                "isEnabled": false,
                "isToolAvailable": false,
                "interfaces": [],
                "limits": {
                    "maxDurationInSeconds": 1800,
                    "maxPackets": 1_000_000,
                    "maxFileSizeInMB": 25
                }
            })
        );

        let sanitized = sanitize_capability(Some(&json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "toolVersion": "  tcpdump version 4.99.3 \nlibpcap 1.10.4",
            "unknownKey": 123,
            "interfaces": [
                { "name": "-w", "addresses": ["10.0.0.1/24"] },
                "eth0",
                {
                    "name": "eth0",
                    "addresses": ["10.0.0.2/24", "10.0.0.2/24", "not-an-ip", "10.0.0.2/99", "fe80::1/64"],
                    "isUp": true,
                    "isLoopback": "nope",
                    "secret": "drop-me"
                },
                { "name": "eth0", "addresses": ["10.0.0.9/24"] }
            ],
            "limits": {
                "maxDurationInSeconds": 999_999,
                "maxPackets": 500,
                "maxFileSizeInMB": 0
            }
        })));
        assert!(sanitized.is_some(), "expected sanitized capability");
        let Some(cap) = sanitized else {
            return;
        };
        assert!(cap.can_capture());
        assert_eq!(
            cap.to_json_value(),
            json!({
                "isEnabled": true,
                "isToolAvailable": true,
                "toolVersion": "tcpdump version 4.99.3",
                "interfaces": [
                    {
                        "name": "eth0",
                        "addresses": ["10.0.0.2/24", "fe80::1/64"],
                        "isUp": true
                    }
                ],
                "limits": {
                    "maxDurationInSeconds": 1800,
                    "maxPackets": 500,
                    "maxFileSizeInMB": 25
                }
            })
        );

        // Enabled + interfaces but tcpdump missing => can_capture is false.
        let no_tool = sanitize_capability(Some(&json!({
            "isEnabled": true,
            "isToolAvailable": false,
            "interfaces": [{ "name": "eth0", "addresses": [] }]
        })));
        assert!(no_tool.is_some_and(|c| !c.can_capture()));

        // Enabled + tool available but no valid interfaces => can_capture is false.
        let no_ifaces = sanitize_capability(Some(&json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "interfaces": [{ "name": "-w", "addresses": [] }]
        })));
        assert!(no_ifaces.is_some_and(|c| !c.can_capture()));
    }

    #[test]
    fn finds_unrunnable_interface_and_filter_reasons() {
        assert_eq!(
            find_unrunnable_reason("-w", "port 53").as_deref(),
            Some(UNRUNNABLE_INTERFACE_MESSAGE)
        );
        assert!(find_unrunnable_reason("eth0", "port 53; reboot")
            .as_deref()
            .is_some_and(|msg| msg.contains("can't contain \";\"")));
        assert_eq!(find_unrunnable_reason("eth0", "tcp port 443"), None);
        assert_eq!(find_unrunnable_reason("any", ""), None);
    }

    #[test]
    fn parses_known_end_reasons_only() {
        for reason in KNOWN_END_REASONS {
            assert_eq!(parse_end_reason(Some(&json!(reason))), Some(reason));
        }
        assert_eq!(parse_end_reason(Some(&json!("BecauseISaidSo"))), None);
        assert_eq!(parse_end_reason(Some(&json!("MaxPacketsReached"))), None);
        assert_eq!(parse_end_reason(Some(&json!(42))), None);
        assert_eq!(parse_end_reason(None), None);
    }

    #[test]
    fn decodes_strict_base64_and_inspects_pcap_including_truncated_tail() {
        assert!(decode_pcap_base64("not*base64!").is_none());
        assert!(decode_pcap_base64("===").is_none());
        assert!(decode_pcap_base64("====").is_none());
        assert!(decode_pcap_base64("AA A").is_none());
        assert_eq!(decode_pcap_base64("AAAA"), Some(vec![0, 0, 0]));

        let mut le_pcap = tiny_pcap_with_packets(&[b"abcd", b"ef"], false);
        let full_len = le_pcap.len();
        // Append a half-written third record header + 1 byte (says it has 10 bytes).
        le_pcap.extend_from_slice(&[0u8; 8]);
        le_pcap.extend_from_slice(&10u32.to_le_bytes());
        le_pcap.extend_from_slice(&10u32.to_le_bytes());
        le_pcap.push(0x42);

        let inspected = inspect_pcap(&le_pcap);
        assert!(inspected.is_pcap);
        assert_eq!(inspected.packet_count, 2);
        assert_eq!(inspected.whole_length, full_len);
        assert_eq!(inspected.link_type, Some(1));

        let be_pcap = tiny_pcap_with_packets(&[b"hello"], true);
        let be = inspect_pcap(&be_pcap);
        assert!(be.is_pcap);
        assert_eq!(be.packet_count, 1);
        assert_eq!(be.whole_length, be_pcap.len());
        assert_eq!(be.link_type, Some(1));

        assert!(!inspect_pcap(b"hello world").is_pcap);
    }

    #[test]
    fn formats_packet_capture_file_name_matching_node() {
        let started_at = Utc
            .with_ymd_and_hms(2026, 10, 9, 8, 30, 0)
            .single()
            .unwrap_or_else(Utc::now);
        assert_eq!(
            packet_capture_file_name(Some("Site A Probe"), "eth0", started_at),
            "packet-capture-site-a-probe-eth0-2026-10-09T08-30-00Z.pcap"
        );
        assert_eq!(
            packet_capture_file_name(None, "ens192.20", started_at),
            "packet-capture-ens192-20-2026-10-09T08-30-00Z.pcap"
        );
        // Long probe name triggers stem truncation to FILE_NAME_MAX_LENGTH.
        let long_name =
            packet_capture_file_name(Some(&"probe-node-".repeat(20)), "eth0", started_at);
        assert!(long_name.len() <= FILE_NAME_MAX_LENGTH);
        assert!(long_name.ends_with(".pcap"));
    }

    #[test]
    fn packet_capture_filters_pcap_edge_cases_and_helpers_cover_all_branches() {
        assert!(unreadable_probe_report("capture", "bad header").contains("bad header"));

        // Sanitize capability with loopback bool & interface limit branches
        let with_loopback = sanitize_capability(Some(&json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "interfaces": [{
                "name": "lo",
                "addresses": ["127.0.0.1/8", "127.0.0.1/abc", "10.0.0.1/0/1", "10.0.0.1/33", "::1/129", "not-cidr"],
                "isLoopback": true,
                "isUp": true
            }]
        })));
        assert!(with_loopback.is_some());
        assert_eq!(
            with_loopback.map(|c| c.to_json_value()["interfaces"][0]["isLoopback"].clone()),
            Some(json!(true))
        );

        // BPF filter validation error cases
        assert!(validate_filter(None).is_none());
        assert!(validate_filter(Some(&Value::Null)).is_none());
        for bad in [
            json!(123),
            json!("tcp\nport 80"),
            json!("a".repeat(PACKET_CAPTURE_MAX_FILTER_LENGTH + 1)),
            json!("-w /tmp/x"),
            json!(") port 80"),
            json!("( )"),
            json!("(port 80"),
            json!("and port 80"),
            json!("port 80 and"),
            json!("tcp[0:1] = 1 ]"),
            json!("tcp[0:1"),
        ] {
            assert!(
                validate_filter(Some(&bad)).is_some(),
                "expected error for {bad}"
            );
        }
        assert!(validate_filter(Some(&json!("(tcp and port 443) or udp[0] == 1"))).is_none());

        // Truncated/corrupted PCAP inspection edges
        assert!(!inspect_pcap(&[0u8; 4]).is_pcap);
        // Header with snaplen == 0 or giant incl_len triggers break
        let mut zero_cap = Vec::new();
        zero_cap.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
        zero_cap.extend_from_slice(&[2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0]);
        zero_cap.extend_from_slice(&1_u32.to_le_bytes());
        // Record with huge incl_len exceeding remaining buffer
        zero_cap.extend_from_slice(&[0u8; 8]);
        zero_cap.extend_from_slice(&9999_u32.to_le_bytes());
        zero_cap.extend_from_slice(&9999_u32.to_le_bytes());
        let ins_trunc = inspect_pcap(&zero_cap);
        assert!(ins_trunc.is_pcap);
        assert_eq!(ins_trunc.packet_count, 0);

        // Truncate helper for long failure messages
        assert_eq!(cut_status_message(Some("   ")), None);
        let long_msg = "x".repeat(LONG_TEXT_LENGTH + 50);
        let cut = cut_status_message(Some(&long_msg));
        assert!(cut.as_deref().is_some_and(|s| s.ends_with('…')));

        let db_err: PacketCaptureDbError = sqlx::Error::RowNotFound.into();
        assert!(matches!(db_err, PacketCaptureDbError::Database(_)));
    }
}
