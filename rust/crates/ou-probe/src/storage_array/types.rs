//! Wire types, constants, error codes, and address normalization for agentless
//! storage array probe collection (`packages/Common/Types/StorageArray/Collection/*`
//! and `StorageArrayConnectionAddress.ts` at `9d77202ce4e`).

use crate::vmware::address::is_forbidden_vcenter_host;
use crate::vmware::tls::VMwarePresentedCertificate;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

/// Maximum concurrent storage array collections per probe (`STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY`).
pub const STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY: usize = 2;

/// Maximum storage array connection tests per poll (`STORAGE_ARRAY_PROBE_TEST_BATCH_SIZE`).
pub const STORAGE_ARRAY_PROBE_TEST_BATCH_SIZE: usize = 5;

/// Maximum uncompressed OTLP metrics payload bytes (`STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES`: 48 MiB).
pub const STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES: usize = 48 * 1024 * 1024;

/// Default TLS connect timeout (`STORAGE_ARRAY_CONNECT_TIMEOUT_IN_MS`).
pub const STORAGE_ARRAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Default HTTP request timeout (`STORAGE_ARRAY_REQUEST_TIMEOUT_IN_MS`: 120s).
pub const STORAGE_ARRAY_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum single HTTP response size (`STORAGE_ARRAY_MAX_RESPONSE_BYTES`: 96 MiB).
pub const STORAGE_ARRAY_MAX_RESPONSE_BYTES: usize = 96 * 1024 * 1024;

/// Platform identifiers matching `StorageSystem` enum values.
pub const STORAGE_SYSTEM_DELL_POWERMAX: &str = "dell.powermax";
pub const STORAGE_SYSTEM_HPE_3PAR: &str = "hpe.3par";
pub const STORAGE_SYSTEM_HPE_NIMBLE: &str = "hpe.nimble";

/// Shared resource kind names matching `StorageArrayResourceKind`.
pub const RESOURCE_KIND_VOLUME: &str = "Volume";
pub const RESOURCE_KIND_HOST: &str = "Host";
pub const RESOURCE_KIND_HARDWARE: &str = "Hardware";
pub const RESOURCE_KIND_DRIVE: &str = "Drive";
pub const RESOURCE_KIND_CONTROLLER: &str = "Controller";
pub const RESOURCE_KIND_NETWORK_INTERFACE: &str = "NetworkInterface";

/// Formats the `User-Agent` header sent to storage management servers (`STORAGE_ARRAY_USER_AGENT`).
pub fn storage_array_user_agent(probe_version: &str) -> String {
    format!("OneUptime-Probe/{probe_version} (storage array collection)")
}

/// Presented certificate metadata (identical shape to `VMwarePresentedCertificate`).
pub type StorageArrayPresentedCertificate = VMwarePresentedCertificate;

/// Stored error code strings matching `StorageArrayCollectionErrorCode.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageArrayCollectionErrorCode {
    InvalidAddress,
    AddressNotAllowed,
    AddressNotFound,
    ConnectionRefused,
    ConnectionTimedOut,
    ConnectionFailed,
    TlsFailed,
    UntrustedCertificate,
    CertificateChanged,
    NotManagementServer,
    UnsupportedVersion,
    InvalidLogin,
    MissingRole,
    NoArrays,
    ApiError,
    TimedOut,
    PayloadTooLarge,
    ProbeNotAllowed,
    ProbeNotAvailable,
    PlatformNotSupported,
    Internal,
}

