//! Agentless VMware vCenter / standalone ESXi collector and connection tester
//! (`packages/Probe/Utils/VMware/VMwareCollector.ts`, `VMwareCollectionErrors.ts`,
//! `Common/Types/VMware/VMwareProbeCollection.ts`, and `VMwareCollectionError.ts`
//! at `9d77202ce4e`).
//!
//! Pipeline for every collection or connection test:
//! 1. Normalize & validate the vCenter HTTPS address (`address`), resolve DNS and enforce SSRF
//!    protection (allowing RFC1918 / RFC4193 LAN targets while blocking loopback, link-local,
//!    multicast, unspecified, and cloud metadata endpoints), pinning sockets to the validated IPs.
//! 2. Connect over verified TLS 1.2+ (`tls`) BEFORE transmitting any HTTP bytes or passwords —
//!    enforcing WebPKI + `TrustedCas` when unpinned, or exact SHA-256 certificate pinning when
//!    `trustedCertificateFingerprint` is configured.
//! 3. Speak vSphere SOAP (`soap`), reusing cached sessions (`VSphereSessionCache`) across
//!    collections (with transparent 1x re-login on `NotAuthenticated`), or logging in and out
//!    cleanly for connection tests.
//! 4. Collect inventory, real-time performance counters, multi-sample swap rates, and vSAN
//!    metrics (`inventory`), and emit OpenTelemetry `vcenterreceiver`-compatible OTLP/JSON
//!    metrics (`otlp`) bounded by [`VMWARE_COLLECTION_MAX_PAYLOAD_BYTES`] (48 MiB).
//! 5. Classify every failure into an exact [`VMwareCollectionErrorCode`] and actionable user
//!    sentence — never leaking the vCenter password.

pub mod address;
pub mod inventory;
pub mod otlp;
pub mod soap;
pub mod tls;
pub mod xml;

#[cfg(test)]
mod coverage_tests;

use crate::trusted_ca::TrustedCas;
use crate::vmware::address::{normalize_vcenter_address, VCenterAddress};
use crate::vmware::inventory::{
    collect_vmware_inventory, get_swap_rate_sample_count, VMwareInventoryCollectorOptions,
};
use crate::vmware::otlp::build_vmware_otlp;
use crate::vmware::soap::{
    session_cache_key, MoRef, VSphereAbout, VSphereObject, VSphereSessionCache, VSphereSoapClient,
    VSphereSoapError,
};
use crate::vmware::tls::{
    resolve_vcenter_addresses, VMwarePresentedCertificate, VSphereHttpTransport, VSphereTransport,
    VSphereTransportError,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// How often a probe polls `/probe/vmware/work` (`VMWARE_PROBE_WORK_POLL_INTERVAL_IN_SECONDS`).
pub const VMWARE_PROBE_WORK_POLL_INTERVAL_SECS: u64 = 10;
/// Maximum concurrent vCenter collections per probe (`VMWARE_PROBE_COLLECTION_CONCURRENCY`).
pub const VMWARE_PROBE_COLLECTION_CONCURRENCY: usize = 4;
/// Maximum connection tests claimed per work response (`VMWARE_PROBE_TEST_BATCH_SIZE`).
pub const VMWARE_PROBE_TEST_BATCH_SIZE: usize = 5;
/// Largest uncompressed OTLP `resourceMetrics` JSON uploaded (`VMWARE_COLLECTION_MAX_PAYLOAD_BYTES`: 48 MiB).
pub const VMWARE_COLLECTION_MAX_PAYLOAD_BYTES: usize = 48 * 1024 * 1024;
/// Hard ceiling for one vCenter collection (`MAX_COLLECTION_TIME_IN_MS`: 10 minutes).
pub const MAX_COLLECTION_TIME: Duration = Duration::from_secs(10 * 60);
/// Hard ceiling for one vCenter connection test (`TEST_TIME_IN_MS`: 60 seconds).
pub const TEST_TIME: Duration = Duration::from_secs(60);

const MAX_SUMMARY_WARNINGS: usize = 20;

/// Stored error code explaining why a VMware collection or connection test failed
/// (`VMwareCollectionErrorCode` in `Common/Types/VMware/VMwareCollectionError.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VMwareCollectionErrorCode {
    /// The address is not valid HTTPS or contains an unsupported path/query/credentials.
    InvalidAddress,
    /// The address is or resolves to loopback, link-local, or cloud metadata.
    AddressNotAllowed,
    /// DNS lookup failed for the hostname.
    AddressNotFound,
    /// TCP connection refused on the target port.
    ConnectionRefused,
    /// TCP or TLS handshake timed out.
    ConnectionTimedOut,
    /// Other socket/network error.
    ConnectionFailed,
    /// TLS handshake failed (protocol/cipher mismatch, etc.).
    TlsFailed,
    /// Certificate is untrusted and no fingerprint is pinned.
    UntrustedCertificate,
    /// Presented certificate differs from the pinned SHA-256 fingerprint.
    CertificateChanged,
    /// Endpoint answered HTTPS but is not a vSphere SOAP API.
    NotVSphere,
    /// vCenter refused credentials or session re-authentication.
    InvalidLogin,
    /// Login succeeded but account lacks permission to read inventory.
    NoPermission,
    /// vSphere answered with another SOAP fault or oversized response.
    ApiError,
    /// Collection or test exceeded its time budget or per-request timeout.
    TimedOut,
    /// Uncompressed OTLP metrics exceeded [`VMWARE_COLLECTION_MAX_PAYLOAD_BYTES`].
    PayloadTooLarge,
    /// Probe is not permitted to collect this vCenter.
    ProbeNotAllowed,
    /// No probe picked up the job in time.
    ProbeNotAvailable,
    /// Unexpected internal error.
    Internal,
}

/// One vCenter collection job received from `POST /probe/vmware/work` (`VMwareCollectionJob`).
#[derive(Clone)]
pub struct VMwareCollectionJob {
    /// `VMwareVCenter._id`.
    pub vmware_vcenter_id: String,
    /// Display name for logs.
    pub vcenter_name: String,
    /// Raw or normalized vCenter URL.
    pub vcenter_url: String,
    /// vCenter username.
    pub username: String,
    /// vCenter password (never logged or returned in reports).
    pub password: String,
    /// Optional pinned SHA-256 certificate fingerprint.
    pub trusted_certificate_fingerprint: Option<String>,
    /// Configured collection interval in minutes.
    pub collection_interval_in_minutes: u32,
    /// `VMwareVCenter.collectionSettingsVersion` echoed back on report.
    pub settings_version: i64,
}

impl std::fmt::Debug for VMwareCollectionJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VMwareCollectionJob")
            .field("vmware_vcenter_id", &self.vmware_vcenter_id)
            .field("vcenter_name", &self.vcenter_name)
            .field("vcenter_url", &self.vcenter_url)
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

/// One vCenter connection test job received from `POST /probe/vmware/work` (`VMwareConnectionTestJob`).
#[derive(Clone)]
pub struct VMwareConnectionTestJob {
    /// `VMwareVCenterConnectionTest._id`.
    pub vmware_vcenter_connection_test_id: String,
    /// Raw or normalized vCenter URL.
    pub vcenter_url: String,
    /// vCenter username.
    pub username: String,
    /// vCenter password (never logged or returned in reports).
    pub password: String,
    /// Optional pinned SHA-256 certificate fingerprint.
    pub trusted_certificate_fingerprint: Option<String>,
}

impl std::fmt::Debug for VMwareConnectionTestJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VMwareConnectionTestJob")
            .field(
                "vmware_vcenter_connection_test_id",
                &self.vmware_vcenter_connection_test_id,
            )
            .field("vcenter_url", &self.vcenter_url)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field(
                "trusted_certificate_fingerprint",
                &self.trusted_certificate_fingerprint,
            )
            .finish()
    }
}

/// Inventory counts and server identity returned in reports (`VMwareCollectionSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VMwareCollectionSummary {
    /// Product name (e.g. `"VMware vCenter Server"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_name: Option<String>,
    /// Full product string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
    /// Version (e.g. `"8.0.2"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Build number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// `"VirtualCenter"` or `"HostAgent"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_type: Option<String>,
    /// API version string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// vCenter instance UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_uuid: Option<String>,
    /// Number of datacenters.
    pub datacenter_count: usize,
    /// Number of clusters.
    pub cluster_count: usize,
    /// Number of hosts.
    pub host_count: usize,
    /// Number of non-template VMs.
    pub vm_count: usize,
    /// Number of powered-on VMs.
    pub powered_on_vm_count: usize,
    /// Number of VM templates.
    pub template_count: usize,
    /// Number of datastores.
    pub datastore_count: usize,
    /// Number of resource pools (excluding `VirtualApp`).
    pub resource_pool_count: usize,
    /// Number of emitted OTLP resources (present on collection reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_count: Option<usize>,
    /// Number of emitted OTLP datapoints (present on collection reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datapoint_count: Option<usize>,
    /// Non-fatal warnings (capped at 20).
    pub warnings: Vec<String>,
}

