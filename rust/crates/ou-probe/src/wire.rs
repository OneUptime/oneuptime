//! Exact OneUptime Probe wire protocol types matching `packages/Common/Types/Probe/`
//! and `packages/Common/Types/Monitor/`.
//!
//! Wire invariants enforced by construction and tested verbatim:
//! - `ProbeAuthBody` ALWAYS serializes `"probeKey"` first and `"probeId"` second.
//! - `projectId`, `monitorStepId`, `monitorId`, `probeId` serialize as
//!   `{ "_type": "ObjectID", "value": "<uuid>" }`.
//! - `monitorDestination` serializes as `{ "_type": "URL"|"IP"|"Hostname", "value": "..." }`.
//! - `monitorDestinationPort` serializes as `{ "_type": "Port", "value": <u16> }`.
//! - Timestamps (`monitoredAt`, `attemptedAt`, `responseReceivedAt`, `receivedAt`,
//!   `timestamp`, `flowStartAt`, `flowEndAt`) serialize as plain ISO-8601 UTC strings.

mod snmp_and_data;

use chrono::{DateTime, SecondsFormat, Utc};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

pub use snmp_and_data::*;

/// Header name carrying the URL-encoded Probe ID (`x-oneuptime-probe-id`).
pub const PROBE_ID_HEADER: &str = "x-oneuptime-probe-id";
/// Header name carrying the URL-encoded Probe Key (`x-oneuptime-probe-key`).
pub const PROBE_KEY_HEADER: &str = "x-oneuptime-probe-key";
/// Response header indicating the server applied the probe's `syntheticLimit`.
pub const PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER: &str = "x-oneuptime-synthetic-limit-applied";
/// Response header telling the probe when its next monitor comes due (ms or `"none"`).
pub const PROBE_MONITORS_DUE_IN_HEADER: &str = "x-oneuptime-monitors-due-in-ms";
/// Value of `x-oneuptime-monitors-due-in-ms` when no monitors are scheduled.
pub const NO_MONITOR_DUE: &str = "none";

/// Exact capability list declared on every control-plane request, matching
/// `PROBE_CAPABILITIES` in `packages/Probe/Utils/ProbeAPIRequest.ts`.
pub const PROBE_CAPABILITIES: &[&str] = &[
    "networkDevicePing",
    "snmpTables",
    "snmpWalk",
    "dataSecurityScan",
    "dataSecuritySearchScan",
    "dataObservabilityCollect",
    "retryWhenBusy",
    "retryAllWorkWhenBusy",
    "totpCodes",
    "anyRequestBody",
    "hideSecretValuesInLogs",
    "snmpV3Context",
    "ldapAnswer",
];

/// Character set matching JavaScript `encodeURIComponent` (leaves `A-Z a-z 0-9 - _ . ! ~ * ' ( )` unescaped).
const URI_COMPONENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Encodes a header value identically to JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(input: &str) -> String {
    utf8_percent_encode(input, URI_COMPONENT_ENCODE_SET).to_string()
}

/// Decodes a URI-encoded header value identically to `ProbeKeyHeaders.read`.
pub fn decode_uri_component(input: &str) -> Option<String> {
    if input.is_empty() {
        return None;
    }
    // Percent-decoding never turns a non-empty input into an empty string.
    percent_decode_str(input)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
}

/// Builds `x-oneuptime-probe-id` and `x-oneuptime-probe-key` headers (URL-encoded).
pub fn build_probe_key_headers(probe_id: &str, probe_key: &str) -> Vec<(&'static str, String)> {
    if probe_id.is_empty() || probe_key.is_empty() {
        return Vec::new();
    }
    vec![
        (PROBE_ID_HEADER, encode_uri_component(probe_id)),
        (PROBE_KEY_HEADER, encode_uri_component(probe_key)),
    ]
}

/// ISO-8601 UTC millisecond timestamp codec (`2026-12-11T22:00:00.000Z`).
pub mod iso8601_utc {
    use super::*;

    /// Serializes a `DateTime<Utc>` as a plain ISO-8601 UTC string (`...Z`).
    pub fn serialize<S>(dt: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&dt.to_rfc3339_opts(SecondsFormat::Millis, true))
    }

    /// Deserializes a plain ISO-8601 UTC string (or `{ "_type": "DateTime", "value": "..." }`).
    pub fn deserialize<'de, D>(deserializer: D) -> Result<DateTime<Utc>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = Value::deserialize(deserializer)?;
        parse_datetime_value(&val).ok_or_else(|| serde::de::Error::custom("invalid ISO-8601 date"))
    }
}

/// Optional ISO-8601 UTC millisecond timestamp codec.
pub mod iso8601_utc_opt {
    use super::*;

    /// Serializes an `Option<DateTime<Utc>>` as a plain ISO-8601 UTC string or null.
    pub fn serialize<S>(dt: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match dt {
            Some(ts) => serializer.serialize_str(&ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
            None => serializer.serialize_none(),
        }
    }

    /// Deserializes an optional ISO-8601 UTC timestamp.
    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<DateTime<Utc>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<Value>::deserialize(deserializer)?;
        match opt {
            None | Some(Value::Null) => Ok(None),
            Some(val) => parse_datetime_value(&val)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom("invalid optional ISO-8601 date")),
        }
    }
}

