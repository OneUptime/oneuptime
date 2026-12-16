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

use chrono::{DateTime, SecondsFormat, Utc};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// SQL query monitor compact projection (`SqlMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlMonitorResponse {
    /// Whether query succeeded.
    pub is_online: bool,
    /// Execution latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Number of returned rows (capped at `maxRows`), or `null` on error.
    pub row_count: Option<usize>,
    /// First cell of the first row, or `null`.
    pub scalar_value: Option<Value>,
    /// First row as JSON object, or `null`.
    pub first_row: Option<serde_json::Map<String, Value>>,
    /// True if result was truncated at `maxRows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_rows_capped: Option<bool>,
    /// Sanitized DB error message (never contains DSN/passwords).
    pub query_error: Option<String>,
    /// Whether execution timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Reason a database health metric group could not be collected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DatabaseMetricGroupUnavailableReason {
    /// Monitoring login lacks the required grant.
    MissingPermission,
    /// Engine/version does not support this metric group.
    NotSupportedByEngine,
    /// Group query timed out.
    Timeout,
    /// Other sanitized error.
    Error,
}

/// Per-group partial collection failure detail (`DatabaseMetricGroupStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMetricGroupStatus {
    /// Metric group name (e.g. `"connections"`, `"replication"`, `"locks"`).
    pub group: String,
    /// Closed-set unavailability reason.
    pub reason: DatabaseMetricGroupUnavailableReason,
    /// Sanitized operator-facing explanation.
    pub message: String,
    /// Copy-pasteable remediation SQL/GRANT when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Database health monitor response (`DatabaseMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMonitorResponse {
    /// True iff baseline connection & probe query succeeded.
    pub is_online: bool,
    /// Baseline connection + probe time in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Collected numeric catalog metrics keyed by `MonitorMetricType` string.
    pub metrics: BTreeMap<String, f64>,
    /// Metric groups that produced values.
    pub collected_groups: Vec<String>,
    /// Metric groups skipped/failed without failing overall `isOnline`.
    pub unavailable_groups: Vec<DatabaseMetricGroupStatus>,
    /// Engine version reported by the database server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
    /// Platform variant (e.g. `"Azure SQL Database"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_platform: Option<String>,
    /// Sanitized connection error when offline.
    pub connection_error: Option<String>,
    /// Whether baseline connect timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// SNMP varbind data types (`SnmpDataType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnmpDataType {
    /// ASN.1 INTEGER (0x02).
    Integer,
    /// ASN.1 OCTET STRING (0x04).
    OctetString,
    /// ASN.1 OBJECT IDENTIFIER (0x06).
    ObjectIdentifier,
    /// SNMP IpAddress (0x40).
    IpAddress,
    /// Legacy Counter alias.
    Counter,
    /// SNMP Counter32 (0x41).
    Counter32,
    /// Legacy Gauge alias.
    Gauge,
    /// SNMP Gauge32 (0x42).
    Gauge32,
    /// SNMP TimeTicks (0x43).
    TimeTicks,
    /// SNMP Opaque (0x44).
    Opaque,
    /// SNMP Counter64 (0x46).
    Counter64,
    /// SNMPv2 NoSuchObject (0x80).
    NoSuchObject,
    /// SNMPv2 NoSuchInstance (0x81).
    NoSuchInstance,
    /// SNMPv2 EndOfMibView (0x82).
    EndOfMibView,
    /// ASN.1 NULL (0x05).
    Null,
    /// ASN.1 BOOLEAN (0x01).
    Boolean,
    /// Unrecognized tag.
    Unknown,
}

/// Single OID varbind result (`SnmpOidResponse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpOidResponse {
    /// Numeric dotted OID.
    pub oid: String,
    /// Optional friendly OID name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Scalar value (`string | number | null`).
    pub value: Value,
    /// Exact `SnmpDataType`.
    #[serde(rename = "type")]
    pub data_type: SnmpDataType,
}