/// Report posted to `POST /probe/vmware/collection` (`VMwareCollectionReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VMwareCollectionReport {
    /// `VMwareVCenter._id`.
    #[serde(rename = "vmwareVCenterId")]
    pub vmware_vcenter_id: String,
    /// Echoed `settingsVersion`.
    pub settings_version: i64,
    /// ISO-8601 collection start timestamp.
    pub collected_at: String,
    /// `"Succeeded"` or `"Failed"`.
    pub status: String,
    /// Structured error code on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<VMwareCollectionErrorCode>,
    /// Actionable user-facing failure message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Peer certificate metadata on `UntrustedCertificate` / `CertificateChanged`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<VMwarePresentedCertificate>,
    /// Summary counts and vCenter identity on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<VMwareCollectionSummary>,
    /// Elapsed milliseconds.
    pub duration_in_ms: u64,
    /// OTLP/JSON `resourceMetrics` array on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_metrics: Option<Vec<Value>>,
}

/// Report posted to `POST /probe/vmware/test` (`VMwareConnectionTestReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VMwareConnectionTestReport {
    /// `VMwareVCenterConnectionTest._id` (exact Node contract field).
    #[serde(rename = "vmwareVCenterConnectionTestId")]
    pub vmware_vcenter_connection_test_id: String,
    /// `"Succeeded"` or `"Failed"`.
    pub status: String,
    /// Structured error code on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<VMwareCollectionErrorCode>,
    /// Actionable user-facing failure message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Peer certificate metadata on `UntrustedCertificate` / `CertificateChanged`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<VMwarePresentedCertificate>,
    /// Summary counts and vCenter identity on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<VMwareCollectionSummary>,
    /// Elapsed milliseconds.
    pub duration_in_ms: u64,
}

/// Classified error produced by [`classify_vmware_error`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedVMwareError {
    /// Machine-readable error code.
    pub code: VMwareCollectionErrorCode,
    /// Human-readable actionable message (never contains the password).
    pub message: String,
    /// Presented peer certificate when TLS certificate trust failed.
    pub presented_certificate: Option<VMwarePresentedCertificate>,
}

/// Internal error type spanning address/DNS/TLS/SOAP/collector checks.
#[derive(Debug)]
pub enum VMwareCollectorError {
    /// Explicitly classified collector decision (`NoPermission`, `PayloadTooLarge`, `TimedOut`, ...).
    Decision {
        /// Exact error code.
        code: VMwareCollectionErrorCode,
        /// Exact user-facing message.
        message: String,
    },
    /// SOAP / XML / transport error.
    Soap(VSphereSoapError),
    /// Direct transport / DNS error before SOAP.
    Transport(VSphereTransportError),
}

impl From<VSphereSoapError> for VMwareCollectorError {
    fn from(err: VSphereSoapError) -> Self {
        Self::Soap(err)
    }
}

impl From<VSphereTransportError> for VMwareCollectorError {
    fn from(err: VSphereTransportError) -> Self {
        Self::Transport(err)
    }
}

/// Parses a raw JSON collection job from `/probe/vmware/work`, accepting both Node's exact
/// field names (`vcenterName`, `username`, `password`, `collectionIntervalInMinutes`) and
/// Rust `ou-ingest` aliases (`name`, `vcenterUsername`, `vcenterPassword`).
pub fn parse_collection_job(raw: &Value) -> Option<VMwareCollectionJob> {
    let id = read_non_empty_str(raw, &["vmwareVCenterId", "id"])?;
    let vcenter_name = read_non_empty_str(raw, &["vcenterName", "name"]).unwrap_or_default();
    let vcenter_url = read_string_or_empty(raw, &["vcenterUrl"]);
    let username = read_string_or_empty(raw, &["username", "vcenterUsername"]);
    let password = read_string_or_empty(raw, &["password", "vcenterPassword"]);
    let trusted_certificate_fingerprint =
        read_non_empty_str(raw, &["trustedCertificateFingerprint"]);
    let collection_interval_in_minutes = raw
        .get("collectionIntervalInMinutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .unwrap_or(5);
    let settings_version = raw
        .get("settingsVersion")
        .or_else(|| raw.get("collectionSettingsVersion"))
        .and_then(Value::as_i64)
        .unwrap_or(0);

    Some(VMwareCollectionJob {
        vmware_vcenter_id: id,
        vcenter_name,
        vcenter_url,
        username,
        password,
        trusted_certificate_fingerprint,
        collection_interval_in_minutes,
        settings_version,
    })
}

/// Parses a raw JSON connection test job from `/probe/vmware/work`, accepting both Node's
/// `vmwareVCenterConnectionTestId` / `username` / `password` and `ou-ingest` aliases
/// `vmwareConnectionTestId` / `vcenterUsername` / `vcenterPassword`.
pub fn parse_connection_test_job(raw: &Value) -> Option<VMwareConnectionTestJob> {
    let id = read_non_empty_str(
        raw,
        &[
            "vmwareVCenterConnectionTestId",
            "vmwareConnectionTestId",
            "id",
        ],
    )?;
    let vcenter_url = read_string_or_empty(raw, &["vcenterUrl"]);
    let username = read_string_or_empty(raw, &["username", "vcenterUsername"]);
    let password = read_string_or_empty(raw, &["password", "vcenterPassword"]);
    let trusted_certificate_fingerprint =
        read_non_empty_str(raw, &["trustedCertificateFingerprint"]);

    Some(VMwareConnectionTestJob {
        vmware_vcenter_connection_test_id: id,
        vcenter_url,
        username,
        password,
        trusted_certificate_fingerprint,
    })
}

fn read_non_empty_str(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = raw.get(*key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn read_string_or_empty(raw: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(val) = raw.get(*key).and_then(Value::as_str) {
            return val.to_string();
        }
    }
    String::new()
}

/// Computes how long one collection may take (`getCollectionBudgetInMs`): at least 1 minute,
/// capped at 10 minutes.
pub fn get_collection_budget(collection_interval_in_minutes: u32) -> Duration {
    let minutes = u64::from(collection_interval_in_minutes.max(1));
    Duration::from_secs(minutes.saturating_mul(60)).min(MAX_COLLECTION_TIME)
}

/// Formats byte sizes as `"48 MiB"`, `"2.5 MiB"`, `"300 KiB"` (`formatSize`).
pub fn format_size(bytes: usize) -> String {
    let mib = (bytes as f64) / (1024.0 * 1024.0);
    if mib >= 10.0 {
        return format!("{} MiB", mib.round() as u64);
    }
    if mib >= 1.0 {
        return format!("{mib:.1} MiB");
    }
    let kib = ((bytes as f64) / 1024.0).round().max(1.0) as u64;
    format!("{kib} KiB")
}

/// Formats durations as `"2 minutes"`, `"1 minute"`, `"45 seconds"` (`formatDuration`).
pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 60_000 {
        let secs = (((millis as f64) / 1000.0).round() as u64).max(1);
        return if secs == 1 {
            "1 second".to_string()
        } else {
            format!("{secs} seconds")
        };
    }
    let mins = (((millis as f64) / 60_000.0).round() as u64).max(1);
    if mins == 1 {
        "1 minute".to_string()
    } else {
        format!("{mins} minutes")
    }
}

/// Classifies any VMware collector error into an exact [`VMwareCollectionErrorCode`] and
/// user-facing sentence (`classifyVMwareError` in `VMwareCollectionErrors.ts`).
pub fn classify_vmware_error(
    error: &VMwareCollectorError,
    host: &str,
    port: u16,
    username: &str,
) -> ClassifiedVMwareError {
    let where_str = format!("{host}:{port}");
    match error {
        VMwareCollectorError::Decision { code, message } => ClassifiedVMwareError {
            code: *code,
            message: message.clone(),
            presented_certificate: None,
        },
        VMwareCollectorError::Transport(t) | VMwareCollectorError::Soap(VSphereSoapError::Transport(t)) => {
            classify_transport_error(t, host, port)
        }
        VMwareCollectorError::Soap(VSphereSoapError::Fault {
            fault_type,
            fault_string,
            ..
        }) => match fault_type.as_str() {
            "InvalidLogin" => ClassifiedVMwareError {
                code: VMwareCollectionErrorCode::InvalidLogin,
                message: format!(
                    "vCenter at {where_str} refused the login for {username}: the user name or password is wrong, or the account is locked. Use the full user name with its domain, such as oneuptime@vsphere.local."
                ),
                presented_certificate: None,
            },
            "NotAuthenticated" => ClassifiedVMwareError {
                code: VMwareCollectionErrorCode::InvalidLogin,
                message: format!(
                    "vCenter at {where_str} ended the session of {username} and did not accept the login again."
                ),
                presented_certificate: None,
            },
            "NoPermission" => ClassifiedVMwareError {
                code: VMwareCollectionErrorCode::NoPermission,
                message: format!(
                    "{username} may not read part of vCenter's inventory (NoPermission). Give it the Read-Only role on the top-level vCenter object, with Propagate to children ticked."
                ),
                presented_certificate: None,
            },
            _ => {
                let detail = if fault_string.is_empty() {
                    fault_type.clone()
                } else {
                    format!("{fault_type}: {fault_string}")
                };
                ClassifiedVMwareError {
                    code: VMwareCollectionErrorCode::ApiError,
                    message: format!("vCenter at {where_str} answered with an error: {detail}"),
                    presented_certificate: None,
                }
            }
        },
        VMwareCollectorError::Soap(VSphereSoapError::NotVSphere(msg)) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::NotVSphere,
            message: format!(
                "{where_str} is not a vSphere API: {msg} Enter the address of vCenter Server or a standalone ESXi host."
            ),
            presented_certificate: None,
        },
        VMwareCollectorError::Soap(VSphereSoapError::Xml(err)) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::NotVSphere,
            message: format!(
                "{where_str} is not a vSphere API: {err} Enter the address of vCenter Server or a standalone ESXi host."
            ),
            presented_certificate: None,
        },
        VMwareCollectorError::Soap(VSphereSoapError::Internal(msg)) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::Internal,
            message: format!("The probe could not collect {where_str}: {msg}"),
            presented_certificate: None,
        },
    }
}