fn parse_datetime_value(val: &Value) -> Option<DateTime<Utc>> {
    match val {
        Value::String(s) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc)),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc)),
        _ => None,
    }
}

/// Control-plane authentication body.
///
/// Field declaration order is **protocol-critical**: `"probeKey"` MUST be first
/// and `"probeId"` MUST be second so `ProbeReportOpening` can read credentials
/// from the leading bytes of large uploads without parsing the full JSON payload.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeAuthBody {
    /// Shared secret key (`"probeKey"` — MUST be serialized first).
    #[serde(rename = "probeKey")]
    pub probe_key: String,
    /// Probe identifier (`"probeId"` — MUST be serialized second).
    #[serde(rename = "probeId")]
    pub probe_id: String,
    /// Capabilities advertised by this probe build.
    #[serde(rename = "probeCapabilities")]
    pub probe_capabilities: Vec<String>,
    /// Semantic version string of this probe build.
    #[serde(rename = "probeVersion")]
    pub probe_version: String,
}

impl std::fmt::Debug for ProbeAuthBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeAuthBody")
            .field("probe_key", &"[REDACTED]")
            .field("probe_id", &self.probe_id)
            .field("probe_capabilities", &self.probe_capabilities)
            .field("probe_version", &self.probe_version)
            .finish()
    }
}

impl ProbeAuthBody {
    /// Constructs a `ProbeAuthBody` with the default capabilities of this probe build.
    pub fn new(
        probe_key: impl Into<String>,
        probe_id: impl Into<String>,
        probe_version: impl Into<String>,
    ) -> Self {
        Self {
            probe_key: probe_key.into(),
            probe_id: probe_id.into(),
            probe_capabilities: PROBE_CAPABILITIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            probe_version: probe_version.into(),
        }
    }
}

/// Envelope pairing `ProbeAuthBody` (flattened first!) with endpoint-specific fields.
#[derive(Debug, Clone, Serialize)]
pub struct AuthenticatedPayload<T: Serialize> {
    /// Flattened first so `"probeKey"` and `"probeId"` always appear at the start of JSON.
    #[serde(flatten)]
    pub auth: ProbeAuthBody,
    /// Endpoint-specific payload fields.
    #[serde(flatten)]
    pub payload: T,
}

/// Wire wrapper `{ "_type": "ObjectID", "value": "<uuid>" }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaggedObjectId(pub String);

impl TaggedObjectId {
    /// Creates a new `TaggedObjectId`.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the inner string ID.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Serialize for TaggedObjectId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(rename = "_type")]
            kind: &'static str,
            value: &'a str,
        }
        Wire {
            kind: "ObjectID",
            value: &self.0,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TaggedObjectId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = Value::deserialize(deserializer)?;
        match val {
            Value::String(s) => Ok(Self(s)),
            Value::Object(map) => map
                .get("value")
                .and_then(Value::as_str)
                .map(|s| Self(s.to_string()))
                .ok_or_else(|| serde::de::Error::custom("ObjectID missing string 'value'")),
            _ => Err(serde::de::Error::custom(
                "expected string or ObjectID wire object",
            )),
        }
    }
}

/// Wire wrapper `{ "_type": "URL"|"IP"|"Hostname", "value": "..." }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaggedDestination {
    /// `{ "_type": "URL", "value": "..." }`.
    Url(String),
    /// `{ "_type": "IP", "value": "..." }`.
    Ip(String),
    /// `{ "_type": "Hostname", "value": "..." }`.
    Hostname(String),
}

impl TaggedDestination {
    /// Returns the inner string value.
    pub fn value(&self) -> &str {
        match self {
            Self::Url(v) | Self::Ip(v) | Self::Hostname(v) => v.as_str(),
        }
    }
}

impl Serialize for TaggedDestination {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(rename = "_type")]
            kind: &'static str,
            value: &'a str,
        }
        let (kind, value) = match self {
            Self::Url(v) => ("URL", v.as_str()),
            Self::Ip(v) => ("IP", v.as_str()),
            Self::Hostname(v) => ("Hostname", v.as_str()),
        };
        Wire { kind, value }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TaggedDestination {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = Value::deserialize(deserializer)?;
        let Some(obj) = val.as_object() else {
            return Err(serde::de::Error::custom(
                "expected tagged destination object",
            ));
        };
        let kind = obj.get("_type").and_then(Value::as_str).unwrap_or("");
        let value = obj
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| serde::de::Error::custom("destination missing string 'value'"))?
            .to_string();
        match kind {
            "URL" => Ok(Self::Url(value)),
            "IP" => Ok(Self::Ip(value)),
            "Hostname" => Ok(Self::Hostname(value)),
            other => Err(serde::de::Error::custom(format!(
                "unsupported destination _type '{other}'"
            ))),
        }
    }
}

/// Wire wrapper `{ "_type": "Port", "value": <u16> }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaggedPort(pub u16);