/// SNMPv2 system group metadata (`SnmpSystemInfo.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpSystemInfo {
    /// `sysDescr.0` (`1.3.6.1.2.1.1.1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_descr: Option<String>,
    /// `sysName.0` (`1.3.6.1.2.1.1.5.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_name: Option<String>,
    /// `sysObjectID.0` (`1.3.6.1.2.1.1.2.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_object_id: Option<String>,
    /// `sysLocation.0` (`1.3.6.1.2.1.1.6.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_location: Option<String>,
    /// `sysContact.0` (`1.3.6.1.2.1.1.4.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_contact: Option<String>,
    /// `sysUpTime.0` converted from hundredths of a second to seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_up_time_seconds: Option<u64>,
    /// Agent SNMP engine ID in uppercase hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_engine_id: Option<String>,
}

/// Fibre Channel port metrics and state (`SnmpFibreChannelPort` in `SnmpFibreChannel.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpFibreChannelPort {
    /// Fabric port type (`"E"`, `"F"`, `"FL"`, `"TE"`, `"NP"`, `"Auto"`, `"Other"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_type: Option<String>,
    /// Switch-reported reason when port is down (`"No light"`, `"Link failure"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub down_reason: Option<String>,
    /// Cumulative Fibre Channel counters (`crcErrors`, `invalidTransmissionWords`, `linkFailures`,
    /// `lossOfSync`, `lossOfSignal`, `discards`, `timeoutDiscards`, `creditLoss`, `bbCreditZero`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counters: Option<BTreeMap<String, u64>>,
    /// Server-computed per-second growth rates (absent on probe reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rates_per_second: Option<BTreeMap<String, f64>>,
}

/// Device-reported optical transceiver warning/alarm thresholds (`TransceiverThresholds`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverThresholds {
    /// Low alarm threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_alarm: Option<f64>,
    /// Low warning threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_warning: Option<f64>,
    /// High warning threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_warning: Option<f64>,
    /// High alarm threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_alarm: Option<f64>,
}

/// Single optical transceiver DOM reading (`TransceiverReading`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverReading {
    /// Reading value in canonical display units (°C, V, mA, dBm).
    pub value: f64,
    /// Optional lane number for multi-lane optics (QSFP/QSFP28).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<u32>,
}

/// One measurement category (e.g. `rxPower`, `temperature`) with readings and optional thresholds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverMeasurement {
    /// Observed readings for this measurement kind.
    pub readings: Vec<SnmpTransceiverReading>,
    /// Optional device-reported thresholds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<SnmpTransceiverThresholds>,
}

/// Optical transceiver DOM snapshot for one switch port (`SnmpTransceiverResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverResult {
    /// IF-MIB `ifIndex` of the port holding this transceiver.
    pub interface_index: u32,
    /// Module vendor name (e.g. `"Cisco"`, `"Arista"`, `"Finisar"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Module part number / model name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_number: Option<String>,
    /// Module serial number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// Module hardware revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Module type description (e.g. `"SFP+ 10GBASE-LR"`).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub transceiver_type: Option<String>,
    /// Optical wavelength in nanometers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wavelength_nm: Option<f64>,
    /// Measurements keyed by canonical kind (`temperature`, `voltage`, `biasCurrent`, `txPower`, `rxPower`).
    pub measurements: BTreeMap<String, SnmpTransceiverMeasurement>,
    /// Active fault flags (`"rxLossOfSignal"`, `"txFault"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faults: Option<Vec<String>>,
    /// Source MIB name (`"ENTITY-SENSOR-MIB"`, `"CISCO-ENTITY-SENSOR-MIB"`, `"JUNIPER-DOM-MIB"`, etc.).
    pub source: String,
}