impl StorageArrayCollectionErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidAddress => "InvalidAddress",
            Self::AddressNotAllowed => "AddressNotAllowed",
            Self::AddressNotFound => "AddressNotFound",
            Self::ConnectionRefused => "ConnectionRefused",
            Self::ConnectionTimedOut => "ConnectionTimedOut",
            Self::ConnectionFailed => "ConnectionFailed",
            Self::TlsFailed => "TlsFailed",
            Self::UntrustedCertificate => "UntrustedCertificate",
            Self::CertificateChanged => "CertificateChanged",
            Self::NotManagementServer => "NotManagementServer",
            Self::UnsupportedVersion => "UnsupportedVersion",
            Self::InvalidLogin => "InvalidLogin",
            Self::MissingRole => "MissingRole",
            Self::NoArrays => "NoArrays",
            Self::ApiError => "ApiError",
            Self::TimedOut => "TimedOut",
            Self::PayloadTooLarge => "PayloadTooLarge",
            Self::ProbeNotAllowed => "ProbeNotAllowed",
            Self::ProbeNotAvailable => "ProbeNotAvailable",
            Self::PlatformNotSupported => "PlatformNotSupported",
            Self::Internal => "Internal",
        }
    }
}

/// Collection job handed to the probe by `POST /probe/storage-array/work`.
#[derive(Clone, PartialEq, Eq)]
pub struct StorageArrayCollectionJob {
    pub storage_array_connection_id: String,
    pub connection_name: String,
    pub storage_system: String,
    pub address: String,
    pub username: String,
    pub password: String,
    pub trusted_certificate_fingerprint: Option<String>,
    pub collection_interval_in_minutes: u32,
    pub settings_version: i64,
}

impl fmt::Debug for StorageArrayCollectionJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageArrayCollectionJob")
            .field(
                "storage_array_connection_id",
                &self.storage_array_connection_id,
            )
            .field("connection_name", &self.connection_name)
            .field("storage_system", &self.storage_system)
            .field("address", &self.address)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field(
                "trusted_certificate_fingerprint",
                &self.trusted_certificate_fingerprint,
            )
            .field(
                "collection_interval_in_minutes",
                &self.collection_interval_in_minutes,
            )
            .field("settings_version", &self.settings_version)
            .finish()
    }
}

impl StorageArrayCollectionJob {
    /// Parses a job from the JSON handed out by `/probe/storage-array/work`.
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj
            .get("storageArrayConnectionId")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_string();
        let connection_name = obj
            .get("connectionName")
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let storage_system = obj
            .get("storageSystem")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let address = obj
            .get("address")
            .or_else(|| obj.get("managementUrl"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let username = obj
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let password = obj
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let trusted_certificate_fingerprint = obj
            .get("trustedCertificateFingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let collection_interval_in_minutes = obj
            .get("collectionIntervalInMinutes")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .unwrap_or(5);
        let settings_version = obj
            .get("settingsVersion")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        Some(Self {
            storage_array_connection_id: id,
            connection_name,
            storage_system,
            address,
            username,
            password,
            trusted_certificate_fingerprint,
            collection_interval_in_minutes,
            settings_version,
        })
    }
}

/// Connection test job handed to the probe by `POST /probe/storage-array/work`.
#[derive(Clone, PartialEq, Eq)]
pub struct StorageArrayConnectionTestJob {
    pub storage_array_connection_test_id: String,
    pub storage_system: String,
    pub address: String,
    pub username: String,
    pub password: String,
    pub trusted_certificate_fingerprint: Option<String>,
}

impl fmt::Debug for StorageArrayConnectionTestJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageArrayConnectionTestJob")
            .field(
                "storage_array_connection_test_id",
                &self.storage_array_connection_test_id,
            )
            .field("storage_system", &self.storage_system)
            .field("address", &self.address)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field(
                "trusted_certificate_fingerprint",
                &self.trusted_certificate_fingerprint,
            )
            .finish()
    }
}

impl StorageArrayConnectionTestJob {
    /// Parses a test job from the JSON handed out by `/probe/storage-array/work`.
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj
            .get("storageArrayConnectionTestId")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_string();
        let storage_system = obj
            .get("storageSystem")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let address = obj
            .get("address")
            .or_else(|| obj.get("managementUrl"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let username = obj
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let password = obj
            .get("password")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let trusted_certificate_fingerprint = obj
            .get("trustedCertificateFingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        Some(Self {
            storage_array_connection_test_id: id,
            storage_system,
            address,
            username,
            password,
            trusted_certificate_fingerprint,
        })
    }
}