impl Serialize for TaggedPort {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        #[derive(Serialize)]
        struct Wire {
            #[serde(rename = "_type")]
            kind: &'static str,
            value: u16,
        }
        Wire {
            kind: "Port",
            value: self.0,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TaggedPort {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = Value::deserialize(deserializer)?;
        match val {
            Value::Number(n) => n
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .map(Self)
                .ok_or_else(|| serde::de::Error::custom("port out of range")),
            Value::Object(map) => {
                let raw = map.get("value");
                let port = match raw {
                    Some(Value::Number(n)) => n.as_u64().and_then(|v| u16::try_from(v).ok()),
                    Some(Value::String(s)) => s.parse::<u16>().ok(),
                    _ => None,
                };
                port.map(Self)
                    .ok_or_else(|| serde::de::Error::custom("Port missing valid numeric 'value'"))
            }
            _ => Err(serde::de::Error::custom(
                "expected number or Port wire object",
            )),
        }
    }
}

/// Paginated `ListData` envelope `{ data, count, skip, limit }` returned by
/// `/monitor/list` and `/monitor-test/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListData<T> {
    /// Items in this page.
    pub data: Vec<T>,
    /// Total matching count.
    #[serde(default)]
    pub count: usize,
    /// Offset skipped.
    #[serde(default)]
    pub skip: usize,
    /// Requested limit.
    #[serde(default)]
    pub limit: usize,
}

impl<T> ListData<T>
where
    T: for<'de> Deserialize<'de>,
{
    /// Parses either a `{ data: [...], count, skip, limit }` envelope or a bare JSON array.
    pub fn from_json_value(value: Value) -> Result<Self, serde_json::Error> {
        if value.is_array() {
            let items: Vec<T> = serde_json::from_value(value)?;
            let count = items.len();
            return Ok(Self {
                data: items,
                count,
                skip: 0,
                limit: count,
            });
        }
        serde_json::from_value(value)
    }
}

/// Phase at which a probe network request failed (`RequestFailedPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestFailedPhase {
    /// DNS resolution failed.
    #[serde(rename = "DNS Resolution")]
    DnsResolution,
    /// TCP connection failed.
    #[serde(rename = "TCP Connection")]
    TcpConnection,
    /// TLS handshake failed.
    #[serde(rename = "TLS Handshake")]
    TlsHandshake,
    /// Request timed out.
    #[serde(rename = "Request Timeout")]
    RequestTimeout,
    /// Server responded with error status.
    #[serde(rename = "Server Response")]
    ServerResponse,
    /// Request was aborted.
    #[serde(rename = "Request Aborted")]
    RequestAborted,
    /// General network failure.
    #[serde(rename = "Network Error")]
    NetworkError,
    /// Certificate error.
    #[serde(rename = "Certificate Error")]
    CertificateError,
    /// Opaque target resolution/SSRF rejection phase.
    #[serde(rename = "Target Resolution")]
    TargetResolution,
    /// Unknown failure phase.
    #[serde(rename = "Unknown")]
    Unknown,
}

/// Detailed failure phase metadata (`RequestFailedDetails`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestFailedDetails {
    /// Failure phase.
    pub failed_phase: RequestFailedPhase,
    /// Optional error code (e.g. `ECONNREFUSED`, `ETIMEDOUT`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Human-readable description.
    pub error_description: String,
    /// Optional raw diagnostic error string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_error_message: Option<String>,
}

/// Per-attempt record matching `ProbeAttempt.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeAttempt {
    /// 1-based attempt number.
    pub attempt_number: u32,
    /// Timestamp when attempt started.
    #[serde(with = "iso8601_utc")]
    pub attempted_at: DateTime<Utc>,
    /// Timestamp when attempt settled.
    #[serde(with = "iso8601_utc")]
    pub response_received_at: DateTime<Utc>,
    /// Elapsed milliseconds for this attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_time_in_ms: Option<f64>,
    /// HTTP status code if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_code: Option<u16>,
    /// Whether this attempt succeeded.
    pub is_online: bool,
    /// Failure cause if this attempt failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
}

/// Per-phase HTTP timing breakdown (`HttpPhaseTimings.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpPhaseTimings {
    /// DNS lookup duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_lookup_in_ms: Option<f64>,
    /// TCP connect duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp_connect_in_ms: Option<f64>,
    /// TLS handshake duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_handshake_in_ms: Option<f64>,
    /// Time to first byte in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_to_first_byte_in_ms: Option<f64>,
    /// Response body download duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_in_ms: Option<f64>,
}

/// Per-phase Port connection timings (`PortMonitorTimings.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortMonitorTimings {
    /// DNS lookup duration in ms (absent for IP literals).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_lookup_in_ms: Option<f64>,
    /// TCP connect duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp_connect_in_ms: Option<f64>,
    /// Total connection duration in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_connection_in_ms: Option<f64>,
}

/// Cause why a Ping monitor fell back to TCP port 80 (`PingFallbackCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PingFallbackCause {
    /// Probe lacks ICMP capability (`CAP_NET_RAW` / `ping_group_range`).
    #[serde(rename = "no-icmp-on-probe")]
    NoIcmpOnProbe,
    /// Outbound ICMP is blocked between the probe and target.
    #[serde(rename = "icmp-blocked-outbound")]
    IcmpBlockedOutbound,
}