/// IF-MIB interface entry (`SnmpInterface.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpInterface {
    /// Interface index (`ifIndex`).
    pub interface_index: u32,
    /// Interface name (`ifName` or `ifDescr`).
    pub name: String,
    /// Interface alias (`ifAlias`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// `ifOperStatus == 1`.
    pub is_operationally_up: bool,
    /// `ifAdminStatus == 1`.
    pub is_administratively_up: bool,
    /// Colon-separated lowercase MAC address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    /// IANA `ifType`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_type: Option<u32>,
    /// Interface speed in bits per second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_in_bits_per_second: Option<u64>,
    /// Cumulative inbound octets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_octets: Option<u64>,
    /// Cumulative outbound octets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_octets: Option<u64>,
    /// Cumulative inbound errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_errors: Option<u64>,
    /// Cumulative outbound errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_errors: Option<u64>,
    /// Cumulative inbound discards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_discards: Option<u64>,
    /// Cumulative outbound discards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_discards: Option<u64>,
    /// Optional Fibre Channel port state and counters (`SnmpFibreChannelPort`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fibre_channel: Option<SnmpFibreChannelPort>,
}

/// Single walked SNMP table row (`SnmpTableResultRow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTableResultRow {
    /// Dotted row index suffix after column OID.
    pub index: String,
    /// Column OID -> scalar value.
    pub values: BTreeMap<String, Value>,
}

/// Raw walked SNMP table (`SnmpTableResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTableResult {
    /// Table definition key.
    pub key: String,
    /// Walked rows.
    pub rows: Vec<SnmpTableResultRow>,
    /// True if stopped at `maxRows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_truncated: Option<bool>,
    /// Failure cause when this table failed to walk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
}

/// LLDP neighbor discovered from `LLDP-MIB::lldpRemTable` (`LldpNeighbor.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LldpNeighbor {
    /// Local port number / ifIndex (`lldpRemLocalPortNum`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_interface_index: Option<u32>,
    /// Remote chassis identifier (`lldpRemChassisId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_chassis_id: Option<String>,
    /// Remote port identifier (`lldpRemPortId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port_id: Option<String>,
    /// Remote system name (`lldpRemSysName`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_sys_name: Option<String>,
    /// Remote IPv4 management address from `lldpRemManAddrTable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip_address: Option<String>,
}

/// CDP neighbor discovered from `CISCO-CDP-MIB::cdpCacheTable` (`CdpNeighbor.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpNeighbor {
    /// Local interface index (`cdpCacheIfIndex`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_interface_index: Option<u32>,
    /// Remote device ID (`cdpCacheDeviceId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_device_id: Option<String>,
    /// Remote port ID (`cdpCacheDevicePort`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port_id: Option<String>,
    /// Remote platform description (`cdpCachePlatform`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_platform: Option<String>,
    /// Remote IPv4 management address (`cdpCacheAddress` when `cdpCacheAddressType == 1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip_address: Option<String>,
}

/// ARP / IP-to-media entry from `IP-MIB::ipNetToMediaTable` (`ArpEntry.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArpEntry {
    /// IPv4 address (`ipNetToMediaNetAddress`).
    pub ip_address: String,
    /// Colon-separated lowercase 6-octet MAC address (`ipNetToMediaPhysAddress`).
    pub mac_address: String,
    /// IF-MIB interface index (`ipNetToMediaIfIndex`).
    pub interface_index: u32,
    /// Decoded `ipNetToMediaType` (`"dynamic"`, `"static"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_type: Option<String>,
}

