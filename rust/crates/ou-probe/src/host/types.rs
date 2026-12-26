//! Wire types, constants, and canonical identity fingerprint handling for
//! agentless host monitoring (`packages/Common/Types/HostCollection/*` and
//! `packages/Common/Utils/HostCollection/HostIdentityFingerprint.ts` at `9d77202ce4e`).

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use subtle::ConstantTimeEq;

/// Default poll interval for `/probe/host/work` (`HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS`).
pub const HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS: u64 = 10;

/// Maximum hosts one probe collects concurrently (`HOST_PROBE_COLLECTION_CONCURRENCY`).
pub const HOST_PROBE_COLLECTION_CONCURRENCY: usize = 16;

/// Maximum connection tests handed out in one `/work` response (`HOST_PROBE_TEST_BATCH_SIZE`).
pub const HOST_PROBE_TEST_BATCH_SIZE: usize = 5;

/// Maximum uncompressed JSON payload per host collection report (`HOST_COLLECTION_MAX_PAYLOAD_BYTES`: 16 MiB).
pub const HOST_COLLECTION_MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Default SSH port (`DEFAULT_SSH_PORT`).
pub const DEFAULT_SSH_PORT: u16 = 22;
/// Default WinRM HTTPS port (`DEFAULT_WINRM_HTTPS_PORT`).
pub const DEFAULT_WINRM_HTTPS_PORT: u16 = 5986;
/// Default WinRM HTTP port (`DEFAULT_WINRM_HTTP_PORT`).
pub const DEFAULT_WINRM_HTTP_PORT: u16 = 5985;
/// Default SNMP port (`DEFAULT_SNMP_PORT`).
pub const DEFAULT_SNMP_PORT: u16 = 161;
/// Default Redfish HTTPS port (`DEFAULT_REDFISH_PORT`).
pub const DEFAULT_REDFISH_PORT: u16 = 443;

/// Supported agentless host collection protocols (`HostCollectionProtocol`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HostCollectionProtocol {
    /// Linux / POSIX SSH (`"SSH"`).
    #[serde(rename = "SSH")]
    Ssh,
    /// Windows WinRM / WMI (`"WinRM"`).
    #[serde(rename = "WinRM")]
    WinRm,
    /// SNMP v2c / v3 (`"SNMP"`).
    #[serde(rename = "SNMP")]
    Snmp,
    /// DMTF Redfish BMC (`"Redfish"`).
    #[serde(rename = "Redfish")]
    Redfish,
}

impl HostCollectionProtocol {
    /// Parses a protocol string matching Node's `HostCollectionProtocol` enum.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "SSH" | "ssh" => Some(Self::Ssh),
            "WinRM" | "winrm" | "WINRM" => Some(Self::WinRm),
            "SNMP" | "snmp" => Some(Self::Snmp),
            "Redfish" | "redfish" | "REDFISH" => Some(Self::Redfish),
            _ => None,
        }
    }

    /// Canonical wire string matching Node's `HostCollectionProtocol`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::WinRm => "WinRM",
            Self::Snmp => "SNMP",
            Self::Redfish => "Redfish",
        }
    }

    /// Default port for this protocol (`HostCollectionProtocolUtil.getDefaultPort`).
    pub fn default_port(self, use_tls: Option<bool>) -> u16 {
        match self {
            Self::Ssh => DEFAULT_SSH_PORT,
            Self::WinRm => {
                if use_tls == Some(false) {
                    DEFAULT_WINRM_HTTP_PORT
                } else {
                    DEFAULT_WINRM_HTTPS_PORT
                }
            }
            Self::Snmp => DEFAULT_SNMP_PORT,
            Self::Redfish => DEFAULT_REDFISH_PORT,
        }
    }

    /// Default `useTls` setting for this protocol (`HostCollectionProtocolUtil.getDefaultUseTls`).
    pub fn default_use_tls(self) -> bool {
        matches!(self, Self::WinRm | Self::Redfish)
    }

    /// Default auth method for this protocol (`HostCredentialAuthMethodUtil.getDefaultForProtocol`).
    pub fn default_auth_method(self) -> HostCredentialAuthMethod {
        match self {
            Self::Ssh => HostCredentialAuthMethod::SshKey,
            Self::WinRm => HostCredentialAuthMethod::WinRmNtlm,
            Self::Snmp => HostCredentialAuthMethod::SnmpV3,
            Self::Redfish => HostCredentialAuthMethod::RedfishBasic,
        }
    }
}