fn classify_transport_error(
    err: &VSphereTransportError,
    host: &str,
    port: u16,
) -> ClassifiedVMwareError {
    let where_str = format!("{host}:{port}");
    match err {
        VSphereTransportError::CertificateUntrusted { message, cert } => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::UntrustedCertificate,
            message: message.clone(),
            presented_certificate: Some((**cert).clone()),
        },
        VSphereTransportError::CertificateChanged { message, cert } => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::CertificateChanged,
            message: message.clone(),
            presented_certificate: Some((**cert).clone()),
        },
        VSphereTransportError::AddressNotFound(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::AddressNotFound,
            message: msg.clone(),
            presented_certificate: None,
        },
        VSphereTransportError::AddressNotAllowed(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::AddressNotAllowed,
            message: msg.clone(),
            presented_certificate: None,
        },
        VSphereTransportError::ConnectionRefused(_) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::ConnectionRefused,
            message: format!(
                "{where_str} refused the connection: nothing listens on port {port} there. vCenter serves its API on HTTPS port 443 unless it was changed."
            ),
            presented_certificate: None,
        },
        VSphereTransportError::ConnectionTimedOut(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::ConnectionTimedOut,
            message: format!(
                "The probe got no answer from {where_str}: {msg} Allow the probe's machine to reach vCenter on TCP {port}, or pick a probe in vCenter's network."
            ),
            presented_certificate: None,
        },
        VSphereTransportError::ConnectionFailed { code, message } => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::ConnectionFailed,
            message: format!("The probe could not connect to {where_str} ({code}): {message}"),
            presented_certificate: None,
        },
        VSphereTransportError::TlsFailed(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::TlsFailed,
            message: if msg.starts_with("The secure connection") {
                format!("{msg} Check that the address points at vCenter's HTTPS port.")
            } else {
                format!(
                    "The secure connection to {where_str} failed: {msg} Check that the address points at vCenter's HTTPS port."
                )
            },
            presented_certificate: None,
        },
        VSphereTransportError::RequestTimedOut(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::TimedOut,
            message: format!(
                "{msg} vCenter at {where_str} may be overloaded; collect less often, or check its health."
            ),
            presented_certificate: None,
        },
        VSphereTransportError::ResponseTooLarge(msg) => ClassifiedVMwareError {
            code: VMwareCollectionErrorCode::ApiError,
            message: format!("vCenter at {where_str} answered with more than the probe reads: {msg}"),
            presented_certificate: None,
        },
    }
}

/// Async DNS resolver hook for [`VMwareCollectorDeps`].
pub type ResolveFuture =
    Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, VSphereTransportError>> + Send>>;

/// DNS resolver closure stored in [`VMwareCollectorDeps`].
pub type ResolveFn = Arc<dyn Fn(&str, u16) -> ResolveFuture + Send + Sync>;

/// Transport factory closure stored in [`VMwareCollectorDeps`].
pub type TransportFactory = Arc<
    dyn Fn(&VCenterAddress, Vec<IpAddr>, Option<String>) -> Arc<dyn VSphereTransport> + Send + Sync,
>;

/// Injectable dependencies for [`VMwareCollector`] (used in unit/integration tests).
pub struct VMwareCollectorDeps {
    /// Resolves `(host, port)` to validated target IPs.
    pub resolve: ResolveFn,
    /// Creates a [`VSphereTransport`] pinned to the resolved IPs.
    pub create_transport: TransportFactory,
    /// Wall-clock source.
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// OTLP scope version (`probe_version`).
    pub scope_version: String,
    /// Whether to query vSAN performance on vSAN clusters.
    pub collect_vsan: bool,
    /// Override for [`VMWARE_COLLECTION_MAX_PAYLOAD_BYTES`].
    pub max_payload_bytes: usize,
    /// Override for per-collection deadline.
    pub collection_timeout: Option<Duration>,
    /// Override for connection test deadline.
    pub test_timeout: Option<Duration>,
}

impl std::fmt::Debug for VMwareCollectorDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VMwareCollectorDeps")
            .field("scope_version", &self.scope_version)
            .field("collect_vsan", &self.collect_vsan)
            .field("max_payload_bytes", &self.max_payload_bytes)
            .field("collection_timeout", &self.collection_timeout)
            .field("test_timeout", &self.test_timeout)
            .finish()
    }
}

impl VMwareCollectorDeps {
    /// Production dependencies using real DNS+SSRF resolution and [`VSphereHttpTransport`].
    pub fn production(trusted_cas: TrustedCas, probe_version: String) -> Self {
        Self {
            resolve: Arc::new(|host, port| {
                let host = host.to_string();
                Box::pin(async move { resolve_vcenter_addresses(&host, port).await })
            }),
            create_transport: Arc::new(move |address, pinned_addresses, trusted_fingerprint| {
                Arc::new(VSphereHttpTransport::new(
                    address.host.clone(),
                    address.port,
                    pinned_addresses,
                    trusted_fingerprint,
                    trusted_cas.clone(),
                ))
            }),
            now: Arc::new(Utc::now),
            scope_version: probe_version,
            collect_vsan: true,
            max_payload_bytes: VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
        }
    }
}

fn no_inventory_error(username: &str) -> VMwareCollectorError {
    VMwareCollectorError::Decision {
        code: VMwareCollectionErrorCode::NoPermission,
        message: format!(
            "{username} logged in but sees no datacenter. Give it the Read-Only role on the top-level vCenter object, with Propagate to children ticked."
        ),
    }
}

fn summarize(
    about: Option<&VSphereAbout>,
    counts: SummaryCounts,
    warnings: Vec<String>,
) -> VMwareCollectionSummary {
    let clean = |opt: Option<&String>| -> Option<String> {
        opt.and_then(|s| (!s.is_empty()).then(|| s.clone()))
    };
    VMwareCollectionSummary {
        product_name: about.and_then(|a| clean(a.name.as_ref())),
        full_name: about.and_then(|a| clean(a.full_name.as_ref())),
        version: about.and_then(|a| clean(a.version.as_ref())),
        build: about.and_then(|a| clean(a.build.as_ref())),
        api_type: about.and_then(|a| clean(a.api_type.as_ref())),
        api_version: about.and_then(|a| clean(a.api_version.as_ref())),
        instance_uuid: about.and_then(|a| clean(a.instance_uuid.as_ref())),
        datacenter_count: counts.datacenter_count,
        cluster_count: counts.cluster_count,
        host_count: counts.host_count,
        vm_count: counts.vm_count,
        powered_on_vm_count: counts.powered_on_vm_count,
        template_count: counts.template_count,
        datastore_count: counts.datastore_count,
        resource_pool_count: counts.resource_pool_count,
        resource_count: counts.resource_count,
        datapoint_count: counts.datapoint_count,
        warnings: warnings.into_iter().take(MAX_SUMMARY_WARNINGS).collect(),
    }
}

struct SummaryCounts {
    datacenter_count: usize,
    cluster_count: usize,
    host_count: usize,
    vm_count: usize,
    powered_on_vm_count: usize,
    template_count: usize,
    datastore_count: usize,
    resource_pool_count: usize,
    resource_count: Option<usize>,
    datapoint_count: Option<usize>,
}

/// Top-level VMware collector & connection tester (`VMwareCollector`).
#[derive(Debug)]
pub struct VMwareCollector;