/// Ping TCP fallback descriptor (`PingFallback.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PingFallback {
    /// TCP port connected to (typically `80`).
    pub port: u16,
    /// Structured reason category.
    pub cause: PingFallbackCause,
    /// Human-readable self-check finding.
    pub reason: String,
}

/// Packet-level ICMP ping statistics (`PingMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PingMonitorResponse {
    /// Number of echo packets sent.
    pub packets_sent: u32,
    /// Number of echo replies received.
    pub packets_received: u32,
    /// Percentage of lost packets (`0.0..=100.0`).
    pub packet_loss_percent: f64,
    /// Minimum RTT in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_round_trip_time_in_ms: Option<f64>,
    /// Maximum RTT in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_round_trip_time_in_ms: Option<f64>,
    /// Mean RTT in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_round_trip_time_in_ms: Option<f64>,
    /// Standard deviation of RTT in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jitter_in_ms: Option<f64>,
    /// Optional reachability flag (used on network device polls).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_reachable: Option<bool>,
    /// Optional ping failure cause.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
}

/// Single hop in a network traceroute (`TraceRouteHop`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceRouteHop {
    /// 1-based TTL hop number.
    pub hop_number: u32,
    /// IP address of the hop, if answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Optional reverse DNS hostname.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// RTT in ms (note exact TS spelling `roundTripTimeInMS`).
    #[serde(rename = "roundTripTimeInMS", skip_serializing_if = "Option::is_none")]
    pub round_trip_time_in_ms: Option<f64>,
    /// Whether this hop timed out.
    pub is_timeout: bool,
}

/// Traceroute diagnostic result (`TraceRoute`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceRoute {
    /// Ordered hops.
    pub hops: Vec<TraceRouteHop>,
    /// Destination IP address.
    pub destination_address: String,
    /// Destination hostname if provided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_host_name: Option<String>,
    /// Whether traceroute reached the destination.
    pub is_complete: bool,
    /// Total hops recorded.
    pub total_hops: usize,
    /// Hop number where route failed, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_hop: Option<u32>,
    /// Optional failure explanation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_message: Option<String>,
}

/// DNS lookup diagnostic result (`DNSLookupResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsLookupResult {
    /// Queried hostname.
    pub host_name: String,
    /// Resolved IP addresses.
    pub resolved_addresses: Vec<String>,
    /// Resolution latency in ms (exact TS spelling `resolvedInMS`).
    #[serde(rename = "resolvedInMS")]
    pub resolved_in_ms: f64,
    /// Whether lookup succeeded.
    pub is_success: bool,
    /// Error message when lookup failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Combined DNS + traceroute network path evidence (`NetworkPathTrace.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPathTrace {
    /// DNS lookup details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_lookup: Option<DnsLookupResult>,
    /// Traceroute details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_route: Option<TraceRoute>,
    /// Capture timestamp (plain ISO-8601 UTC string).
    #[serde(with = "iso8601_utc")]
    pub timestamp: DateTime<Utc>,
}

/// SSL/TLS certificate check payload (`SslMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SslMonitorResponse {
    /// Whether a certificate was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_online: Option<bool>,
    /// Whether the last attempt ran out of time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Why no certificate was read, or why it is not valid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
    /// Every attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// How many there were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
    /// Strict TLS validation verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_valid_certificate: Option<bool>,
    /// Human-readable validation error when invalid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate_validation_error: Option<String>,
    /// Stable error code (`CERT_HAS_EXPIRED`, `DEPTH_ZERO_SELF_SIGNED_CERT`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate_validation_error_code: Option<String>,
    /// True only when leaf issuer == subject or self-signed chain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_self_signed: Option<bool>,
    /// Issuer revocation verdict (`"Not Revoked"`, `"Revoked"`, or `"Unknown"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_status: Option<String>,
    /// Revocation source (`"Stapled OCSP"`, `"OCSP"`, or `"CRL"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_check_method: Option<String>,
    /// Timestamp when the issuer revoked the certificate.
    #[serde(
        default,
        with = "iso8601_utc_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub revoked_at: Option<DateTime<Utc>>,
    /// Human-readable CRL revocation reason (`"Key Compromise"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_reason: Option<String>,
    /// Explanation when `revocation_status` is `"Unknown"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revocation_check_error: Option<String>,
    /// Certificate NotBefore timestamp.
    #[serde(
        default,
        with = "iso8601_utc_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<DateTime<Utc>>,
    /// Certificate NotAfter timestamp.
    #[serde(
        default,
        with = "iso8601_utc_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_at: Option<DateTime<Utc>>,
    /// Subject Common Name (`CN`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub common_name: Option<String>,
    /// Subject Organizational Unit (`OU`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organizational_unit: Option<String>,
    /// Subject Organization (`O`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// Subject Locality (`L`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locality: Option<String>,
    /// Subject State/Province (`ST`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Subject Country (`C`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    /// Issuer summary string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// Serial number hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// SHA-1 colon-delimited fingerprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// SHA-256 colon-delimited fingerprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint256: Option<String>,
    /// Subject Alternative Names extracted from the leaf certificate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_alt_names: Option<Vec<String>>,
    /// Negotiated TLS protocol (e.g. `"TLSv1.3"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_protocol: Option<String>,
    /// Negotiated TLS cipher suite name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_cipher: Option<String>,
    /// Leaf certificate public key algorithm summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_key_algorithm: Option<String>,
    /// Whether the server negotiated or accepted a post-quantum hybrid key exchange (ML-KEM).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_post_quantum_key_exchange: Option<bool>,
    /// Named post-quantum hybrid group negotiated (e.g. `"X25519MLKEM768"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_quantum_key_exchange_group: Option<String>,
    /// TLS handshake latency in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_time_in_ms: Option<f64>,
}