/// Summary of one array discovered behind a storage management server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageArrayCollectionArraySummary {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    pub is_local: bool,
    pub is_collected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_performance_collected: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_realtime_collected: Option<Option<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub realtime_objects: Option<Vec<String>>,
    pub counts: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
}

/// Overall summary of a storage array collection or connection test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageArrayCollectionSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_product_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    pub arrays: Vec<StorageArrayCollectionArraySummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datapoint_count: Option<usize>,
    pub warnings: Vec<String>,
}

/// Report posted to `POST /probe/storage-array/collection`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageArrayCollectionReport {
    pub storage_array_connection_id: String,
    pub settings_version: i64,
    pub collected_at: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<StorageArrayCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<StorageArrayPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<StorageArrayCollectionSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_metrics: Option<Vec<Value>>,
    pub duration_in_ms: u64,
}

/// Report posted to `POST /probe/storage-array/test`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageArrayConnectionTestReport {
    pub storage_array_connection_test_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<StorageArrayCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<StorageArrayPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<StorageArrayCollectionSummary>,
    pub duration_in_ms: u64,
}

/// Per-platform address normalization rules (`StorageArrayConnectionAddressShape`).
#[derive(Debug, Clone, Copy)]
pub struct StorageArrayAddressShape {
    pub default_port: u16,
    pub accepted_paths: &'static [&'static str],
}

/// Normalized canonical HTTPS address for a storage management server (`StorageArrayAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageArrayAddress {
    /// Canonical `https://host:port` (port always written).
    pub url: String,
    /// Lowercase hostname, IPv4 literal, or IPv6 literal without brackets.
    pub host: String,
    pub port: u16,
    pub is_ip_address: bool,
}

pub const STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE: &str = "Enter the server's address as you open it in a browser, such as https://unisphere.example.com:8443.";

fn extract_scheme(raw: &str) -> Option<String> {
    let idx = raw.find("://")?;
    let scheme = &raw[..idx];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn has_explicit_port_443(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let needle = b":443";
    let mut pos = 0;
    while let Some(rel) = raw[pos..].find(":443") {
        let abs = pos + rel;
        let after = abs + needle.len();
        if after == bytes.len() || bytes[after] == b'/' {
            return true;
        }
        pos = abs + 1;
    }
    false
}

/// Normalizes a user-supplied storage management server address
/// (`StorageArrayConnectionAddress.normalize`).
pub fn normalize_storage_array_address(
    input: &str,
    shape: StorageArrayAddressShape,
) -> Result<StorageArrayAddress, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(
            "Enter the server's address, such as unisphere.example.com or https://10.0.0.20:8443."
                .to_string(),
        );
    }

    if raw.chars().any(char::is_whitespace) {
        return Err(STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE.to_string());
    }

    let scheme = extract_scheme(raw);
    if scheme.as_deref() == Some("http") {
        return Err(
            "Use https://. The server's API is served over HTTPS, and OneUptime never sends a password unencrypted."
                .to_string(),
        );
    }
    if let Some(ref s) = scheme {
        if s != "https" {
            return Err(STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE.to_string());
        }
    }

    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };

    let parsed = url::Url::parse(&candidate)
        .map_err(|_| STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE.to_string())?;

    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(
            "Leave the user name and password out of the address. They have fields of their own."
                .to_string(),
        );
    }

    if raw.contains('?') || raw.contains('#') {
        return Err(STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE.to_string());
    }

    let path = parsed.path().trim_end_matches('/').to_ascii_lowercase();
    if !path.is_empty() && path != "/" && !shape.accepted_paths.contains(&path.as_str()) {
        return Err(
            "Enter only the server's address, without a path - such as https://unisphere.example.com:8443."
                .to_string(),
        );
    }

    let mut host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return Err(STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE.to_string());
    }

    if is_forbidden_vcenter_host(&host) {
        return Err(
            "Loopback, link-local and cloud metadata addresses are never used. Enter the server's own host name or IP address."
                .to_string(),
        );
    }

    let port = match parsed.port() {
        Some(p) => p,
        None if has_explicit_port_443(raw) => 443,
        None => shape.default_port,
    };

    let is_ip_address = host.parse::<std::net::IpAddr>().is_ok() || host.contains(':');
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };

    Ok(StorageArrayAddress {
        url: format!("https://{host_for_url}:{port}"),
        host,
        port,
        is_ip_address,
    })
}