/// Supported credential auth methods (`HostCredentialAuthMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HostCredentialAuthMethod {
    /// SSH private key (`"SshKey"`).
    SshKey,
    /// SSH password (`"SshPassword"`).
    SshPassword,
    /// WinRM NTLMv2 (`"WinRmNtlm"`).
    WinRmNtlm,
    /// WinRM HTTP Basic (`"WinRmBasic"`).
    WinRmBasic,
    /// SNMP v2c community (`"SnmpV2c"`).
    SnmpV2c,
    /// SNMP v3 USM (`"SnmpV3"`).
    SnmpV3,
    /// Redfish HTTP Basic (`"RedfishBasic"`).
    RedfishBasic,
}

impl HostCredentialAuthMethod {
    /// Parses a credential auth method string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "SshKey" => Some(Self::SshKey),
            "SshPassword" => Some(Self::SshPassword),
            "WinRmNtlm" => Some(Self::WinRmNtlm),
            "WinRmBasic" => Some(Self::WinRmBasic),
            "SnmpV2c" => Some(Self::SnmpV2c),
            "SnmpV3" => Some(Self::SnmpV3),
            "RedfishBasic" => Some(Self::RedfishBasic),
            _ => None,
        }
    }

    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SshKey => "SshKey",
            Self::SshPassword => "SshPassword",
            Self::WinRmNtlm => "WinRmNtlm",
            Self::WinRmBasic => "WinRmBasic",
            Self::SnmpV2c => "SnmpV2c",
            Self::SnmpV3 => "SnmpV3",
            Self::RedfishBasic => "RedfishBasic",
        }
    }
}

/// Exact error codes reported by agentless host collectors (`HostCollectionErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HostCollectionErrorCode {
    /// Credentials rejected; halts scheduled polling to avoid AD/PAM/BMC lockouts.
    AuthenticationFailed,
    /// Connected and authenticated, but read-only permission was denied.
    PermissionDenied,
    /// SSH host key not yet pinned/trusted.
    HostKeyUntrusted,
    /// SSH host key changed from the pinned fingerprint.
    HostKeyChanged,
    /// TLS certificate not trusted by CA store and not pinned.
    CertificateUntrusted,
    /// TLS certificate changed from the pinned fingerprint.
    CertificateChanged,
    /// Host unreachable (DNS failure, refused, reset, network unreachable).
    Unreachable,
    /// Connect, request, or command execution timed out.
    Timeout,
    /// Connected, but no supported host metrics could be read.
    UnsupportedOs,
    /// Protocol-level or invalid response error.
    ProtocolError,
    /// Serialized `resourceMetrics` exceeded `HOST_COLLECTION_MAX_PAYLOAD_BYTES`.
    PayloadTooLarge,
    /// Fallback error code.
    Unknown,
}

/// Kind of presented cryptographic identity (`HostPresentedIdentityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostPresentedIdentityKind {
    /// SSH host key presented during SSH key exchange.
    #[serde(rename = "ssh-host-key")]
    SshHostKey,
    /// X.509 TLS certificate presented during TLS handshake.
    #[serde(rename = "tls-certificate")]
    TlsCertificate,
}

/// SSH host key or TLS certificate presented by a host when untrusted or rotated
/// (`HostPresentedIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostPresentedIdentity {
    /// Identity kind (`"ssh-host-key"` or `"tls-certificate"`).
    pub kind: HostPresentedIdentityKind,
    /// Canonical 32 upper-case hex pairs joined by colons (`"AB:CD:..."`).
    pub fingerprint256: String,
    /// OpenSSH display form (`"SHA256:..."`) for SSH host keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_fingerprint: Option<String>,
    /// SSH host key algorithm (e.g. `"ssh-ed25519"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_type: Option<String>,
    /// TLS certificate subject DN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// TLS certificate issuer DN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// TLS certificate validity start (ISO-8601 UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    /// TLS certificate validity end (ISO-8601 UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    /// TLS certificate Subject Alternative Names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_alt_name: Option<String>,
    /// True if certificate subject == issuer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_self_signed: Option<bool>,
    /// TLS verification error reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_error: Option<String>,
}