impl VMwareCollector {
    /// Collects one vCenter using production DNS, verified TLS, and session caching.
    pub async fn collect(
        job: &VMwareCollectionJob,
        sessions: &VSphereSessionCache,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> VMwareCollectionReport {
        let deps = VMwareCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::collect_with_deps(job, sessions, &deps).await
    }

    /// Collects one vCenter using injectable [`VMwareCollectorDeps`].
    pub async fn collect_with_deps(
        job: &VMwareCollectionJob,
        sessions: &VSphereSessionCache,
        deps: &VMwareCollectorDeps,
    ) -> VMwareCollectionReport {
        let started_at = (deps.now)();
        let mut report = VMwareCollectionReport {
            vmware_vcenter_id: job.vmware_vcenter_id.clone(),
            settings_version: job.settings_version,
            collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Failed".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            duration_in_ms: 0,
            resource_metrics: None,
        };

        let address = match normalize_vcenter_address(&job.vcenter_url) {
            Ok(addr) => addr,
            Err(err) => {
                report.error_code = Some(VMwareCollectionErrorCode::InvalidAddress);
                report.error_message = Some(err);
                return report;
            }
        };

        let session_key = session_cache_key(
            &job.vmware_vcenter_id,
            &address.url,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
        );
        let budget = deps
            .collection_timeout
            .unwrap_or_else(|| get_collection_budget(job.collection_interval_in_minutes));
        let user_agent = format!("OneUptime-Probe/{} (VMware collection)", deps.scope_version);

        let outcome: Result<(), VMwareCollectorError> = async {
            let pinned_addresses = (deps.resolve)(&address.host, address.port).await?;
            let transport = (deps.create_transport)(
                &address,
                pinned_addresses,
                job.trusted_certificate_fingerprint.clone(),
            );

            let mut client = VSphereSoapClient::new(
                transport,
                user_agent,
                sessions.get(&session_key),
            );
            client.set_credentials(job.username.clone(), job.password.clone());

            let collect_future = async {
                client.negotiate_version().await?;
                client.retrieve_service_content().await?;
                if !client.has_session() {
                    client.login(&job.username, &job.password).await?;
                }
                let options = VMwareInventoryCollectorOptions {
                    collect_vsan: deps.collect_vsan,
                    swap_rate_sample_count: get_swap_rate_sample_count(Some(
                        job.collection_interval_in_minutes,
                    )),
                    collected_at: (deps.now)(),
                };
                collect_vmware_inventory(&mut client, options).await
            };

            let snapshot = match tokio::time::timeout(budget, collect_future).await {
                Ok(res) => res?,
                Err(_) => {
                    return Err(VMwareCollectorError::Decision {
                        code: VMwareCollectionErrorCode::TimedOut,
                        message: format!(
                            "Collecting {} took longer than {}. Collect it less often, or check vCenter's load.",
                            address.host,
                            format_duration(budget)
                        ),
                    });
                }
            };

            if snapshot.datacenters.is_empty() {
                return Err(no_inventory_error(&job.username));
            }

            let built = build_vmware_otlp(&snapshot, &deps.scope_version);
            let payload_bytes = serde_json::to_vec(&built.resource_metrics)
                .map(|b| b.len())
                .unwrap_or(0);
            if payload_bytes > deps.max_payload_bytes {
                return Err(VMwareCollectorError::Decision {
                    code: VMwareCollectionErrorCode::PayloadTooLarge,
                    message: format!(
                        "This vCenter's collection is {} of metrics, more than the {} one probe upload takes. Use the VMware agent for this vCenter.",
                        format_size(payload_bytes),
                        format_size(deps.max_payload_bytes)
                    ),
                });
            }

            let mut warnings = Vec::new();
            if built.host_count == 0 {
                warnings.push(format!(
                    "{} sees datacenters but no hosts. Check that its Read-Only role is propagated to children.",
                    job.username
                ));
            }
            warnings.extend(snapshot.warnings);
            warnings.extend(built.warnings);

            if let Some(cookie) = client.session_cookie() {
                sessions.set(session_key.clone(), cookie.to_string());
            }

            report.status = "Succeeded".to_string();
            report.resource_metrics = Some(built.resource_metrics);
            report.summary = Some(summarize(
                client.service_content().ok().map(|sc| &sc.about),
                SummaryCounts {
                    datacenter_count: built.datacenter_count,
                    cluster_count: built.cluster_count,
                    host_count: built.host_count,
                    vm_count: built.vm_count,
                    powered_on_vm_count: built.powered_on_vm_count,
                    template_count: built.template_count,
                    datastore_count: built.datastore_count,
                    resource_pool_count: built.resource_pool_count,
                    resource_count: Some(built.resource_count),
                    datapoint_count: Some(built.datapoint_count),
                },
                warnings,
            ));
            Ok(())
        }
        .await;

        if let Err(err) = outcome {
            let classified =
                classify_vmware_error(&err, &address.host, address.port, &job.username);
            if matches!(
                classified.code,
                VMwareCollectionErrorCode::InvalidLogin
                    | VMwareCollectionErrorCode::CertificateChanged
                    | VMwareCollectionErrorCode::UntrustedCertificate
            ) {
                sessions.forget(&session_key);
            }
            report.status = "Failed".to_string();
            report.error_code = Some(classified.code);
            report.error_message = Some(classified.message);
            report.presented_certificate = classified.presented_certificate;
        }

        let elapsed = (deps.now)()
            .signed_duration_since(started_at)
            .num_milliseconds();
        report.duration_in_ms = u64::try_from(elapsed.max(0)).unwrap_or(0);
        report
    }

    /// Runs a vCenter connection test using production DNS and verified TLS.
    pub async fn test(
        job: &VMwareConnectionTestJob,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> VMwareConnectionTestReport {
        let deps = VMwareCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::test_with_deps(job, &deps).await
    }

    /// Runs a vCenter connection test using injectable [`VMwareCollectorDeps`].
    pub async fn test_with_deps(
        job: &VMwareConnectionTestJob,
        deps: &VMwareCollectorDeps,
    ) -> VMwareConnectionTestReport {
        let started_at = (deps.now)();
        let mut report = VMwareConnectionTestReport {
            vmware_vcenter_connection_test_id: job.vmware_vcenter_connection_test_id.clone(),
            status: "Failed".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            duration_in_ms: 0,
        };

        let address = match normalize_vcenter_address(&job.vcenter_url) {
            Ok(addr) => addr,
            Err(err) => {
                report.error_code = Some(VMwareCollectionErrorCode::InvalidAddress);
                report.error_message = Some(err);
                return report;
            }
        };

        let test_timeout = deps.test_timeout.unwrap_or(TEST_TIME);
        let user_agent = format!("OneUptime-Probe/{} (VMware collection)", deps.scope_version);

        let outcome: Result<VMwareCollectionSummary, VMwareCollectorError> = async {
            let pinned_addresses = (deps.resolve)(&address.host, address.port).await?;
            let transport = (deps.create_transport)(
                &address,
                pinned_addresses,
                job.trusted_certificate_fingerprint.clone(),
            );
            let mut client = VSphereSoapClient::new(transport, user_agent, None);
            match tokio::time::timeout(test_timeout, Self::test_with_client(&mut client, job)).await
            {
                Ok(res) => res,
                Err(_) => Err(VMwareCollectorError::Decision {
                    code: VMwareCollectionErrorCode::TimedOut,
                    message: format!(
                        "{} did not finish the test within {}.",
                        address.host,
                        format_duration(test_timeout)
                    ),
                }),
            }
        }
        .await;

        match outcome {
            Ok(summary) => {
                report.status = "Succeeded".to_string();
                report.summary = Some(summary);
            }
            Err(err) => {
                let classified =
                    classify_vmware_error(&err, &address.host, address.port, &job.username);
                report.status = "Failed".to_string();
                report.error_code = Some(classified.code);
                report.error_message = Some(classified.message);
                report.presented_certificate = classified.presented_certificate;
            }
        }

        let elapsed = (deps.now)()
            .signed_duration_since(started_at)
            .num_milliseconds();
        report.duration_in_ms = u64::try_from(elapsed.max(0)).unwrap_or(0);
        report
    }

    async fn test_with_client(
        client: &mut VSphereSoapClient,
        job: &VMwareConnectionTestJob,
    ) -> Result<VMwareCollectionSummary, VMwareCollectorError> {
        client.negotiate_version().await?;
        let content = client.retrieve_service_content().await?;
        client.login(&job.username, &job.password).await?;

        let result = Self::count_inventory_for_test(
            client,
            &content.root_folder,
            &content.about,
            &job.username,
        )
        .await;
        let _ = client.logout().await;
        result
    }

    async fn count_inventory_for_test(
        client: &mut VSphereSoapClient,
        root_folder: &MoRef,
        about: &VSphereAbout,
        username: &str,
    ) -> Result<VMwareCollectionSummary, VMwareCollectorError> {
        let view = client
            .create_container_view(
                root_folder,
                &[
                    "Datacenter",
                    "ClusterComputeResource",
                    "HostSystem",
                    "VirtualMachine",
                    "Datastore",
                    "ResourcePool",
                ],
            )
            .await?;

        let inner: Result<VMwareCollectionSummary, VMwareCollectorError> = async {
            let datacenters = client
                .retrieve_from_view(&view, "Datacenter", &["name"], 500)
                .await?;
            if datacenters.is_empty() {
                return Err(no_inventory_error(username));
            }
            let clusters = client
                .retrieve_from_view(&view, "ClusterComputeResource", &["name"], 500)
                .await?;
            let hosts = client
                .retrieve_from_view(&view, "HostSystem", &["name"], 500)
                .await?;
            let vms: Vec<VSphereObject> = client
                .retrieve_from_view(
                    &view,
                    "VirtualMachine",
                    &["config.template", "runtime.powerState"],
                    500,
                )
                .await?;
            let datastores = client
                .retrieve_from_view(&view, "Datastore", &["name"], 500)
                .await?;
            let pools = client
                .retrieve_from_view(&view, "ResourcePool", &["name"], 500)
                .await?;

            let mut vm_count = 0usize;
            let mut powered_on_vm_count = 0usize;
            let mut template_count = 0usize;
            for vm in &vms {
                let is_template = vm
                    .properties
                    .get("config.template")
                    .is_some_and(|el| el.text.trim() == "true");
                if is_template {
                    template_count += 1;
                    continue;
                }
                vm_count += 1;
                if vm
                    .properties
                    .get("runtime.powerState")
                    .is_some_and(|el| el.text.trim() == "poweredOn")
                {
                    powered_on_vm_count += 1;
                }
            }

            let mut warnings = Vec::new();
            if hosts.is_empty() {
                warnings.push(format!(
                    "{username} sees datacenters but no hosts. Check that its Read-Only role is propagated to children."
                ));
            }

            let resource_pool_count = pools
                .iter()
                .filter(|pool| pool.mo_ref.kind != "VirtualApp")
                .count();

            Ok(summarize(
                Some(about),
                SummaryCounts {
                    datacenter_count: datacenters.len(),
                    cluster_count: clusters.len(),
                    host_count: hosts.len(),
                    vm_count,
                    powered_on_vm_count,
                    template_count,
                    datastore_count: datastores.len(),
                    resource_pool_count,
                    resource_count: None,
                    datapoint_count: None,
                },
                warnings,
            ))
        }
        .await;

        let _ = client.destroy_view(&view).await;
        inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{localhost_leaf, pem_of, self_signed_localhost_leaf, TestCa};
    use crate::vmware::tls::{VSphereHttpRequest, VSphereHttpResponse};
    use async_trait::async_trait;
    use axum::body::Bytes;
    use axum::http::header::{CONTENT_TYPE, SET_COOKIE};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;
    use http_body_util::BodyExt;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use parking_lot::Mutex;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    async fn serve_https_router(
        app: Router,
        cert_der: Vec<u8>,
        key: PrivateKeyDer<'static>,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>>
    {
        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let io = TokioIo::new(tls);
                    let svc = service_fn(move |req: http::Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        async move {
                            let (parts, incoming) = req.into_parts();
                            let bytes = incoming
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let axum_req =
                                http::Request::from_parts(parts, axum::body::Body::from(bytes));
                            app.oneshot(axum_req).await
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        Ok((addr, task))
    }

    #[derive(Debug)]
    struct MockSoapTransport {
        requests: Arc<Mutex<Vec<VSphereHttpRequest>>>,
        fail_first_cookie_as_expired: AtomicBool,
        reject_login: AtomicBool,
        empty_datacenters: AtomicBool,
        no_hosts: AtomicBool,
        not_vsphere: AtomicBool,
    }

    impl MockSoapTransport {
        fn new() -> Self {
            Self {
                requests: Arc::new(Mutex::new(Vec::new())),
                fail_first_cookie_as_expired: AtomicBool::new(false),
                reject_login: AtomicBool::new(false),
                empty_datacenters: AtomicBool::new(false),
                no_hosts: AtomicBool::new(false),
                not_vsphere: AtomicBool::new(false),
            }
        }
    }

    fn soap_ok(body: &str) -> VSphereHttpResponse {
        VSphereHttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body>{body}</soapenv:Body></soapenv:Envelope>"#
            ),
        }
    }

    fn soap_fault(fault_type: &str, fault_string: &str) -> VSphereHttpResponse {
        VSphereHttpResponse {
            status: 500,
            headers: BTreeMap::new(),
            body: format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><soapenv:Fault><faultcode>ServerFaultCode</faultcode><faultstring>{fault_string}</faultstring><detail><{fault_type}Fault xsi:type="{fault_type}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/></detail></soapenv:Fault></soapenv:Body></soapenv:Envelope>"#
            ),
        }
    }

    #[async_trait]
    impl VSphereTransport for MockSoapTransport {
        async fn send(
            &self,
            request: VSphereHttpRequest,
        ) -> Result<VSphereHttpResponse, VSphereTransportError> {
            self.requests.lock().push(request.clone());
            if self.not_vsphere.load(Ordering::SeqCst) {
                return Ok(VSphereHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: "<html><body>Not vCenter</body></html>".to_string(),
                });
            }

            if request.method == "GET" && request.path == "/sdk/vimServiceVersions.xml" {
                return Ok(VSphereHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: r#"<namespaces version="1.0"><namespace><name>urn:vim25</name><version>8.0.2.0</version></namespace></namespaces>"#.to_string(),
                });
            }

            let body = request.body.as_deref().unwrap_or_default();
            if body.contains("<RetrieveServiceContent") {
                return Ok(soap_ok(
                    r#"<RetrieveServiceContentResponse xmlns="urn:vim25"><returnval>
                        <rootFolder type="Folder">group-d1</rootFolder>
                        <propertyCollector type="PropertyCollector">propertyCollector</propertyCollector>
                        <viewManager type="ViewManager">ViewManager</viewManager>
                        <sessionManager type="SessionManager">SessionManager</sessionManager>
                        <perfManager type="PerformanceManager">PerfMgr</perfManager>
                        <about>
                            <name>VMware vCenter Server</name>
                            <fullName>VMware vCenter Server 8.0.2 build-22617221</fullName>
                            <version>8.0.2</version>
                            <build>22617221</build>
                            <apiType>VirtualCenter</apiType>
                            <apiVersion>8.0.2.0</apiVersion>
                            <instanceUuid>vcenter-uuid-1</instanceUuid>
                        </about>
                    </returnval></RetrieveServiceContentResponse>"#,
                ));
            }

            if body.contains("<Login ") {
                if self.reject_login.load(Ordering::SeqCst) {
                    return Ok(soap_fault(
                        "InvalidLogin",
                        "Cannot complete login due to an incorrect user name or password.",
                    ));
                }
                let mut headers = BTreeMap::new();
                headers.insert(
                    "set-cookie".to_string(),
                    vec![
                        "vmware_soap_session=\"session-abc-123\"; Path=/; HttpOnly; Secure"
                            .to_string(),
                    ],
                );
                return Ok(VSphereHttpResponse {
                    status: 200,
                    headers,
                    body: r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><LoginResponse xmlns="urn:vim25"><returnval><key>k1</key></returnval></LoginResponse></soapenv:Body></soapenv:Envelope>"#.to_string(),
                });
            }

            if body.contains("<Logout ") {
                return Ok(soap_ok(r#"<LogoutResponse xmlns="urn:vim25"/>"#));
            }

            if body.contains("<CreateContainerView") {
                if self
                    .fail_first_cookie_as_expired
                    .swap(false, Ordering::SeqCst)
                {
                    return Ok(soap_fault(
                        "NotAuthenticated",
                        "The session is not authenticated.",
                    ));
                }
                return Ok(soap_ok(
                    r#"<CreateContainerViewResponse xmlns="urn:vim25"><returnval type="ContainerView">session[1]cv-1</returnval></CreateContainerViewResponse>"#,
                ));
            }

            if body.contains("<DestroyView") {
                return Ok(soap_ok(r#"<DestroyViewResponse xmlns="urn:vim25"/>"#));
            }

            if body.contains("<ContinueRetrievePropertiesEx") {
                return Ok(soap_ok(
                    r#"<ContinueRetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                        <objects>
                            <obj type="VirtualMachine">vm-2</obj>
                            <propSet><name>name</name><val>ubuntu-template</val></propSet>
                            <propSet><name>config.template</name><val>true</val></propSet>
                            <propSet><name>runtime.powerState</name><val>poweredOff</val></propSet>
                        </objects>
                    </returnval></ContinueRetrievePropertiesExResponse>"#,
                ));
            }

            if body.contains("<RetrievePropertiesEx") {
                if body.contains("<type>PerformanceManager</type>") {
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="PerformanceManager">PerfMgr</obj>
                                <propSet><name>perfCounter</name><val>
                                    <PerfCounterInfo><key>101</key><nameInfo><key>bytesTx</key></nameInfo><groupInfo><key>net</key></groupInfo><unitInfo><key>kiloBytesPerSecond</key></unitInfo><rollupType>average</rollupType></PerfCounterInfo>
                                    <PerfCounterInfo><key>201</key><nameInfo><key>swapoutRate</key></nameInfo><groupInfo><key>mem</key></groupInfo><unitInfo><key>kiloBytesPerSecond</key></unitInfo><rollupType>average</rollupType></PerfCounterInfo>
                                    <PerfCounterInfo><key>202</key><nameInfo><key>swapinRate</key></nameInfo><groupInfo><key>mem</key></groupInfo><unitInfo><key>kiloBytesPerSecond</key></unitInfo><rollupType>average</rollupType></PerfCounterInfo>
                                </val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>Datacenter</type>") {
                    if self.empty_datacenters.load(Ordering::SeqCst) {
                        return Ok(soap_ok(
                            r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval/></RetrievePropertiesExResponse>"#,
                        ));
                    }
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="Datacenter">datacenter-1</obj>
                                <propSet><name>name</name><val>DC-East</val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>Datastore</type>") {
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="Datastore">datastore-1</obj>
                                <propSet><name>name</name><val>ds-nvme-01</val></propSet>
                                <propSet><name>summary.capacity</name><val>1000000000000</val></propSet>
                                <propSet><name>summary.freeSpace</name><val>400000000000</val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>ClusterComputeResource</type>")
                    || body.contains("<type>ComputeResource</type>")
                {
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="ClusterComputeResource">domain-c1</obj>
                                <propSet><name>name</name><val>Cluster-Prod</val></propSet>
                                <propSet><name>host</name><val><ManagedObjectReference type="HostSystem">host-1</ManagedObjectReference></val></propSet>
                                <propSet><name>summary</name><val>
                                    <totalCpu>48000</totalCpu>
                                    <effectiveCpu>45000</effectiveCpu>
                                    <totalMemory>274877906944</totalMemory>
                                    <effectiveMemory>256000</effectiveMemory>
                                    <overallStatus>green</overallStatus>
                                </val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>HostSystem</type>") {
                    if self.no_hosts.load(Ordering::SeqCst) {
                        return Ok(soap_ok(
                            r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval/></RetrievePropertiesExResponse>"#,
                        ));
                    }
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="HostSystem">host-1</obj>
                                <propSet><name>name</name><val>esxi-01.lab</val></propSet>
                                <propSet><name>runtime.powerState</name><val>poweredOn</val></propSet>
                                <propSet><name>summary.hardware.memorySize</name><val>137438953472</val></propSet>
                                <propSet><name>summary.hardware.numCpuCores</name><val>16</val></propSet>
                                <propSet><name>summary.hardware.cpuMhz</name><val>3000</val></propSet>
                                <propSet><name>summary.quickStats.overallMemoryUsage</name><val>32768</val></propSet>
                                <propSet><name>summary.quickStats.overallCpuUsage</name><val>12000</val></propSet>
                                <propSet><name>summary.overallStatus</name><val>green</val></propSet>
                                <propSet><name>parent</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>ResourcePool</type>") {
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <objects>
                                <obj type="ResourcePool">resgroup-1</obj>
                                <propSet><name>name</name><val>Resources</val></propSet>
                                <propSet><name>owner</name><val type="ClusterComputeResource">domain-c1</val></propSet>
                                <propSet><name>summary.config.cpuAllocation.shares.shares</name><val>4000</val></propSet>
                                <propSet><name>summary.config.memoryAllocation.shares.shares</name><val>163840</val></propSet>
                                <propSet><name>summary.quickStats</name><val>
                                    <overallCpuUsage>5000</overallCpuUsage>
                                    <guestMemoryUsage>8192</guestMemoryUsage>
                                    <hostMemoryUsage>10240</hostMemoryUsage>
                                    <balloonedMemory>0</balloonedMemory>
                                    <swappedMemory>0</swappedMemory>
                                </val></propSet>
                            </objects>
                            <objects>
                                <obj type="VirtualApp">resgroup-v1</obj>
                                <propSet><name>name</name><val>MyVApp</val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                if body.contains("<type>VirtualMachine</type>") {
                    return Ok(soap_ok(
                        r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>
                            <token>page-2</token>
                            <objects>
                                <obj type="VirtualMachine">vm-1</obj>
                                <propSet><name>name</name><val>app-prod-01</val></propSet>
                                <propSet><name>config.hardware.numCPU</name><val>4</val></propSet>
                                <propSet><name>config.instanceUuid</name><val>vm-uuid-1</val></propSet>
                                <propSet><name>config.template</name><val>false</val></propSet>
                                <propSet><name>runtime.powerState</name><val>poweredOn</val></propSet>
                                <propSet><name>runtime.maxCpuUsage</name><val>12000</val></propSet>
                                <propSet><name>summary.quickStats.guestMemoryUsage</name><val>4096</val></propSet>
                                <propSet><name>summary.quickStats.overallCpuUsage</name><val>2400</val></propSet>
                                <propSet><name>summary.overallStatus</name><val>green</val></propSet>
                                <propSet><name>summary.config.memorySizeMB</name><val>8192</val></propSet>
                                <propSet><name>summary.runtime.host</name><val type="HostSystem">host-1</val></propSet>
                                <propSet><name>resourcePool</name><val type="ResourcePool">resgroup-1</val></propSet>
                            </objects>
                        </returnval></RetrievePropertiesExResponse>"#,
                    ));
                }
                return Ok(soap_ok(
                    r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval/></RetrievePropertiesExResponse>"#,
                ));
            }

            if body.contains("<QueryPerf ") {
                if body.contains("<counterId>201</counterId>") {
                    return Ok(soap_ok(
                        r#"<QueryPerfResponse xmlns="urn:vim25">
                            <returnval>
                                <entity type="HostSystem">host-1</entity>
                                <sampleInfo><timestamp>2026-04-01T12:00:00Z</timestamp><interval>20</interval></sampleInfo>
                                <sampleInfo><timestamp>2026-04-01T12:00:20Z</timestamp><interval>20</interval></sampleInfo>
                                <value><id><counterId>201</counterId><instance/></id><value>10,20</value></value>
                                <value><id><counterId>202</counterId><instance/></id><value>4,6</value></value>
                            </returnval>
                        </QueryPerfResponse>"#,
                    ));
                }
                return Ok(soap_ok(
                    r#"<QueryPerfResponse xmlns="urn:vim25">
                        <returnval>
                            <entity type="HostSystem">host-1</entity>
                            <sampleInfo><timestamp>2026-04-01T12:00:20Z</timestamp><interval>20</interval></sampleInfo>
                            <value><id><counterId>101</counterId><instance>vmnic0</instance></id><value>128</value></value>
                        </returnval>
                    </QueryPerfResponse>"#,
                ));
            }

            Ok(soap_fault("InvalidRequest", "unexpected mock soap method"))
        }
    }

    fn mock_deps(transport: Arc<dyn VSphereTransport>) -> VMwareCollectorDeps {
        VMwareCollectorDeps {
            resolve: Arc::new(|_, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 20))]) })
            }),
            create_transport: Arc::new(move |_, _, _| Arc::clone(&transport)),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            collect_vsan: false,
            max_payload_bytes: VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
        }
    }