/// DNS record types supported by `DnsMonitor` (`DnsRecordType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DnsRecordType {
    /// IPv4 address record (1).
    A,
    /// IPv6 address record (28).
    AAAA,
    /// Canonical name record (5).
    CNAME,
    /// Mail exchange record (15).
    MX,
    /// Authoritative nameserver record (2).
    NS,
    /// Text record (16).
    TXT,
    /// Start of authority record (6).
    SOA,
    /// Pointer record (12).
    PTR,
    /// Service locator record (33).
    SRV,
    /// Certification authority authorization record (257).
    CAA,
}

impl DnsRecordType {
    /// DNS wire RRTYPE number (RFC 1035 / IANA).
    pub const fn wire_code(self) -> u16 {
        match self {
            Self::A => 1,
            Self::NS => 2,
            Self::CNAME => 5,
            Self::SOA => 6,
            Self::PTR => 12,
            Self::MX => 15,
            Self::TXT => 16,
            Self::AAAA => 28,
            Self::SRV => 33,
            Self::CAA => 257,
        }
    }

    /// Converts an IANA RRTYPE number back into a `DnsRecordType`.
    pub const fn from_wire_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::A),
            2 => Some(Self::NS),
            5 => Some(Self::CNAME),
            6 => Some(Self::SOA),
            12 => Some(Self::PTR),
            15 => Some(Self::MX),
            16 => Some(Self::TXT),
            28 => Some(Self::AAAA),
            33 => Some(Self::SRV),
            257 => Some(Self::CAA),
            _ => None,
        }
    }
}

/// Single DNS answer record (`DnsRecordResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsRecordResponse {
    /// DNS record type.
    #[serde(rename = "type")]
    pub record_type: DnsRecordType,
    /// Formatted record value.
    pub value: String,
    /// Record TTL in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u32>,
}

/// DNS monitor result payload (`DnsMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsMonitorResponse {
    /// Whether DNS resolution succeeded.
    pub is_online: bool,
    /// Query latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary (empty when online).
    pub failure_cause: String,
    /// Returned DNS records.
    pub records: Vec<DnsRecordResponse>,
    /// Whether DNSSEC AD bit was set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_dnssec_valid: Option<bool>,
    /// Whether the query timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// DNSKEY record extracted by `DnssecMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecKeyRecord {
    /// DNSKEY flags (e.g. 256 ZSK, 257 KSK).
    pub flags: u16,
    /// DNSSEC algorithm number.
    pub algorithm: u8,
    /// RFC 4034 Appendix B key tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_tag: Option<u16>,
}

/// DS record extracted by `DnssecMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecDsRecord {
    /// Referenced DNSKEY key tag.
    pub key_tag: u16,
    /// DNSSEC algorithm number.
    pub algorithm: u8,
    /// Digest type (e.g. 2 = SHA-256).
    pub digest_type: u8,
    /// Uppercase hex digest.
    pub digest: String,
}

/// RRSIG record extracted by `DnssecMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecRrsigRecord {
    /// Covered RR type name (e.g. `"A"`, `"DNSKEY"`).
    pub type_covered: String,
    /// DNSSEC algorithm number.
    pub algorithm: u8,
    /// Signer zone name.
    pub signer_name: String,
    /// Key tag of signing DNSKEY.
    pub key_tag: u16,
    /// ISO-8601 inception timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inception: Option<String>,
    /// ISO-8601 expiration timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<String>,
}