/// Optional per-host collection options (`HostCollectionOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCollectionOptions {
    /// Collect top processes by CPU.
    #[serde(default)]
    pub collect_processes: Option<bool>,
    /// Maximum number of top processes to collect.
    #[serde(default)]
    pub max_processes: Option<usize>,
    /// Collect systemd units (SSH) or Windows services (WinRM); defaults to true.
    #[serde(default)]
    pub collect_services: Option<bool>,
    /// Explicit mountpoint allowlist.
    #[serde(default)]
    pub include_mountpoints: Option<Vec<String>>,
    /// Explicit mountpoint denylist.
    #[serde(default)]
    pub exclude_mountpoints: Option<Vec<String>>,
}

/// Decrypted credentials materialized in memory strictly for one probe job
/// (`HostCollectionCredentials`). `Debug` intentionally redacts all secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCollectionCredentials {
    /// Protocol for these credentials.
    pub protocol: HostCollectionProtocol,
    /// Authentication method.
    pub auth_method: HostCredentialAuthMethod,
    /// Login username (SSH / WinRM / Redfish / SNMPv3).
    pub username: Option<String>,
    /// Password (SSH / WinRM / Redfish).
    pub password: Option<String>,
    /// PEM/OpenSSH private key (SSH).
    pub ssh_private_key: Option<String>,
    /// Optional private key passphrase (SSH).
    pub ssh_passphrase: Option<String>,
    /// Optional Active Directory domain (WinRM NTLM).
    pub win_rm_domain: Option<String>,
    /// SNMPv2c community string.
    pub snmp_community: Option<String>,
    /// SNMPv3 security level (`noAuthNoPriv`, `authNoPriv`, `authPriv`).
    pub snmp_v3_security_level: Option<String>,
    /// SNMPv3 auth protocol (`MD5`, `SHA`, `SHA256`, `SHA512`).
    pub snmp_v3_auth_protocol: Option<String>,
    /// SNMPv3 auth passphrase/key.
    pub snmp_v3_auth_key: Option<String>,
    /// SNMPv3 privacy protocol (`DES`, `AES`, `AES256`).
    pub snmp_v3_priv_protocol: Option<String>,
    /// SNMPv3 privacy passphrase/key.
    pub snmp_v3_priv_key: Option<String>,
}

impl std::fmt::Debug for HostCollectionCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCollectionCredentials")
            .field("protocol", &self.protocol)
            .field("auth_method", &self.auth_method)
            .field("username", &self.username)
            .field("has_password", &self.password.is_some())
            .field("has_ssh_private_key", &self.ssh_private_key.is_some())
            .field("has_ssh_passphrase", &self.ssh_passphrase.is_some())
            .field("win_rm_domain", &self.win_rm_domain)
            .field("has_snmp_community", &self.snmp_community.is_some())
            .field("snmp_v3_security_level", &self.snmp_v3_security_level)
            .field("snmp_v3_auth_protocol", &self.snmp_v3_auth_protocol)
            .field("has_snmp_v3_auth_key", &self.snmp_v3_auth_key.is_some())
            .field("snmp_v3_priv_protocol", &self.snmp_v3_priv_protocol)
            .field("has_snmp_v3_priv_key", &self.snmp_v3_priv_key.is_some())
            .finish()
    }
}

/// Summary of what a probe collection or connection test observed on the host
/// (`HostCollectionSummary`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCollectionSummary {
    /// The name the host gives itself, as an OpenTelemetry Collector on it sends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Normalized OS type (`linux`, `windows`, `freebsd`, `hardware`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_type: Option<String>,
    /// OS pretty name or hardware vendor + model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_description: Option<String>,
    /// OS version, kernel release, or BIOS firmware version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    /// CPU architecture (`x86_64`, `amd64`, `arm64`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// Non-loopback IP addresses reported by the host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_addresses: Option<Vec<String>>,
    /// Logical CPU count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u64>,
    /// Busy CPU percentage (0.0..=100.0, rounded to 1 decimal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    /// Used memory percentage (0.0..=100.0, rounded to 1 decimal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<f64>,
    /// Total physical RAM in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_memory_bytes: Option<u64>,
    /// Number of collected filesystems.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesystem_count: Option<usize>,
    /// Number of collected systemd units or Windows services.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_count: Option<usize>,
    /// Bare-metal vendor (Redfish).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Bare-metal model (Redfish).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Bare-metal serial number (Redfish).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// Bare-metal BIOS/BMC firmware version (Redfish).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    /// OTLP resource count emitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_count: Option<usize>,
    /// OTLP datapoint count emitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datapoint_count: Option<usize>,
    /// Optional non-fatal warnings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
}