    fn sample_collection_job() -> VMwareCollectionJob {
        VMwareCollectionJob {
            vmware_vcenter_id: "vc-1".to_string(),
            vcenter_name: "Lab vCenter".to_string(),
            vcenter_url: "https://vcsa.lab.internal".to_string(),
            username: "oneuptime@vsphere.local".to_string(),
            password: "super-secret-password-999".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 2,
            settings_version: 7,
        }
    }

    #[tokio::test]
    async fn collects_inventory_builds_otlp_and_reuses_cached_session_with_auto_relogin(
    ) -> TestResult {
        let transport = Arc::new(MockSoapTransport::new());
        let deps = mock_deps(transport.clone());
        let sessions = VSphereSessionCache::new();
        let job = sample_collection_job();

        let report = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
        assert_eq!(report.status, "Succeeded");
        assert_eq!(report.settings_version, 7);
        assert!(report.error_code.is_none());
        let summary = report.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(
            summary.product_name.as_deref(),
            Some("VMware vCenter Server")
        );
        assert_eq!(summary.version.as_deref(), Some("8.0.2"));
        assert_eq!(summary.datacenter_count, 1);
        assert_eq!(summary.cluster_count, 1);
        assert_eq!(summary.host_count, 1);
        assert_eq!(summary.vm_count, 1);
        assert_eq!(summary.powered_on_vm_count, 1);
        assert_eq!(summary.template_count, 1);
        assert_eq!(summary.datastore_count, 1);
        assert_eq!(summary.resource_pool_count, 1);
        assert!(summary.datapoint_count.unwrap_or(0) > 10);
        assert!(report
            .resource_metrics
            .as_ref()
            .is_some_and(|rm| !rm.is_empty()));

        // Verify password never appears in serialized report.
        let serialized = serde_json::to_string(&report).unwrap_or_default();
        assert!(!serialized.contains(&job.password));

        // Second collection reuses the cached session cookie (zero Login calls).
        transport.requests.lock().clear();
        let report2 = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
        assert_eq!(report2.status, "Succeeded");
        let login_calls_2 = transport
            .requests
            .lock()
            .iter()
            .filter(|r| r.body.as_deref().unwrap_or_default().contains("<Login "))
            .count();
        assert_eq!(login_calls_2, 0, "expected cached session cookie reuse");

        // Third collection simulates an expired session -> NotAuthenticated -> transparent 1x re-login.
        transport.requests.lock().clear();
        transport
            .fail_first_cookie_as_expired
            .store(true, Ordering::SeqCst);
        let report3 = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
        assert_eq!(report3.status, "Succeeded");
        let login_calls_3 = transport
            .requests
            .lock()
            .iter()
            .filter(|r| r.body.as_deref().unwrap_or_default().contains("<Login "))
            .count();
        assert_eq!(
            login_calls_3, 1,
            "expected transparent re-login on NotAuthenticated"
        );
        Ok(())
    }