/// Bridge forwarding-database entry from `Q-BRIDGE-MIB` / `BRIDGE-MIB` (`FdbEntry.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FdbEntry {
    /// Colon-separated lowercase 6-octet MAC address.
    pub mac_address: String,
    /// Bridge port number (`dot1qTpFdbPort` / `dot1dTpFdbPort`).
    pub bridge_port: u32,
    /// IF-MIB `ifIndex` resolved via `dot1dBasePortIfIndex`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_index: Option<u32>,
    /// VLAN / FDB ID from `Q-BRIDGE-MIB`, `None` for `BRIDGE-MIB`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlan_id: Option<u32>,
    /// Decoded status (`"learned"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// SNMP poll response (`SnmpMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpMonitorResponse {
    /// Whether the SNMP poll succeeded.
    pub is_online: bool,
    /// Poll latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Returned OID varbinds.
    pub oid_responses: Vec<SnmpOidResponse>,
    /// Whether the poll timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
    /// Walked interfaces if interface monitoring was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interfaces: Option<Vec<SnmpInterface>>,
    /// Failure message if interface walk failed or truncated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_walk_failure: Option<String>,
    /// System group identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_info: Option<SnmpSystemInfo>,
    /// Walked custom SNMP tables.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_results: Option<Vec<SnmpTableResult>>,
    /// Walked optical transceiver DOM readings (when `collectTransceivers` is enabled).
    #[serde(
        rename = "transceiverResults",
        alias = "transceivers",
        skip_serializing_if = "Option::is_none"
    )]
    pub transceivers: Option<Vec<SnmpTransceiverResult>>,
    /// MIB source that answered the transceiver walk (`"ENTITY-SENSOR-MIB"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transceiver_source: Option<String>,
    /// Failure message if the optical transceiver walk failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transceiver_walk_failure: Option<String>,
    /// Optional ENTITY-MIB chassis identity (populated and cached across polls).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_info: Option<Value>,
    /// LLDP neighbors discovered during interface walk (`lldpNeighbors`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lldp_neighbors: Option<Vec<LldpNeighbor>>,
    /// CDP neighbors discovered during interface walk (`cdpNeighbors`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cdp_neighbors: Option<Vec<CdpNeighbor>>,
    /// ARP / IP-to-media entries collected when `collectEndpoints` is enabled (`arpEntries`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arp_entries: Option<Vec<ArpEntry>>,
    /// Forwarding-database entries collected when `collectEndpoints` is enabled (`fdbEntries`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fdb_entries: Option<Vec<FdbEntry>>,
}

/// SNMPv3 security level (`SnmpSecurityLevel.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnmpSecurityLevel {
    /// No authentication, no encryption.
    #[serde(rename = "noAuthNoPriv")]
    NoAuthNoPriv,
    /// Authentication without encryption.
    #[serde(rename = "authNoPriv")]
    AuthNoPriv,
    /// Authentication and encryption.
    #[serde(rename = "authPriv")]
    AuthPriv,
}

/// Single varbind carried in an SNMP trap (`SnmpTrapVarbind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTrapVarbind {
    /// Dotted OID string.
    pub oid: String,
    /// Formatted varbind string value.
    pub value: String,
}

/// Passive SNMP trap/inform forwarded by the probe (`SnmpTrap.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTrap {
    /// Source device IP address.
    pub source_ip_address: String,
    /// Normalized SNMPv2 notification OID.
    pub trap_oid: String,
    /// `"1"`, `"2c"`, or `"3"`.
    pub snmp_version: String,
    /// Community string for v1/v2c.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community: Option<String>,
    /// UTC receive timestamp (plain ISO-8601 string).
    #[serde(with = "iso8601_utc")]
    pub received_at: DateTime<Utc>,
    /// Trap variable bindings.
    pub varbinds: Vec<SnmpTrapVarbind>,
    /// True for SNMPv2c/v3 InformRequest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_inform: Option<bool>,
    /// SNMPv3 USM securityName.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_name: Option<String>,
    /// SNMPv3 security level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_level: Option<SnmpSecurityLevel>,
    /// SNMPv3 engine ID as uppercase hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_id: Option<String>,
    /// SNMPv3 credential holders that signed this trap (`SnmpV3CredentialHolders`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<Value>,
    /// SNMPv3 contextName when non-empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_name: Option<String>,
}

/// Custom metric emitted from CustomCode / Synthetic scripts (`CapturedMetric.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedMetric {
    /// Metric name.
    pub name: String,
    /// Numeric value.
    pub value: f64,
    /// Optional attribute map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<serde_json::Map<String, Value>>,
}