/// One host handed to a probe for scheduled agentless collection (`HostCollectionJob`).
#[derive(Debug, Clone)]
pub struct HostCollectionJob {
    /// Host row ID.
    pub host_id: String,
    /// Stable host identifier emitted as `host.name` resource attribute.
    pub host_identifier: String,
    /// Display name for logs.
    pub host_name: String,
    /// Raw protocol string (kept so unsupported protocols yield `ProtocolError`).
    pub raw_protocol: String,
    /// Parsed protocol, if recognized.
    pub protocol: Option<HostCollectionProtocol>,
    /// Hostname or IP address.
    pub address: String,
    /// Target port.
    pub port: u16,
    /// Whether TLS is enabled (WinRM / Redfish).
    pub use_tls: bool,
    /// In-memory credentials.
    pub credentials: HostCollectionCredentials,
    /// Optional pinned SSH host key or TLS certificate SHA-256 fingerprint.
    pub trusted_identity_fingerprint: Option<String>,
    /// Collection interval in minutes.
    pub collection_interval_in_minutes: u32,
    /// Optional collection filters/toggles.
    pub options: HostCollectionOptions,
    /// Optimistic settings version echoed back in the report.
    pub settings_version: i64,
}

/// One connection test triggered from the dashboard (`HostConnectionTestJob`).
#[derive(Debug, Clone)]
pub struct HostConnectionTestJob {
    /// Test row ID.
    pub host_connection_test_id: String,
    /// Raw protocol string.
    pub raw_protocol: String,
    /// Parsed protocol, if recognized.
    pub protocol: Option<HostCollectionProtocol>,
    /// Hostname or IP address.
    pub address: String,
    /// Target port.
    pub port: u16,
    /// Whether TLS is enabled.
    pub use_tls: bool,
    /// In-memory credentials.
    pub credentials: HostCollectionCredentials,
    /// Optional pinned identity fingerprint.
    pub trusted_identity_fingerprint: Option<String>,
}

/// Report posted to `POST /probe/host/collection` (`HostCollectionReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCollectionReport {
    /// Host row ID.
    pub host_id: String,
    /// Settings version from the claimed job.
    pub settings_version: i64,
    /// Whether collection succeeded.
    pub succeeded: bool,
    /// ISO-8601 UTC completion timestamp.
    pub collected_at: String,
    /// Elapsed wall-clock time in milliseconds.
    pub duration_ms: u64,
    /// Standard OTLP `ExportMetricsServiceRequest.resourceMetrics` array.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_metrics: Option<Vec<Value>>,
    /// Observed host summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<HostCollectionSummary>,
    /// Error code when `succeeded == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<HostCollectionErrorCode>,
    /// Error message when `succeeded == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Presented SSH host key or TLS certificate on trust errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_identity: Option<HostPresentedIdentity>,
}

/// Report posted to `POST /probe/host/test` (`HostConnectionTestReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostConnectionTestReport {
    /// Connection test row ID.
    pub host_connection_test_id: String,
    /// Whether the connection test succeeded.
    pub succeeded: bool,
    /// Elapsed wall-clock time in milliseconds.
    pub duration_ms: u64,
    /// Observed host summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<HostCollectionSummary>,
    /// Error code when `succeeded == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<HostCollectionErrorCode>,
    /// Error message when `succeeded == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Presented SSH host key or TLS certificate on trust errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_identity: Option<HostPresentedIdentity>,
}

/// Canonical SHA-256 fingerprint utilities for both TLS X.509 certificates and
/// OpenSSH host keys (`HostIdentityFingerprint.ts`).
#[derive(Debug, Clone, Copy)]
pub struct HostIdentityFingerprint;