/// Converts a JSON value to a finite `f64` (matching Node `toNumber`).
pub(crate) fn json_to_f64(value: Option<&Value>) -> Option<f64> {
    let val = value?;
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if let Ok(n) = trimmed.parse::<f64>() {
                return n.is_finite().then_some(n);
            }
        }
    }
    None
}

/// Converts a JSON value to a trimmed non-empty string (matching Node `toText`).
pub(crate) fn json_to_text(value: Option<&Value>) -> Option<String> {
    let val = value?;
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(i) = val.as_i64() {
        return Some(i.to_string());
    }
    if let Some(u) = val.as_u64() {
        return Some(u.to_string());
    }
    if let Some(n) = val.as_f64() {
        if n.is_finite() {
            return Some(n.to_string());
        }
    }
    None
}

/// Converts a JSON value to `Option<bool>` (matching Node `toBool`).
pub(crate) fn json_to_bool(value: Option<&Value>) -> Option<bool> {
    let val = value?;
    if let Some(b) = val.as_bool() {
        return Some(b);
    }
    if let Some(s) = val.as_str() {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" => return Some(true),
            "false" => return Some(false),
            _ => {}
        }
    }
    None
}

/// Percent-encodes a single URL path segment (matching JS `encodeURIComponent`).
pub(crate) fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric()
            || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const POWERMAX_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
        default_port: 8443,
        accepted_paths: &["/", "/univmax", "/univmax/restapi", "/univmax/rest"],
    };

    const WSAPI_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
        default_port: 443,
        accepted_paths: &["/", "/api", "/api/v1"],
    };

    const NIMBLE_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
        default_port: 5392,
        accepted_paths: &["/", "/v1"],
    };

    #[test]
    fn normalizes_storage_array_addresses_like_node() {
        let pm = normalize_storage_array_address(
            "https://Unisphere.Example.COM:8443/univmax/",
            POWERMAX_SHAPE,
        );
        assert_eq!(
            pm,
            Ok(StorageArrayAddress {
                url: "https://unisphere.example.com:8443".to_string(),
                host: "unisphere.example.com".to_string(),
                port: 8443,
                is_ip_address: false,
            })
        );

        let pm_default = normalize_storage_array_address("10.0.0.20", POWERMAX_SHAPE);
        assert_eq!(
            pm_default.map(|a| (a.url, a.port, a.is_ip_address)),
            Ok(("https://10.0.0.20:8443".to_string(), 8443, true))
        );

        let pm_explicit_443 =
            normalize_storage_array_address("https://unisphere.example.com:443", POWERMAX_SHAPE);
        assert_eq!(pm_explicit_443.map(|a| a.port), Ok(443));

        let wsapi = normalize_storage_array_address("alletra.corp.local/api/v1", WSAPI_SHAPE);
        assert_eq!(
            wsapi.map(|a| a.url),
            Ok("https://alletra.corp.local:443".to_string())
        );

        let nimble = normalize_storage_array_address("nimble.corp.local/v1/", NIMBLE_SHAPE);
        assert_eq!(
            nimble.map(|a| a.url),
            Ok("https://nimble.corp.local:5392".to_string())
        );

        assert!(normalize_storage_array_address("http://10.0.0.20:8443", POWERMAX_SHAPE).is_err());
        assert!(normalize_storage_array_address(
            "https://user:pass@10.0.0.20:8443",
            POWERMAX_SHAPE
        )
        .is_err());
        assert!(
            normalize_storage_array_address("https://10.0.0.20:8443/other", POWERMAX_SHAPE)
                .is_err()
        );
        assert!(normalize_storage_array_address("https://127.0.0.1:8443", POWERMAX_SHAPE).is_err());
        assert!(
            normalize_storage_array_address("https://169.254.169.254:8443", POWERMAX_SHAPE)
                .is_err()
        );
    }
}