/// Script retry attempt entry (`RetryAttempt`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryAttempt {
    /// 1-based attempt number.
    pub attempt_number: u32,
    /// Script error on this attempt, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Execution time in ms (exact TS casing `executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
}

/// Custom Code monitor execution response (`CustomCodeMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCodeMonitorResponse {
    /// JSON-safe script return value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Script error message if execution threw, timed out, or hit resource limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Captured `console.log` lines.
    pub log_messages: Vec<String>,
    /// Metrics emitted via `oneuptime.captureMetric`.
    pub captured_metrics: Vec<CapturedMetric>,
    /// Total execution time in ms (exact TS casing `executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
    /// Retry attempt history when retries occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_attempts: Option<Vec<RetryAttempt>>,
    /// Total attempts executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Supported synthetic browser engines (`BrowserType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserType {
    /// Chromium.
    Chromium,
    /// Firefox.
    Firefox,
}

/// Supported synthetic viewport presets (`ScreenSizeType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenSizeType {
    /// Mobile viewport (`375x812`).
    Mobile,
    /// Tablet viewport (`768x1024`).
    Tablet,
    /// Desktop viewport (`1440x900`).
    Desktop,
}

impl ScreenSizeType {
    /// Viewport dimensions `(width, height)` in pixels, as the TS probe's
    /// `SyntheticMonitor.getViewportHeightAndWidth` gives them.
    pub const fn viewport(self) -> (u32, u32) {
        match self {
            Self::Mobile => (360, 640),
            Self::Tablet => (1024, 768),
            Self::Desktop => (1920, 1080),
        }
    }
}