impl HostIdentityFingerprint {
    /// Normalizes a TLS SHA-256 fingerprint or an OpenSSH `"SHA256:<base64>"`
    /// host-key fingerprint into 32 upper-case colon-separated hex pairs (`"AB:CD:..."`).
    pub fn normalize(input: Option<&str>) -> Option<String> {
        let trimmed = input?.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("SHA256:") {
            let clean = rest.trim();
            if (clean.len() == 43 || clean.len() == 44)
                && clean
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
            {
                let padded = match clean.len() % 4 {
                    0 => clean.to_string(),
                    rem => format!("{clean}{}", "=".repeat(4 - rem)),
                };
                if let Ok(decoded) = STANDARD.decode(padded.as_bytes()) {
                    if decoded.len() == 32 {
                        return Some(bytes_to_hex_colon(&decoded));
                    }
                }
            }
            return None;
        }

        // TLS / colon-hex / bare 64-hex / "SHA256 Fingerprint=..."
        let mut s = trimmed;
        for prefix in [
            "sha256 fingerprint=",
            "sha-256 fingerprint=",
            "sha256=",
            "sha-256=",
            "sha256:",
            "sha-256:",
        ] {
            let is_named = |start: &str| start.eq_ignore_ascii_case(prefix);
            if s.get(..prefix.len()).is_some_and(is_named) {
                s = s[prefix.len()..].trim();
                break;
            }
        }
        let hex_only: String = s
            .chars()
            .filter(|c| *c != ':' && *c != ' ' && *c != '-')
            .collect();
        if hex_only.len() != 64 || !hex_only.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let bytes = hex::decode(&hex_only).ok()?;
        if bytes.len() != 32 {
            return None;
        }
        Some(bytes_to_hex_colon(&bytes))
    }

    /// Constant-time comparison of two SHA-256 fingerprints after canonical normalization.
    pub fn are_equal(first: Option<&str>, second: Option<&str>) -> bool {
        let (Some(a), Some(b)) = (Self::normalize(first), Self::normalize(second)) else {
            return false;
        };
        a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
    }

    /// Formats a valid SHA-256 fingerprint in OpenSSH's `"SHA256:<base64>"` display form.
    pub fn to_ssh_display(input: Option<&str>) -> Option<String> {
        let canonical = Self::normalize(input)?;
        let hex_only: String = canonical.chars().filter(|c| *c != ':').collect();
        let bytes = hex::decode(&hex_only).ok()?;
        if bytes.len() != 32 {
            return None;
        }
        Some(format!("SHA256:{}", STANDARD_NO_PAD.encode(&bytes)))
    }
}

/// Formats raw SHA-256 digest bytes as 32 upper-case colon-separated hex pairs.
pub fn bytes_to_hex_colon(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<String>>()
        .join(":")
}