/// Per-resolver DNSSEC validation check (`DnssecResolverCheck`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecResolverCheck {
    /// Resolver address.
    pub resolver: String,
    /// Whether the resolver set the AD bit.
    pub ad_flag: bool,
    /// Whether validating query returned SERVFAIL while CD=1 succeeded.
    pub servfail_when_validating: bool,
    /// Optional error description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Per-nameserver consistency check (`DnssecNameserverCheck`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecNameserverCheck {
    /// Authoritative nameserver hostname/IP.
    pub name_server: String,
    /// Observed SOA serial.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soa_serial: Option<String>,
    /// Observed RRSIG expiration ISO string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rrsig_expiration: Option<String>,
    /// Optional error description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// DNSSEC monitor response payload (`DnssecMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnssecMonitorResponse {
    /// Whether the check succeeded.
    pub is_online: bool,
    /// Total response time in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Evaluated domain name.
    pub domain_name: String,
    /// Whether check timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Whether zone has DNSKEY/RRSIG records.
    pub is_zone_signed: bool,
    /// DNSKEY records found.
    pub dnskeys: Vec<DnssecKeyRecord>,
    /// Parent DS records found.
    pub parent_ds_records: Vec<DnssecDsRecord>,
    /// Whether parent DS record is present.
    pub is_parent_ds_present: bool,
    /// RRSIG records found.
    pub rrsigs: Vec<DnssecRrsigRecord>,
    /// Earliest RRSIG expiration ISO-8601 string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earliest_signature_expiration: Option<String>,
    /// Days until earliest signature expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_until_signature_expiry: Option<f64>,
    /// Resolver checks performed.
    pub resolver_checks: Vec<DnssecResolverCheck>,
    /// Whether all answering resolvers agreed AD=true.
    pub resolver_consensus_ad: bool,
    /// Nameserver checks performed.
    pub nameserver_checks: Vec<DnssecNameserverCheck>,
    /// Whether authoritative nameservers reported matching SOA serials.
    pub is_nameserver_consistent: bool,
    /// Overall DNSSEC chain validity verdict.
    pub is_chain_valid: bool,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Domain lookup protocol (`DomainLookupMethod.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DomainLookupMethod {
    /// Prefer RDAP and fall back to WHOIS.
    Auto,
    /// RDAP JSON lookup (RFC 9083).
    #[serde(rename = "RDAP")]
    Rdap,
    /// WHOIS text lookup (RFC 3912).
    #[serde(rename = "WHOIS")]
    Whois,
}

/// Domain registration monitor response (`DomainMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainMonitorResponse {
    /// Whether lookup succeeded.
    pub is_online: bool,
    /// Lookup duration in ms.
    pub response_time_in_ms: f64,
    /// Failure cause string.
    pub failure_cause: String,
    /// Normalized domain name.
    pub domain_name: String,
    /// Registrar display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registrar: Option<String>,
    /// Registrar URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registrar_url: Option<String>,
    /// Domain registration creation date (ISO-8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_date: Option<String>,
    /// Domain last update date (ISO-8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_date: Option<String>,
    /// Domain expiration date (ISO-8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_date: Option<String>,
    /// Authoritative nameservers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_servers: Option<Vec<String>>,
    /// DNSSEC status (`signedDelegation` / `unsigned`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dnssec: Option<String>,
    /// EPP status codes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_status: Option<Vec<String>>,
    /// Whether lookup timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
    /// Protocol that produced this record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup_method: Option<DomainLookupMethod>,
}

/// NTP 2-bit Leap Indicator (`NtpLeapIndicator.ts`), serialized as numeric `0..=3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NtpLeapIndicator {
    /// 0: no warning.
    NoWarning = 0,
    /// 1: last minute of the day has 61 seconds.
    LastMinuteHas61Seconds = 1,
    /// 2: last minute of the day has 59 seconds.
    LastMinuteHas59Seconds = 2,
    /// 3: alarm condition (clock unsynchronized).
    Unsynchronized = 3,
}

impl NtpLeapIndicator {
    /// Converts a 2-bit header value (`0..=3`) to `NtpLeapIndicator`.
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0 => Self::NoWarning,
            1 => Self::LastMinuteHas61Seconds,
            2 => Self::LastMinuteHas59Seconds,
            _ => Self::Unsynchronized,
        }
    }
}

impl Serialize for NtpLeapIndicator {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for NtpLeapIndicator {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let n = u8::deserialize(deserializer)?;
        Ok(Self::from_bits(n))
    }
}

/// NTP monitor response (`NtpMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NtpMonitorResponse {
    /// Whether the server answered this SNTP request.
    pub is_online: bool,
    /// Whether the server is synchronized (`stratum 1..=15`, `leapIndicator != 3`, valid times).
    pub is_synchronized: bool,
    /// Monotonic exchange time in ms.
    pub response_time_in_ms: f64,
    /// Failure cause string.
    pub failure_cause: String,
    /// Whether the UDP exchange timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Failure details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_failed_details: Option<RequestFailedDetails>,
    /// Resolved IP address queried.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_address: Option<String>,
    /// UDP port queried.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// DNS lookup latency in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_lookup_in_ms: Option<f64>,
    /// NTP version from reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u8>,
    /// Leap indicator (`0..=3`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leap_indicator: Option<NtpLeapIndicator>,
    /// Stratum (`0` KoD, `1..=15` synced, `16` unsynced).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stratum: Option<u8>,
    /// 4-character Kiss-o'-Death code when stratum == 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kiss_code: Option<String>,
    /// Reference identifier (ASCII for stratum 1, IPv4/hex for stratum >= 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_id: Option<String>,
    /// Poll interval in seconds (`2^poll`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_interval_in_seconds: Option<f64>,
    /// Clock precision in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub precision_in_ms: Option<f64>,
    /// Root delay in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_delay_in_ms: Option<f64>,
    /// Root dispersion in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_dispersion_in_ms: Option<f64>,
    /// ISO-8601 reference timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_time: Option<String>,
    /// ISO-8601 server transmit timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_time: Option<String>,
    /// Clock offset `((T2 - T1) + (T3 - T4)) / 2` in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_offset_in_ms: Option<f64>,
    /// Network round-trip delay `(T4 - T1) - (T3 - T2)` in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_trip_delay_in_ms: Option<f64>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// External status page provider formats (`ExternalStatusPageProviderType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalStatusPageProviderType {
    /// Atlassian Statuspage JSON API.
    #[serde(rename = "Atlassian Statuspage")]
    AtlassianStatuspage,
    /// incident.io status page JSON.
    #[serde(rename = "incident.io")]
    IncidentIo,
    /// OneUptime public status page summary JSON.
    #[serde(rename = "OneUptime Status Page")]
    OneUptime,
    /// RSS 2.0 XML feed.
    #[serde(rename = "RSS")]
    Rss,
    /// Atom XML feed.
    #[serde(rename = "Atom")]
    Atom,
    /// Auto-detect provider format.
    #[serde(rename = "Auto")]
    Auto,
}