/// Synthetic browser monitor response (`SyntheticMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyntheticMonitorResponse {
    /// JSON-safe script return value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Script or runtime error string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Captured `console.log` messages.
    pub log_messages: Vec<String>,
    /// Metrics emitted via `oneuptime.captureMetric`.
    pub captured_metrics: Vec<CapturedMetric>,
    /// Execution time in ms (`executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
    /// Base64-encoded screenshots keyed by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshots: Option<BTreeMap<String, String>>,
    /// Browser engine used.
    pub browser_type: BrowserType,
    /// Screen viewport preset used.
    pub screen_size_type: ScreenSizeType,
    /// Retry attempt history when retries occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_attempts: Option<Vec<RetryAttempt>>,
    /// Total attempts executed.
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
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn auth_body_serializes_probe_key_and_probe_id_first() -> Result<(), Box<dyn std::error::Error>>
    {
        let auth = ProbeAuthBody::new("my-secret-key", "probe-uuid-1", "18.7.0");
        let raw = serde_json::to_string(&auth)?;
        assert!(
            raw.starts_with(r#"{"probeKey":"my-secret-key","probeId":"probe-uuid-1","#),
            "unexpected auth key order: {raw}"
        );

        let wrapped = AuthenticatedPayload {
            auth: auth.clone(),
            payload: json!({ "limit": 50, "syntheticLimit": 4 }),
        };
        let wrapped_raw = serde_json::to_string(&wrapped)?;
        assert!(
            wrapped_raw.starts_with(r#"{"probeKey":"my-secret-key","probeId":"probe-uuid-1","#),
            "unexpected wrapped auth key order: {wrapped_raw}"
        );
        let roundtrip: ProbeAuthBody = serde_json::from_str(&raw)?;
        assert_eq!(roundtrip, auth);
        Ok(())
    }

    #[test]
    fn probe_key_headers_url_encode_and_decode() {
        let headers = build_probe_key_headers("probe/1", "key with spaces+=/!~*'()");
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].0, PROBE_ID_HEADER);
        assert_eq!(headers[0].1, "probe%2F1");
        assert_eq!(headers[1].0, PROBE_KEY_HEADER);
        assert_eq!(headers[1].1, "key%20with%20spaces%2B%3D%2F!~*'()");
        assert_eq!(
            decode_uri_component(&headers[1].1).as_deref(),
            Some("key with spaces+=/!~*'()")
        );
        assert_eq!(decode_uri_component(""), None);
        assert!(build_probe_key_headers("", "key").is_empty());
        assert!(build_probe_key_headers("id", "").is_empty());
    }

    #[test]
    fn probe_monitor_response_exact_wire_format() -> Result<(), Box<dyn std::error::Error>> {
        let fixed_ts = Utc
            .with_ymd_and_hms(2026, 12, 11, 22, 30, 0)
            .single()
            .ok_or("bad date")?;
        let mut resp =
            ProbeMonitorResponse::new("proj-1111", "mon-2222", "step-3333", "probe-4444");
        resp.is_online = Some(true);
        resp.monitor_destination = Some(TaggedDestination::Url("https://example.com".to_string()));
        resp.monitor_destination_port = Some(TaggedPort(443));
        resp.monitored_at = fixed_ts;
        resp.ntp_response = Some(NtpMonitorResponse {
            is_online: true,
            is_synchronized: true,
            response_time_in_ms: 12.5,
            failure_cause: String::new(),
            is_timeout: Some(false),
            request_failed_details: None,
            server_address: Some("1.2.3.4".to_string()),
            port: Some(123),
            dns_lookup_in_ms: Some(1.0),
            version: Some(4),
            leap_indicator: Some(NtpLeapIndicator::NoWarning),
            stratum: Some(2),
            kiss_code: None,
            reference_id: Some("10.0.0.1".to_string()),
            poll_interval_in_seconds: Some(64.0),
            precision_in_ms: Some(0.001),
            root_delay_in_ms: Some(2.0),
            root_dispersion_in_ms: Some(3.0),
            reference_time: None,
            server_time: None,
            clock_offset_in_ms: Some(-0.5),
            round_trip_delay_in_ms: Some(11.2),
            probe_attempts: None,
            total_attempts: Some(1),
        });

        let val = serde_json::to_value(&resp)?;
        assert_eq!(
            val["projectId"],
            json!({ "_type": "ObjectID", "value": "proj-1111" })
        );
        assert_eq!(
            val["monitorId"],
            json!({ "_type": "ObjectID", "value": "mon-2222" })
        );
        assert_eq!(
            val["monitorStepId"],
            json!({ "_type": "ObjectID", "value": "step-3333" })
        );
        assert_eq!(
            val["probeId"],
            json!({ "_type": "ObjectID", "value": "probe-4444" })
        );
        assert_eq!(
            val["monitorDestination"],
            json!({ "_type": "URL", "value": "https://example.com" })
        );
        assert_eq!(
            val["monitorDestinationPort"],
            json!({ "_type": "Port", "value": 443 })
        );
        assert_eq!(val["monitoredAt"], json!("2026-12-11T22:30:00.000Z"));
        assert_eq!(val["ntpResponse"]["leapIndicator"], json!(0));

        let roundtrip: ProbeMonitorResponse = serde_json::from_value(val)?;
        assert_eq!(roundtrip.project_id.as_str(), "proj-1111");
        assert_eq!(
            roundtrip
                .monitor_destination
                .as_ref()
                .map(TaggedDestination::value),
            Some("https://example.com")
        );
        assert_eq!(roundtrip.monitor_destination_port, Some(TaggedPort(443)));
        assert_eq!(roundtrip.monitored_at, fixed_ts);
        Ok(())
    }

    #[test]
    fn tagged_wrappers_list_data_and_enums_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        // TaggedObjectId accepts both tagged and plain string
        let plain_id: TaggedObjectId = serde_json::from_value(json!("abc"))?;
        assert_eq!(plain_id.as_str(), "abc");
        assert!(serde_json::from_value::<TaggedObjectId>(json!(123)).is_err());

        // TaggedDestination IP & Hostname
        for dest in [
            TaggedDestination::Ip("1.1.1.1".to_string()),
            TaggedDestination::Hostname("example.com".to_string()),
        ] {
            let v = serde_json::to_value(&dest)?;
            let back: TaggedDestination = serde_json::from_value(v)?;
            assert_eq!(back, dest);
        }
        assert!(serde_json::from_value::<TaggedDestination>(
            json!({"_type": "Other", "value": "x"})
        )
        .is_err());
        assert!(serde_json::from_value::<TaggedDestination>(json!("not-obj")).is_err());

        // TaggedPort accepts number, tagged number, tagged string
        assert_eq!(
            serde_json::from_value::<TaggedPort>(json!(80))?,
            TaggedPort(80)
        );
        assert_eq!(
            serde_json::from_value::<TaggedPort>(json!({"_type": "Port", "value": "443"}))?,
            TaggedPort(443)
        );
        assert!(serde_json::from_value::<TaggedPort>(json!("bad")).is_err());

        // ListData envelope and bare array
        let env_list: ListData<Value> = ListData::from_json_value(json!({
            "data": [{"_id": "m1"}],
            "count": 1,
            "skip": 0,
            "limit": 50
        }))?;
        assert_eq!(env_list.data.len(), 1);
        assert_eq!(env_list.count, 1);

        let arr_list: ListData<Value> = ListData::from_json_value(json!([{"_id": "m2"}]))?;
        assert_eq!(arr_list.data.len(), 1);
        assert_eq!(arr_list.limit, 1);

        // DNS record wire codes
        for ty in [
            DnsRecordType::A,
            DnsRecordType::AAAA,
            DnsRecordType::CNAME,
            DnsRecordType::MX,
            DnsRecordType::NS,
            DnsRecordType::TXT,
            DnsRecordType::SOA,
            DnsRecordType::PTR,
            DnsRecordType::SRV,
            DnsRecordType::CAA,
        ] {
            assert_eq!(DnsRecordType::from_wire_code(ty.wire_code()), Some(ty));
        }
        assert_eq!(DnsRecordType::from_wire_code(9999), None);

        // Leap indicator, ScreenSizeType, ExternalStatusPageProviderType, DateTime tagged object
        assert_eq!(
            NtpLeapIndicator::from_bits(1),
            NtpLeapIndicator::LastMinuteHas61Seconds
        );
        assert_eq!(
            NtpLeapIndicator::from_bits(2),
            NtpLeapIndicator::LastMinuteHas59Seconds
        );
        assert_eq!(
            NtpLeapIndicator::from_bits(3),
            NtpLeapIndicator::Unsynchronized
        );
        assert_eq!(ScreenSizeType::Mobile.viewport(), (360, 640));
        assert_eq!(ScreenSizeType::Tablet.viewport(), (1024, 768));
        assert_eq!(ScreenSizeType::Desktop.viewport(), (1920, 1080));
        assert_eq!(
            ExternalStatusPageProviderType::AtlassianStatuspage.as_str(),
            "Atlassian Statuspage"
        );
        assert_eq!(
            ExternalStatusPageProviderType::IncidentIo.as_str(),
            "incident.io"
        );
        assert_eq!(
            ExternalStatusPageProviderType::OneUptime.as_str(),
            "OneUptime Status Page"
        );
        assert_eq!(ExternalStatusPageProviderType::Rss.as_str(), "RSS");
        assert_eq!(ExternalStatusPageProviderType::Atom.as_str(), "Atom");
        assert_eq!(ExternalStatusPageProviderType::Auto.as_str(), "Auto");

        // Optional ISO date deserialization with tagged DateTime wrapper
        let ssl: SslMonitorResponse = serde_json::from_value(json!({
            "createdAt": { "_type": "DateTime", "value": "2026-01-01T00:00:00.000Z" },
            "expiresAt": null
        }))?;
        assert!(ssl.created_at.is_some());
        assert!(ssl.expires_at.is_none());
        let ssl_json = serde_json::to_value(&ssl)?;
        assert_eq!(ssl_json["createdAt"], json!("2026-01-01T00:00:00.000Z"));
        Ok(())
    }

    #[test]
    fn uri_component_decoding_rejects_empty_and_non_utf8_input() {
        assert_eq!(decode_uri_component(""), None);
        assert_eq!(decode_uri_component("%FF"), None);
        assert_eq!(decode_uri_component("a%20b").as_deref(), Some("a b"));
    }

    #[test]
    fn iso8601_codecs_reject_values_that_are_not_dates() {
        for bad in [json!("not a date"), json!(42), json!({ "value": 7 })] {
            assert!(iso8601_utc::deserialize(bad.clone()).is_err(), "{bad}");
            assert!(iso8601_utc_opt::deserialize(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn optional_iso8601_codec_round_trips_null_and_dates() -> Result<(), Box<dyn std::error::Error>>
    {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 11, 22, 0, 0)
            .single()
            .ok_or("date")?;
        assert_eq!(
            iso8601_utc_opt::serialize(&None, serde_json::value::Serializer)?,
            Value::Null
        );
        assert_eq!(
            iso8601_utc_opt::serialize(&Some(at), serde_json::value::Serializer)?,
            json!("2026-12-11T22:00:00.000Z")
        );
        assert_eq!(iso8601_utc_opt::deserialize(Value::Null)?, None);
        assert_eq!(
            iso8601_utc_opt::deserialize(
                json!({ "_type": "DateTime", "value": "2026-12-11T22:00:00Z" })
            )?,
            Some(at)
        );
        Ok(())
    }

    #[test]
    fn tagged_object_id_accepts_strings_and_wire_objects_only() {
        let parse = |v: Value| serde_json::from_value::<TaggedObjectId>(v);
        assert_eq!(
            parse(json!("abc")).ok(),
            Some(TaggedObjectId("abc".to_string()))
        );
        assert_eq!(
            parse(json!({ "_type": "ObjectID", "value": "abc" })).ok(),
            Some(TaggedObjectId("abc".to_string()))
        );
        assert!(parse(json!({ "_type": "ObjectID" })).is_err());
        assert!(parse(json!(12)).is_err());
    }

    #[test]
    fn tagged_destination_requires_a_known_type_and_a_string_value() {
        let parse = |v: Value| serde_json::from_value::<TaggedDestination>(v);
        assert_eq!(
            parse(json!({ "_type": "URL", "value": "https://a" })).ok(),
            Some(TaggedDestination::Url("https://a".to_string()))
        );
        assert_eq!(
            parse(json!({ "_type": "IP", "value": "10.0.0.1" })).ok(),
            Some(TaggedDestination::Ip("10.0.0.1".to_string()))
        );
        assert_eq!(
            parse(json!({ "_type": "Hostname", "value": "db" })).ok(),
            Some(TaggedDestination::Hostname("db".to_string()))
        );
        assert!(parse(json!("https://a")).is_err());
        assert!(parse(json!({ "_type": "URL" })).is_err());
        assert!(parse(json!({ "_type": "Email", "value": "x" })).is_err());
    }

    #[test]
    fn tagged_port_accepts_numbers_and_numeric_strings_in_range() {
        let parse = |v: Value| serde_json::from_value::<TaggedPort>(v).ok();
        assert_eq!(parse(json!(443)), Some(TaggedPort(443)));
        assert_eq!(parse(json!(70_000)), None);
        assert_eq!(
            parse(json!({ "_type": "Port", "value": 8080 })),
            Some(TaggedPort(8080))
        );
        assert_eq!(
            parse(json!({ "_type": "Port", "value": "8443" })),
            Some(TaggedPort(8443))
        );
        assert_eq!(parse(json!({ "_type": "Port", "value": "https" })), None);
        assert_eq!(parse(json!({ "_type": "Port", "value": true })), None);
        assert_eq!(parse(json!("443")), None);
    }
}