    #[tokio::test]
    async fn connection_test_counts_inventory_excludes_virtual_app_and_logs_out() -> TestResult {
        let transport = Arc::new(MockSoapTransport::new());
        let deps = mock_deps(transport.clone());
        let job = VMwareConnectionTestJob {
            vmware_vcenter_connection_test_id: "test-42".to_string(),
            vcenter_url: "https://vcsa.lab.internal".to_string(),
            username: "oneuptime@vsphere.local".to_string(),
            password: "super-secret-password-999".to_string(),
            trusted_certificate_fingerprint: None,
        };

        let report = VMwareCollector::test_with_deps(&job, &deps).await;
        assert_eq!(report.vmware_vcenter_connection_test_id, "test-42");
        assert_eq!(report.status, "Succeeded");
        let summary = report.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.datacenter_count, 1);
        assert_eq!(summary.cluster_count, 1);
        assert_eq!(summary.host_count, 1);
        assert_eq!(summary.vm_count, 1);
        assert_eq!(summary.powered_on_vm_count, 1);
        assert_eq!(summary.template_count, 1);
        assert_eq!(summary.datastore_count, 1);
        // VirtualApp is excluded from resourcePoolCount.
        assert_eq!(summary.resource_pool_count, 1);

        let requests = transport.requests.lock();
        assert!(requests.iter().any(|r| r
            .body
            .as_deref()
            .unwrap_or_default()
            .contains("<DestroyView")));
        assert!(requests.iter().any(|r| r
            .body
            .as_deref()
            .unwrap_or_default()
            .contains("<Logout ")));
        Ok(())
    }

    #[tokio::test]
    async fn classifies_invalid_address_invalid_login_no_permission_not_vsphere_and_payload_too_large(
    ) {
        let sessions = VSphereSessionCache::new();

        // 1. InvalidAddress (http:// rejected)
        let mut job = sample_collection_job();
        job.vcenter_url = "http://vcsa.lab.internal".to_string();
        let transport = Arc::new(MockSoapTransport::new());
        let deps = mock_deps(transport.clone());
        let report = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
        assert_eq!(report.status, "Failed");
        assert_eq!(
            report.error_code,
            Some(VMwareCollectionErrorCode::InvalidAddress)
        );

        // 2. InvalidLogin (forgets session & never leaks password)
        let job = sample_collection_job();
        let key = session_cache_key(
            &job.vmware_vcenter_id,
            "https://vcsa.lab.internal",
            &job.username,
            &job.password,
            None,
        );
        sessions.set(key.clone(), "stale".to_string());
        transport
            .fail_first_cookie_as_expired
            .store(true, Ordering::SeqCst);
        transport.reject_login.store(true, Ordering::SeqCst);
        let report = VMwareCollector::collect_with_deps(&job, &sessions, &deps).await;
        assert_eq!(
            report.error_code,
            Some(VMwareCollectionErrorCode::InvalidLogin)
        );
        assert!(sessions.get(&key).is_none());
        let serialized = serde_json::to_string(&report).unwrap_or_default();
        assert!(!serialized.contains(&job.password));

        // 3. NoPermission when 0 datacenters visible
        let transport = Arc::new(MockSoapTransport::new());
        transport.empty_datacenters.store(true, Ordering::SeqCst);
        let report =
            VMwareCollector::collect_with_deps(&job, &sessions, &mock_deps(transport)).await;
        assert_eq!(
            report.error_code,
            Some(VMwareCollectionErrorCode::NoPermission)
        );
        assert!(report
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("Propagate to children"));

        // 4. NotVSphere when HTML returned
        let transport = Arc::new(MockSoapTransport::new());
        transport.not_vsphere.store(true, Ordering::SeqCst);
        let report =
            VMwareCollector::collect_with_deps(&job, &sessions, &mock_deps(transport)).await;
        assert_eq!(
            report.error_code,
            Some(VMwareCollectionErrorCode::NotVSphere)
        );

        // 5. PayloadTooLarge when metrics exceed max_payload_bytes
        let transport = Arc::new(MockSoapTransport::new());
        let mut small_deps = mock_deps(transport);
        small_deps.max_payload_bytes = 32;
        let report = VMwareCollector::collect_with_deps(&job, &sessions, &small_deps).await;
        assert_eq!(
            report.error_code,
            Some(VMwareCollectionErrorCode::PayloadTooLarge)
        );
        assert!(report
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("Use the VMware agent"));

        // 6. Zero hosts produces warning instead of failing
        let transport = Arc::new(MockSoapTransport::new());
        transport.no_hosts.store(true, Ordering::SeqCst);
        let report =
            VMwareCollector::collect_with_deps(&job, &sessions, &mock_deps(transport)).await;
        assert_eq!(report.status, "Succeeded");
        assert!(report.summary.as_ref().is_some_and(|s| s
            .warnings
            .iter()
            .any(|w| w.contains("sees datacenters but no hosts"))));
    }

    #[tokio::test]
    async fn real_tls_transport_aborts_untrusted_before_http_and_enforces_pinned_fingerprint(
    ) -> TestResult {
        let http_hits = Arc::new(AtomicUsize::new(0));
        let hits_for_versions = Arc::clone(&http_hits);
        let hits_for_sdk = Arc::clone(&http_hits);
        let app = Router::new()
            .route(
                "/sdk/vimServiceVersions.xml",
                get(move || {
                    let hits = Arc::clone(&hits_for_versions);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [(CONTENT_TYPE, "text/xml")],
                            r#"<namespaces version="1.0"><namespace><name>urn:vim25</name><version>8.0.2.0</version></namespace></namespaces>"#,
                        )
                    }
                }),
            )
            .route(
                "/sdk",
                post(move |body: Bytes| {
                    let hits = Arc::clone(&hits_for_sdk);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let text = String::from_utf8_lossy(&body);
                        if text.contains("<RetrieveServiceContent") {
                            return (
                                StatusCode::OK,
                                [(CONTENT_TYPE, "text/xml")],
                                r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><RetrieveServiceContentResponse xmlns="urn:vim25"><returnval><rootFolder type="Folder">group-d1</rootFolder><propertyCollector type="PropertyCollector">pc</propertyCollector><viewManager type="ViewManager">vm</viewManager><sessionManager type="SessionManager">sm</sessionManager><about><name>VMware vCenter Server</name><version>8.0.2</version></about></returnval></RetrieveServiceContentResponse></soapenv:Body></soapenv:Envelope>"#,
                            )
                                .into_response();
                        }
                        if text.contains("<Login ") {
                            return (
                                StatusCode::OK,
                                [
                                    (CONTENT_TYPE, "text/xml"),
                                    (SET_COOKIE, "vmware_soap_session=\"live-tls\"; Path=/"),
                                ],
                                r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><LoginResponse xmlns="urn:vim25"><returnval><key>k</key></returnval></LoginResponse></soapenv:Body></soapenv:Envelope>"#,
                            )
                                .into_response();
                        }
                        if text.contains("<CreateContainerView") {
                            return (
                                StatusCode::OK,
                                [(CONTENT_TYPE, "text/xml")],
                                r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><CreateContainerViewResponse xmlns="urn:vim25"><returnval type="ContainerView">cv-1</returnval></CreateContainerViewResponse></soapenv:Body></soapenv:Envelope>"#,
                            )
                                .into_response();
                        }
                        if text.contains("<RetrievePropertiesEx") && text.contains("<type>Datacenter</type>") {
                            return (
                                StatusCode::OK,
                                [(CONTENT_TYPE, "text/xml")],
                                r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><RetrievePropertiesExResponse xmlns="urn:vim25"><returnval><objects><obj type="Datacenter">dc-1</obj><propSet><name>name</name><val>TLS-DC</val></propSet></objects></returnval></RetrievePropertiesExResponse></soapenv:Body></soapenv:Envelope>"#,
                            )
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            [(CONTENT_TYPE, "text/xml")],
                            r#"<soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"><soapenv:Body><RetrievePropertiesExResponse xmlns="urn:vim25"><returnval/></RetrievePropertiesExResponse></soapenv:Body></soapenv:Envelope>"#,
                        )
                            .into_response()
                    }
                }),
            );

        // Serve with a self-signed certificate on 127.0.0.1.
        let (cert_der, key_der) = self_signed_localhost_leaf()?;
        let expected_fp = Sha256::digest(&cert_der)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let (addr, _server_guard) = serve_https_router(app.clone(), cert_der, key_der).await?;

        let make_tls_deps = |trusted_cas: TrustedCas| -> VMwareCollectorDeps {
            VMwareCollectorDeps {
                resolve: Arc::new(move |_, _| Box::pin(async move { Ok(vec![addr.ip()]) })),
                create_transport: Arc::new(move |vc_addr, pinned, fp| {
                    Arc::new(VSphereHttpTransport::new(
                        vc_addr.host.clone(),
                        vc_addr.port,
                        pinned,
                        fp,
                        trusted_cas.clone(),
                    ))
                }),
                now: Arc::new(Utc::now),
                scope_version: "10.0.0".to_string(),
                collect_vsan: false,
                max_payload_bytes: VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
                collection_timeout: Some(Duration::from_secs(10)),
                test_timeout: Some(Duration::from_secs(10)),
            }
        };

        // 1. Unpinned self-signed cert MUST fail with UntrustedCertificate BEFORE any HTTP bytes are sent!
        let mut test_job = VMwareConnectionTestJob {
            vmware_vcenter_connection_test_id: "tls-test-1".to_string(),
            vcenter_url: format!("https://vcsa.example.test:{}", addr.port()),
            username: "oneuptime@vsphere.local".to_string(),
            password: "never-sent-on-untrusted-tls".to_string(),
            trusted_certificate_fingerprint: None,
        };
        let untrusted =
            VMwareCollector::test_with_deps(&test_job, &make_tls_deps(TrustedCas::default())).await;
        assert_eq!(untrusted.status, "Failed");
        assert_eq!(
            untrusted.error_code,
            Some(VMwareCollectionErrorCode::UntrustedCertificate)
        );
        let presented = untrusted
            .presented_certificate
            .as_ref()
            .ok_or("expected presentedCertificate")?;
        assert_eq!(presented.fingerprint256, expected_fp);
        assert_eq!(
            http_hits.load(Ordering::SeqCst),
            0,
            "untrusted TLS handshake must abort before sending any HTTP bytes or credentials"
        );

        // 2. Pinning a DIFFERENT fingerprint MUST fail with CertificateChanged — even when the CA IS trusted!
        let ca = TestCa::new()?;
        let (ca_cert_der, ca_key_der) = localhost_leaf(&ca)?;
        let (ca_addr, _ca_server_guard) = serve_https_router(app, ca_cert_der, ca_key_der).await?;
        let (trusted_cas, _) = TrustedCas::from_pem(&pem_of(ca.cert.as_ref()));
        let mut ca_job = VMwareConnectionTestJob {
            vmware_vcenter_connection_test_id: "tls-test-2".to_string(),
            vcenter_url: format!("https://localhost.example.test:{}", ca_addr.port()),
            username: "oneuptime@vsphere.local".to_string(),
            password: "never-sent-on-changed-cert".to_string(),
            trusted_certificate_fingerprint: Some(
                "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF".to_string(),
            ),
        };
        let ca_deps = VMwareCollectorDeps {
            resolve: Arc::new(move |_, _| Box::pin(async move { Ok(vec![ca_addr.ip()]) })),
            create_transport: Arc::new(move |vc_addr, pinned, fp| {
                Arc::new(VSphereHttpTransport::new(
                    vc_addr.host.clone(),
                    vc_addr.port,
                    pinned,
                    fp,
                    trusted_cas.clone(),
                ))
            }),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            collect_vsan: false,
            max_payload_bytes: VMWARE_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
        };
        let changed = VMwareCollector::test_with_deps(&ca_job, &ca_deps).await;
        assert_eq!(changed.status, "Failed");
        assert_eq!(
            changed.error_code,
            Some(VMwareCollectionErrorCode::CertificateChanged)
        );
        assert!(changed.presented_certificate.is_some());
        assert_eq!(
            http_hits.load(Ordering::SeqCst),
            0,
            "changed certificate must abort before sending any HTTP bytes or credentials"
        );

        // 3. Pinning the EXACT presented fingerprint succeeds over real TLS + SOAP!
        test_job.trusted_certificate_fingerprint = Some(expected_fp);
        let pinned_ok =
            VMwareCollector::test_with_deps(&test_job, &make_tls_deps(TrustedCas::default())).await;
        assert_eq!(
            pinned_ok.status, "Succeeded",
            "expected pinned TLS test to succeed: {pinned_ok:?}"
        );
        assert_eq!(
            pinned_ok.summary.as_ref().map(|s| s.datacenter_count),
            Some(1)
        );

        // 4. Reset ca_job pin to exact CA leaf fingerprint and ensure it succeeds too.
        ca_job.trusted_certificate_fingerprint =
            changed.presented_certificate.map(|c| c.fingerprint256);
        let ca_pinned = VMwareCollector::test_with_deps(&ca_job, &ca_deps).await;
        assert_eq!(
            ca_pinned.status, "Succeeded",
            "expected CA pinned test to succeed: {ca_pinned:?}"
        );
        Ok(())
    }

    #[test]
    fn parse_jobs_accepts_both_node_and_rust_ingest_field_names() -> TestResult {
        let node_col = serde_json::json!({
            "vmwareVCenterId": "vc-node",
            "vcenterName": "Prod vCenter",
            "vcenterUrl": "https://vcsa.prod.local",
            "username": "ro@vsphere.local",
            "password": "pw1",
            "trustedCertificateFingerprint": "AA:BB",
            "collectionIntervalInMinutes": 3,
            "settingsVersion": 4
        });
        let parsed = parse_collection_job(&node_col).ok_or("node col")?;
        assert_eq!(parsed.vmware_vcenter_id, "vc-node");
        assert_eq!(parsed.vcenter_name, "Prod vCenter");
        assert_eq!(parsed.username, "ro@vsphere.local");
        assert_eq!(parsed.password, "pw1");
        assert_eq!(parsed.collection_interval_in_minutes, 3);
        assert_eq!(parsed.settings_version, 4);

        let rust_col = serde_json::json!({
            "id": "vc-rust",
            "name": "Staging vCenter",
            "vcenterUrl": "https://vcsa.stg.local",
            "vcenterUsername": "stg@vsphere.local",
            "vcenterPassword": "pw2",
            "settingsVersion": 2
        });
        let parsed = parse_collection_job(&rust_col).ok_or("rust col")?;
        assert_eq!(parsed.vmware_vcenter_id, "vc-rust");
        assert_eq!(parsed.vcenter_name, "Staging vCenter");
        assert_eq!(parsed.username, "stg@vsphere.local");
        assert_eq!(parsed.password, "pw2");
        assert_eq!(parsed.collection_interval_in_minutes, 5);

        let node_test = serde_json::json!({
            "vmwareVCenterConnectionTestId": "t-node",
            "vcenterUrl": "https://vcsa.prod.local",
            "username": "ro@vsphere.local",
            "password": "pw1"
        });
        assert_eq!(
            parse_connection_test_job(&node_test)
                .ok_or("node test")?
                .vmware_vcenter_connection_test_id,
            "t-node"
        );

        let rust_test = serde_json::json!({
            "vmwareConnectionTestId": "t-rust",
            "vcenterUrl": "https://vcsa.prod.local",
            "vcenterUsername": "ro@vsphere.local",
            "vcenterPassword": "pw1"
        });
        assert_eq!(
            parse_connection_test_job(&rust_test)
                .ok_or("rust test")?
                .vmware_vcenter_connection_test_id,
            "t-rust"
        );
        Ok(())
    }

    #[test]
    fn size_and_duration_formatting_match_node() {
        assert_eq!(format_size(48 * 1024 * 1024), "48 MiB");
        assert_eq!(format_size(2_621_440), "2.5 MiB");
        assert_eq!(format_size(300 * 1024), "300 KiB");
        assert_eq!(format_size(100), "1 KiB");

        assert_eq!(format_duration(Duration::from_secs(1)), "1 second");
        assert_eq!(format_duration(Duration::from_secs(45)), "45 seconds");
        assert_eq!(format_duration(Duration::from_secs(60)), "1 minute");
        assert_eq!(format_duration(Duration::from_secs(120)), "2 minutes");
        assert_eq!(get_collection_budget(0), Duration::from_secs(60));
        assert_eq!(get_collection_budget(3), Duration::from_secs(180));
        assert_eq!(get_collection_budget(30), Duration::from_secs(600));
    }
}