impl ExternalStatusPageProviderType {
    /// Canonical provider display string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AtlassianStatuspage => "Atlassian Statuspage",
            Self::IncidentIo => "incident.io",
            Self::OneUptime => "OneUptime Status Page",
            Self::Rss => "RSS",
            Self::Atom => "Atom",
            Self::Auto => "Auto",
        }
    }
}

/// Component status entry (`ExternalStatusPageComponentStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalStatusPageComponentStatus {
    /// Component name.
    pub name: String,
    /// Normalized component status (e.g. `"operational"`, `"degraded_performance"`, `"major_outage"`).
    pub status: String,
    /// Optional component description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional parent component group name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
}

/// External status page monitor response (`ExternalStatusPageMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalStatusPageMonitorResponse {
    /// Whether status page fetch & parse succeeded.
    pub is_online: bool,
    /// Normalized overall status (`"operational"`, `"degraded"`, `"partial_outage"`, `"major_outage"`, `"maintenance"`, `"unknown"`).
    pub overall_status: String,
    /// In-scope component statuses.
    pub component_statuses: Vec<ExternalStatusPageComponentStatus>,
    /// Count of active incidents affecting in-scope components.
    pub active_incident_count: usize,
    /// Fetch latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Detected or configured provider name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Configured component group filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_group_name: Option<String>,
    /// Single legacy component name filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_name: Option<String>,
    /// Configured component name filters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_names: Option<Vec<String>>,
    /// Configured component names not found on the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmatched_component_names: Option<Vec<String>>,
    /// Active incidents affecting components outside scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incidents_outside_scope_count: Option<usize>,
    /// Names of counted active incidents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_incident_names: Option<Vec<String>>,
    /// Optional raw body preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_body: Option<String>,
    /// Whether fetch timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Master monitor evaluation response sent to `/probe/response/ingest-batch`,
/// `/probe/response/ingest`, and `/probe/response/monitor-test-ingest/:testId`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeMonitorResponse {
    /// Project identifier (`{ "_type": "ObjectID", "value": "..." }`).
    pub project_id: TaggedObjectId,
    /// Reachability verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_online: Option<bool>,
    /// Monitored destination (`URL` / `IP` / `Hostname`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_destination: Option<TaggedDestination>,
    /// Monitored port (`{ "_type": "Port", "value": <u16> }`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_destination_port: Option<TaggedPort>,
    /// Primary check latency in ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_time_in_ms: Option<f64>,
    /// HTTP status code if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_code: Option<u16>,
    /// HTTP response headers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_headers: Option<BTreeMap<String, String>>,
    /// HTTP response body (string or JSON object).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_body: Option<Value>,
    /// Monitor step identifier (`ObjectID`).
    pub monitor_step_id: TaggedObjectId,
    /// Monitor identifier (`ObjectID`).
    pub monitor_id: TaggedObjectId,
    /// Probe identifier (`ObjectID`).
    pub probe_id: TaggedObjectId,
    /// Failure description (empty string when healthy).
    pub failure_cause: String,
    /// Detailed failure phase metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_failed_details: Option<RequestFailedDetails>,
    /// SSL certificate result payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssl_response: Option<SslMonitorResponse>,
    /// Synthetic monitor browser results.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synthetic_monitor_response: Option<Vec<SyntheticMonitorResponse>>,
    /// Custom code script execution result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_code_monitor_response: Option<CustomCodeMonitorResponse>,
    /// SNMP poll result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_response: Option<SnmpMonitorResponse>,
    /// Event-driven SNMP trap result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_trap_response: Option<SnmpTrap>,
    /// Packet-level ICMP ping stats.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ping_response: Option<PingMonitorResponse>,
    /// Failure diagnostic path trace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_path_trace: Option<NetworkPathTrace>,
    /// HTTP per-phase timings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_timings: Option<HttpPhaseTimings>,
    /// Port connect per-phase timings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_timings: Option<PortMonitorTimings>,
    /// Ping TCP port-80 fallback metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ping_fallback: Option<PingFallback>,
    /// DNS query result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_response: Option<DnsMonitorResponse>,
    /// Domain RDAP/WHOIS result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain_response: Option<DomainMonitorResponse>,
    /// DNSSEC validation result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dnssec_response: Option<DnssecMonitorResponse>,
    /// NTP exchange result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ntp_response: Option<NtpMonitorResponse>,
    /// SQL query result projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql_query_monitor_response: Option<SqlMonitorResponse>,
    /// Database catalog health metrics result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_monitor_response: Option<DatabaseMonitorResponse>,
    /// External status page result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_status_page_response: Option<ExternalStatusPageMonitorResponse>,
    /// Timestamp when check ran (plain ISO-8601 UTC string).
    #[serde(with = "iso8601_utc")]
    pub monitored_at: DateTime<Utc>,
    /// Whether the check timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