/// Parses a `HostCollectionJob` from either Node's nested `credentials` wire shape
/// or `ou-ingest`'s flat credential fields.
pub fn parse_collection_job(raw: &Value) -> Option<HostCollectionJob> {
    let host_id = read_non_empty_str(raw, &["hostId", "id", "_id"])?;
    let raw_protocol = read_str(raw, &["protocol", "collectionProtocol"]).unwrap_or_default();
    let protocol = HostCollectionProtocol::parse(&raw_protocol);
    let address = read_str(raw, &["address", "collectionAddress"]).unwrap_or_default();
    let host_name = read_str(raw, &["hostName", "name"]).unwrap_or_default();
    let host_identifier = read_non_empty_str(raw, &["hostIdentifier"])
        .or_else(|| (!host_name.is_empty()).then(|| host_name.clone()))
        .or_else(|| (!address.is_empty()).then(|| address.clone()))
        .unwrap_or_else(|| host_id.clone());

    let explicit_tls = raw
        .get("useTls")
        .or_else(|| raw.get("collectionUseTls"))
        .and_then(Value::as_bool);
    let use_tls = explicit_tls
        .unwrap_or_else(|| protocol.is_some_and(HostCollectionProtocol::default_use_tls));
    let port = raw
        .get("port")
        .or_else(|| raw.get("collectionPort"))
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .unwrap_or_else(|| {
            protocol
                .map(|p| p.default_port(Some(use_tls)))
                .unwrap_or(DEFAULT_SSH_PORT)
        });

    let creds_source = raw
        .get("credentials")
        .filter(|v| v.is_object())
        .unwrap_or(raw);
    let credentials = parse_credentials(creds_source, protocol);
    let trusted_identity_fingerprint = read_non_empty_str(raw, &["trustedIdentityFingerprint"]);
    let collection_interval_in_minutes = raw
        .get("collectionIntervalInMinutes")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(5);
    let settings_version = raw
        .get("settingsVersion")
        .or_else(|| raw.get("collectionSettingsVersion"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let options = raw
        .get("options")
        .or_else(|| raw.get("collectionOptions"))
        .and_then(|v| serde_json::from_value::<HostCollectionOptions>(v.clone()).ok())
        .unwrap_or_default();

    Some(HostCollectionJob {
        host_id,
        host_identifier,
        host_name,
        raw_protocol,
        protocol,
        address,
        port,
        use_tls,
        credentials,
        trusted_identity_fingerprint,
        collection_interval_in_minutes,
        options,
        settings_version,
    })
}

/// Parses a `HostConnectionTestJob` from either Node's nested `credentials` shape
/// or `ou-ingest`'s flat credential fields.
pub fn parse_connection_test_job(raw: &Value) -> Option<HostConnectionTestJob> {
    let host_connection_test_id = read_non_empty_str(raw, &["hostConnectionTestId", "id", "_id"])?;
    let raw_protocol = read_str(raw, &["protocol"]).unwrap_or_default();
    let protocol = HostCollectionProtocol::parse(&raw_protocol);
    let address = read_str(raw, &["address"]).unwrap_or_default();
    let explicit_tls = raw.get("useTls").and_then(Value::as_bool);
    let use_tls = explicit_tls
        .unwrap_or_else(|| protocol.is_some_and(HostCollectionProtocol::default_use_tls));
    let port = raw
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .unwrap_or_else(|| {
            protocol
                .map(|p| p.default_port(Some(use_tls)))
                .unwrap_or(DEFAULT_SSH_PORT)
        });
    let creds_source = raw
        .get("credentials")
        .filter(|v| v.is_object())
        .unwrap_or(raw);
    let credentials = parse_credentials(creds_source, protocol);
    let trusted_identity_fingerprint = read_non_empty_str(raw, &["trustedIdentityFingerprint"]);

    Some(HostConnectionTestJob {
        host_connection_test_id,
        raw_protocol,
        protocol,
        address,
        port,
        use_tls,
        credentials,
        trusted_identity_fingerprint,
    })
}

fn parse_credentials(
    src: &Value,
    fallback_protocol: Option<HostCollectionProtocol>,
) -> HostCollectionCredentials {
    let protocol = read_str(src, &["protocol"])
        .and_then(|s| HostCollectionProtocol::parse(&s))
        .or(fallback_protocol)
        .unwrap_or(HostCollectionProtocol::Ssh);
    let ssh_private_key = read_non_empty_raw(src, &["sshPrivateKey"]);
    let password = read_non_empty_raw(src, &["password"]);
    let snmp_community = read_non_empty_raw(src, &["snmpCommunity"]);
    let explicit_auth =
        read_str(src, &["authMethod"]).and_then(|s| HostCredentialAuthMethod::parse(&s));
    let auth_method = explicit_auth.unwrap_or_else(|| match protocol {
        HostCollectionProtocol::Ssh => {
            if ssh_private_key.is_some() {
                HostCredentialAuthMethod::SshKey
            } else if password.is_some() {
                HostCredentialAuthMethod::SshPassword
            } else {
                protocol.default_auth_method()
            }
        }
        HostCollectionProtocol::Snmp => {
            if snmp_community.is_some() && read_non_empty_str(src, &["username"]).is_none() {
                HostCredentialAuthMethod::SnmpV2c
            } else {
                protocol.default_auth_method()
            }
        }
        other => other.default_auth_method(),
    });

    HostCollectionCredentials {
        protocol,
        auth_method,
        username: read_non_empty_raw(src, &["username"]),
        password,
        ssh_private_key,
        ssh_passphrase: read_non_empty_raw(src, &["sshPassphrase"]),
        win_rm_domain: read_non_empty_raw(src, &["winRmDomain"]),
        snmp_community,
        snmp_v3_security_level: read_non_empty_str(src, &["snmpV3SecurityLevel"]),
        snmp_v3_auth_protocol: read_non_empty_str(src, &["snmpV3AuthProtocol"]),
        snmp_v3_auth_key: read_non_empty_raw(src, &["snmpV3AuthKey"]),
        snmp_v3_priv_protocol: read_non_empty_str(src, &["snmpV3PrivProtocol"]),
        snmp_v3_priv_key: read_non_empty_raw(src, &["snmpV3PrivKey"]),
    }
}

fn read_str(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = raw.get(*key).and_then(Value::as_str) {
            return Some(s.trim().to_string());
        }
    }
    None
}

fn read_non_empty_str(raw: &Value, keys: &[&str]) -> Option<String> {
    read_str(raw, keys).filter(|s| !s.is_empty())
}

/// Preserves exact whitespace inside secrets (e.g. passwords or PEM keys).
fn read_non_empty_raw(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = raw.get(*key).and_then(Value::as_str) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_tls_and_openssh_sha256_fingerprints() {
        let digest = [0xABu8; 32];
        let hex_colon = bytes_to_hex_colon(&digest);
        let ssh_disp = HostIdentityFingerprint::to_ssh_display(Some(&hex_colon));
        let expected_b64 = format!("SHA256:{}", STANDARD_NO_PAD.encode(digest));
        assert_eq!(ssh_disp.as_deref(), Some(expected_b64.as_str()));

        assert_eq!(
            HostIdentityFingerprint::normalize(Some(&expected_b64)).as_deref(),
            Some(hex_colon.as_str())
        );
        assert_eq!(
            HostIdentityFingerprint::normalize(Some(&format!(
                "SHA256 Fingerprint={}",
                hex_colon.to_lowercase()
            )))
            .as_deref(),
            Some(hex_colon.as_str())
        );
        assert!(HostIdentityFingerprint::are_equal(
            Some(&expected_b64),
            Some(&hex_colon)
        ));
        assert!(!HostIdentityFingerprint::are_equal(
            Some(&expected_b64),
            Some("00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00")
        ));
        assert!(HostIdentityFingerprint::normalize(Some("SHA256:short")).is_none());
        // Whatever letters it is written in.
        for other in ["отпечаток ключа", "sha256 отпечаток=AB", "指紋指紋指紋指紋"]
        {
            assert_eq!(HostIdentityFingerprint::normalize(Some(other)), None);
        }
    }

    #[test]
    fn parses_both_nested_and_flat_host_jobs_and_redacts_secrets_in_debug() {
        let flat = json!({
            "hostId": "h-1",
            "name": "web-01",
            "address": "10.0.0.10",
            "protocol": "SSH",
            "authMethod": "SshPassword",
            "username": "monitor",
            "password": "top-secret-password",
            "settingsVersion": 4
        });
        let job = parse_collection_job(&flat).unwrap_or_else(|| unreachable!());
        assert_eq!(job.host_id, "h-1");
        assert_eq!(job.host_identifier, "web-01");
        assert_eq!(job.port, 22);
        assert_eq!(
            job.credentials.auth_method,
            HostCredentialAuthMethod::SshPassword
        );
        assert_eq!(
            job.credentials.password.as_deref(),
            Some("top-secret-password")
        );
        let dbg = format!("{:?}", job.credentials);
        assert!(!dbg.contains("top-secret-password"));

        let nested = json!({
            "hostConnectionTestId": "t-1",
            "protocol": "WinRM",
            "address": "10.0.0.20",
            "useTls": true,
            "credentials": {
                "protocol": "WinRM",
                "authMethod": "WinRmNtlm",
                "username": "CORP\\mon",
                "password": "ntlm-password"
            }
        });
        let test_job = parse_connection_test_job(&nested).unwrap_or_else(|| unreachable!());
        assert_eq!(test_job.port, 5986);
        assert!(test_job.use_tls);
        assert_eq!(
            test_job.credentials.auth_method,
            HostCredentialAuthMethod::WinRmNtlm
        );
    }
}