impl ProbeMonitorResponse {
    /// Creates a minimal skeleton `ProbeMonitorResponse` populated with required IDs and timestamp.
    pub fn new(
        project_id: impl Into<String>,
        monitor_id: impl Into<String>,
        monitor_step_id: impl Into<String>,
        probe_id: impl Into<String>,
    ) -> Self {
        Self {
            project_id: TaggedObjectId::new(project_id),
            is_online: None,
            monitor_destination: None,
            monitor_destination_port: None,
            response_time_in_ms: None,
            response_code: None,
            response_headers: None,
            response_body: None,
            monitor_step_id: TaggedObjectId::new(monitor_step_id),
            monitor_id: TaggedObjectId::new(monitor_id),
            probe_id: TaggedObjectId::new(probe_id),
            failure_cause: String::new(),
            request_failed_details: None,
            ssl_response: None,
            synthetic_monitor_response: None,
            custom_code_monitor_response: None,
            snmp_response: None,
            snmp_trap_response: None,
            ping_response: None,
            network_path_trace: None,
            http_timings: None,
            port_timings: None,
            ping_fallback: None,
            dns_response: None,
            domain_response: None,
            dnssec_response: None,
            ntp_response: None,
            sql_query_monitor_response: None,
            database_monitor_response: None,
            external_status_page_response: None,
            monitored_at: Utc::now(),
            is_timeout: None,
            probe_attempts: None,
            total_attempts: None,
        }
    }
}

/// Passive syslog message forwarded to `/probe/syslog` (`SyslogMessage.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyslogMessage {
    /// Source device IP address.
    pub source_ip_address: String,
    /// RFC 5424 facility code (`0..=23`, default `1` user).
    pub facility: u8,
    /// RFC 5424 severity code (`0..=7`, default `5` notice).
    pub severity: u8,
    /// Parsed message timestamp (plain ISO-8601 UTC string).
    #[serde(with = "iso8601_utc")]
    pub timestamp: DateTime<Utc>,
    /// Parsed hostname if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Parsed app-name / tag if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// Message text body.
    pub message: String,
    /// UTC receive timestamp (plain ISO-8601 string).
    #[serde(with = "iso8601_utc")]
    pub received_at: DateTime<Utc>,
    /// Raw line as received (capped at `65536` chars).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

/// Flow export wire format (`NetworkFlowFormat.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NetworkFlowFormat {
    /// NetFlow v5.
    #[serde(rename = "NetFlow v5")]
    NetFlowV5,
    /// NetFlow v9.
    #[serde(rename = "NetFlow v9")]
    NetFlowV9,
    /// IPFIX (v10).
    #[serde(rename = "IPFIX")]
    Ipfix,
    /// sFlow v5.
    #[serde(rename = "sFlow")]
    SFlow,
}

/// Normalized network flow record forwarded to `/probe/network-flow` (`NetworkFlowRecord.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkFlowRecord {
    /// Exporter router/switch IP address.
    pub exporter_ip_address: String,
    /// Traffic source IP address.
    pub source_ip_address: String,
    /// Traffic destination IP address.
    pub destination_ip_address: String,
    /// Source port (`0` when protocol has no ports or folded ephemeral).
    pub source_port: u16,
    /// Destination port (`0` when protocol has no ports or folded ephemeral).
    pub destination_port: u16,
    /// IANA IP protocol number (`6` TCP, `17` UDP, `1` ICMP, ...).
    pub protocol_number: u8,
    /// Estimated total bytes (scaled by sampling rate).
    pub octets: u64,
    /// Estimated total packets (scaled by sampling rate).
    pub packets: u64,
    /// Flow start wall-clock timestamp (plain ISO-8601 UTC string).
    #[serde(with = "iso8601_utc")]
    pub flow_start_at: DateTime<Utc>,
    /// Flow end wall-clock timestamp (plain ISO-8601 UTC string).
    #[serde(with = "iso8601_utc")]
    pub flow_end_at: DateTime<Utc>,
    /// SNMP input interface index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_interface_index: Option<u32>,
    /// SNMP output interface index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_interface_index: Option<u32>,
    /// Cumulative TCP flags bitmask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp_flags: Option<u8>,
    /// IP Type-of-Service / DSCP byte.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tos: Option<u8>,
    /// Export format name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_format: Option<NetworkFlowFormat>,
    /// Sampling rate (`1` = unsampled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_rate: Option<u32>,
    /// Number of raw flow records aggregated into this entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_count: Option<u32>,
}

/// Offline self-check status report sent to `/probe/status-report/offline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeStatusReport {
    /// Whether ICMP ping check failed.
    pub is_ping_check_offline: bool,
    /// Whether website check failed.
    pub is_website_check_offline: bool,
    /// Whether TCP port check failed.
    pub is_port_check_offline: bool,
    /// Probe hostname.
    pub hostname: String,
}

#[cfg(test)]
mod tests;
