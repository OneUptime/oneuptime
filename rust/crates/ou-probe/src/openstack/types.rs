//! Wire types, constants, auth-URL normalization, check naming, OSProfiler trace signing,
//! capacity/rating helpers, and multipart report splitting for OpenStack probe collection
//! and outside checks (`OpenStackProbeCollection.ts`, `OpenStackCheck.ts`,
//! `OpenStackAuthUrl.ts`, `OpenStackReportParts.ts`, `OpenStackCheckName.ts`,
//! `OpenStackTraceSigning.ts`, `OpenStackCapacity.ts`, `OpenStackCloudKitty.ts`,
//! `OpenStackLinks.ts` at `9d77202ce4e`).

use crate::vmware::address::{is_forbidden_vcenter_ip, normalize_certificate_fingerprint};
use crate::vmware::tls::VMwarePresentedCertificate;
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use chrono::{DateTime, Datelike, TimeZone, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

mod helpers;

pub use helpers::*;

type HmacSha1 = Hmac<Sha1>;

/// Default concurrent cloud collections per probe (`OPENSTACK_PROBE_COLLECTION_CONCURRENCY`).
pub const OPENSTACK_PROBE_COLLECTION_CONCURRENCY: usize = 4;
/// Maximum connection tests claimed in one poll (`OPENSTACK_PROBE_TEST_BATCH_SIZE`).
pub const OPENSTACK_PROBE_TEST_BATCH_SIZE: usize = 5;
/// Maximum concurrent API checks per probe (`OPENSTACK_PROBE_API_CHECK_CONCURRENCY`).
pub const OPENSTACK_PROBE_API_CHECK_CONCURRENCY: usize = 16;
/// Maximum concurrent lifecycle checks per probe (`OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY`).
pub const OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY: usize = 4;

/// Maximum JSON upload payload per collection report part (`48 MiB`).
pub const OPENSTACK_COLLECTION_MAX_PAYLOAD_BYTES: usize = 48 * 1024 * 1024;
/// Soft ceiling for a rolling single-part upload (`OPENSTACK_ROLLING_TARGET_BYTES_PER_COLLECTION`).
pub const OPENSTACK_ROLLING_TARGET_BYTES_PER_COLLECTION: usize = 24 * 1024 * 1024;
/// Maximum number of collections in a rolling refresh cycle (`OPENSTACK_MAX_ROLLING_TURNS`).
pub const OPENSTACK_MAX_ROLLING_TURNS: usize = 30;
/// Estimated JSON bytes per rolling datapoint (`OPENSTACK_ROLLING_BYTES_PER_DATAPOINT`).
pub const OPENSTACK_ROLLING_BYTES_PER_DATAPOINT: usize = 1_100;
/// Instance count above which automatic mode switches to summary mode (`OPENSTACK_SUMMARY_MODE_INSTANCE_LIMIT`).
pub const OPENSTACK_SUMMARY_MODE_INSTANCE_LIMIT: usize = 5_000;

/// Per-connection TCP/TLS handshake timeout (`OPENSTACK_CONNECT_TIMEOUT_IN_MS`).
pub const OPENSTACK_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-HTTP-request timeout (`OPENSTACK_REQUEST_TIMEOUT_IN_MS`).
pub const OPENSTACK_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum response body read for collections (`OPENSTACK_MAX_RESPONSE_BYTES`).
pub const OPENSTACK_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum response body read for API/lifecycle checks (`OPENSTACK_CHECK_MAX_RESPONSE_BYTES`).
pub const OPENSTACK_CHECK_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Default Keystone endpoint interface (`DEFAULT_OPENSTACK_ENDPOINT_INTERFACE`).
pub const DEFAULT_OPENSTACK_ENDPOINT_INTERFACE: &str = "public";
/// Default collection interval in minutes (`DEFAULT_OPENSTACK_COLLECTION_INTERVAL_IN_MINUTES`).
pub const DEFAULT_OPENSTACK_COLLECTION_INTERVAL_IN_MINUTES: u64 = 2;
/// Default API check interval in minutes.
pub const DEFAULT_OPENSTACK_API_CHECK_INTERVAL_IN_MINUTES: u64 = 1;
/// Default lifecycle check interval in minutes.
pub const DEFAULT_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES: u64 = 30;
/// Minimum lifecycle check interval in minutes.
pub const MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES: u64 = 15;
/// Default lifecycle volume size in GiB.
pub const DEFAULT_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB: u64 = 1;

/// Scale & pacing limits (`OpenStackScale.ts`).
pub const OPENSTACK_PER_PART_READS_PER_COLLECTION: usize = 2_000;
pub const OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION: usize = 250;
pub const OPENSTACK_CANDIDATE_READS_PER_COLLECTION: usize = 4;
pub const OPENSTACK_CANDIDATE_RESULT_LIMIT: usize = 1_000;
pub const OPENSTACK_INSTANCE_ACTION_READS_PER_COLLECTION: usize = 25;
pub const OPENSTACK_INSTANCE_ACTION_READS_LEFT_FOR_LATER: usize = 500;
pub const OPENSTACK_DHCP_AGENT_READS_PER_ROUND: usize = 20;
pub const OPENSTACK_DHCP_AGENT_ROUND_EVERY_MINUTES: u64 = 10;

/// CloudKitty constants (`OpenStackCloudKitty.ts`).
pub const OPENSTACK_CLOUDKITTY_READ_EVERY_MINUTES: u64 = 60;
pub const OPENSTACK_CLOUDKITTY_PAGE_SIZE: usize = 1_000;
pub const OPENSTACK_CLOUDKITTY_MOST_PAGES: usize = 20;

/// Probe action notification message-ID prefix (`OPENSTACK_PROBE_ACTION_MESSAGE_PREFIX`).
pub const OPENSTACK_PROBE_ACTION_MESSAGE_PREFIX: &str = "os-instance-actions/";

/// OSProfiler signed trace headers (`OpenStackTraceSigning.ts`).
pub const OSPROFILER_TRACE_INFO_HEADER: &str = "X-Trace-Info";
pub const OSPROFILER_TRACE_HMAC_HEADER: &str = "X-Trace-HMAC";

/// Lifecycle check resource name prefix (`OPENSTACK_CHECK_NAME_PREFIX`).
pub const OPENSTACK_CHECK_NAME_PREFIX: &str = "oneuptime-check-";
/// Length of check key (12 lowercase hex chars).
pub const OPENSTACK_CHECK_KEY_LENGTH: usize = 12;

/// Maximum summary warnings reported (`MAX_SUMMARY_WARNINGS`).
pub const MAX_SUMMARY_WARNINGS: usize = 20;

/// Error codes stored on `OpenStackCloud` / `OpenStackCloudConnectionTest` / `OpenStackApiCheckResult`
/// (`OpenStackCollectionErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OpenStackCollectionErrorCode {
    InvalidAddress,
    AddressNotFound,
    AddressNotAllowed,
    InsecureEndpoint,
    ConnectionRefused,
    ConnectionTimedOut,
    ConnectionFailed,
    UntrustedCertificate,
    CertificateChanged,
    TlsFailed,
    NotKeystone,
    InvalidCredential,
    WrongProjectScope,
    NoCatalog,
    RegionNotFound,
    NoPermission,
    KeystoneFailing,
    ServiceOverloaded,
    TimedOut,
    PayloadTooLarge,
    ApiError,
    ProbeNotAllowed,
    ProbeNotAvailable,
    Internal,
}

/// All 17 OpenStack service types supported by the probe (`OpenStackServiceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum OpenStackServiceType {
    #[serde(rename = "identity")]
    Identity,
    #[serde(rename = "compute")]
    Compute,
    #[serde(rename = "placement")]
    Placement,
    #[serde(rename = "network")]
    Network,
    #[serde(rename = "volume")]
    Volume,
    #[serde(rename = "image")]
    Image,
    #[serde(rename = "orchestration")]
    Orchestration,
    #[serde(rename = "container-infra")]
    ContainerInfra,
    #[serde(rename = "rating")]
    Rating,
    #[serde(rename = "baremetal")]
    BareMetal,
    #[serde(rename = "sharev2")]
    SharedFileSystems,
    #[serde(rename = "load-balancer")]
    LoadBalancer,
    #[serde(rename = "database")]
    Database,
    #[serde(rename = "key-manager")]
    KeyManager,
    #[serde(rename = "object-store")]
    ObjectStore,
    #[serde(rename = "gnocchi")]
    Metric,
    #[serde(rename = "dns")]
    Dns,
}

impl OpenStackServiceType {
    /// Wire string matching Node's `OpenStackServiceType` enum values.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Compute => "compute",
            Self::Placement => "placement",
            Self::Network => "network",
            Self::Volume => "volume",
            Self::Image => "image",
            Self::Orchestration => "orchestration",
            Self::ContainerInfra => "container-infra",
            Self::Rating => "rating",
            Self::BareMetal => "baremetal",
            Self::SharedFileSystems => "sharev2",
            Self::LoadBalancer => "load-balancer",
            Self::Database => "database",
            Self::KeyManager => "key-manager",
            Self::ObjectStore => "object-store",
            Self::Metric => "gnocchi",
            Self::Dns => "dns",
        }
    }

    /// Human-readable title (`OPENSTACK_SERVICE_TITLES`).
    pub fn title(self) -> &'static str {
        match self {
            Self::Identity => "Identity (Keystone)",
            Self::Compute => "Compute (Nova)",
            Self::Placement => "Placement",
            Self::Network => "Networking (Neutron)",
            Self::Volume => "Block Storage (Cinder)",
            Self::Image => "Images (Glance)",
            Self::Orchestration => "Orchestration (Heat)",
            Self::ContainerInfra => "Kubernetes Clusters (Magnum)",
            Self::Rating => "Rating (CloudKitty)",
            Self::BareMetal => "Bare Metal (Ironic)",
            Self::SharedFileSystems => "Shared File Systems (Manila)",
            Self::LoadBalancer => "Load Balancers (Octavia)",
            Self::Database => "Databases (Trove)",
            Self::KeyManager => "Key Manager (Barbican)",
            Self::ObjectStore => "Object Storage (Swift)",
            Self::Metric => "Metrics (Gnocchi)",
            Self::Dns => "DNS (Designate)",
        }
    }

    /// OTLP metric prefix (`SERVICE_PREFIXES` in `OpenStackOtlpBuilder.ts`).
    pub fn metric_prefix(self) -> &'static str {
        match self {
            Self::Identity => "openstack_identity",
            Self::Compute => "openstack_nova",
            Self::Placement => "openstack_placement",
            Self::Network => "openstack_neutron",
            Self::Volume => "openstack_cinder",
            Self::Image => "openstack_glance",
            Self::Orchestration => "openstack_heat",
            Self::ContainerInfra => "openstack_container_infra",
            Self::Rating => "openstack_cloudkitty",
            Self::BareMetal => "openstack_ironic",
            Self::SharedFileSystems => "openstack_sharev2",
            Self::LoadBalancer => "openstack_loadbalancer",
            Self::Database => "openstack_trove",
            Self::KeyManager => "openstack_barbican",
            Self::ObjectStore => "openstack_object_store",
            Self::Metric => "openstack_gnocchi",
            Self::Dns => "openstack_designate",
        }
    }

    /// Whether a cloud may omit this service from its catalog (`isOpenStackOptionalService`).
    pub fn is_optional(self) -> bool {
        !matches!(
            self,
            Self::Identity
                | Self::Compute
                | Self::Placement
                | Self::Network
                | Self::Volume
                | Self::Image
        )
    }

    /// Whether this service runs on the slower cadence (`SLOW_SERVICES` in `OpenStackCollector.ts`).
    pub fn is_slow(self) -> bool {
        matches!(self, Self::Identity | Self::Image) || self.is_optional()
    }
}

/// Collection order matching `SERVICES_IN_ORDER` in `OpenStackCollector.ts`.
pub const SERVICES_IN_ORDER: [OpenStackServiceType; 17] = [
    OpenStackServiceType::Identity,
    OpenStackServiceType::Compute,
    OpenStackServiceType::Placement,
    OpenStackServiceType::Network,
    OpenStackServiceType::Volume,
    OpenStackServiceType::Image,
    OpenStackServiceType::BareMetal,
    OpenStackServiceType::Orchestration,
    OpenStackServiceType::ContainerInfra,
    OpenStackServiceType::SharedFileSystems,
    OpenStackServiceType::LoadBalancer,
    OpenStackServiceType::Database,
    OpenStackServiceType::KeyManager,
    OpenStackServiceType::ObjectStore,
    OpenStackServiceType::Metric,
    OpenStackServiceType::Dns,
    OpenStackServiceType::Rating,
];

/// Peer TLS certificate presented by an OpenStack API (`OpenStackPresentedCertificate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackPresentedCertificate {
    pub fingerprint256: String,
    pub subject: String,
    pub issuer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_alt_name: Option<String>,
    pub is_self_signed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl OpenStackPresentedCertificate {
    pub fn from_vmware(cert: VMwarePresentedCertificate, host: String, port: u16) -> Self {
        Self {
            fingerprint256: cert.fingerprint256,
            subject: cert.subject,
            issuer: cert.issuer,
            valid_from: cert.valid_from,
            valid_to: cert.valid_to,
            subject_alt_name: cert.subject_alt_name,
            is_self_signed: cert.is_self_signed,
            verification_error: cert.verification_error,
            host: Some(host),
            port: Some(port),
        }
    }
}

/// Keystone credential handed to the probe in memory only (`OpenStackCredential`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum OpenStackCredential {
    #[serde(rename = "applicationCredential")]
    ApplicationCredential { id: String, secret: String },
    #[serde(rename = "password", rename_all = "camelCase")]
    Password {
        username: String,
        password: String,
        user_domain_name: String,
        project_name: String,
        project_domain_name: String,
    },
}

impl OpenStackCredential {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ApplicationCredential { .. } => "applicationCredential",
            Self::Password { .. } => "password",
        }
    }

    /// Parses either Node's nested `credential` object or `ou-ingest`'s flat legacy columns.
    pub fn from_job_json(raw: &Value) -> Option<Self> {
        if let Some(cred) = raw.get("credential").and_then(Value::as_object) {
            let kind = cred.get("kind").and_then(Value::as_str)?;
            return match kind {
                "applicationCredential" => {
                    let id = cred.get("id").and_then(Value::as_str)?.trim().to_string();
                    let secret = cred.get("secret").and_then(Value::as_str)?.to_string();
                    if id.is_empty() || secret.is_empty() {
                        None
                    } else {
                        Some(Self::ApplicationCredential { id, secret })
                    }
                }
                "password" => {
                    let username = cred
                        .get("username")
                        .and_then(Value::as_str)?
                        .trim()
                        .to_string();
                    let password = cred.get("password").and_then(Value::as_str)?.to_string();
                    let user_domain_name = cred
                        .get("userDomainName")
                        .and_then(Value::as_str)
                        .unwrap_or("Default")
                        .trim()
                        .to_string();
                    let project_name = cred
                        .get("projectName")
                        .and_then(Value::as_str)?
                        .trim()
                        .to_string();
                    let project_domain_name = cred
                        .get("projectDomainName")
                        .and_then(Value::as_str)
                        .unwrap_or("Default")
                        .trim()
                        .to_string();
                    if username.is_empty() || password.is_empty() || project_name.is_empty() {
                        None
                    } else {
                        Some(Self::Password {
                            username,
                            password,
                            user_domain_name,
                            project_name,
                            project_domain_name,
                        })
                    }
                }
                _ => None,
            };
        }

        // Flat legacy columns fallback (from `ou-ingest`).
        let kind = raw
            .get("credentialKind")
            .and_then(Value::as_str)
            .unwrap_or("applicationCredential");
        let secret = raw
            .get("credentialSecret")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if secret.is_empty() {
            return None;
        }
        match kind {
            "applicationCredential" => {
                let id = raw
                    .get("applicationCredentialId")
                    .and_then(Value::as_str)?
                    .trim()
                    .to_string();
                (!id.is_empty()).then_some(Self::ApplicationCredential { id, secret })
            }
            "password" => {
                let username = raw
                    .get("keystoneUsername")
                    .and_then(Value::as_str)?
                    .trim()
                    .to_string();
                let project_name = raw
                    .get("projectName")
                    .or_else(|| raw.get("credentialProjectName"))
                    .or_else(|| raw.get("lifecycleProjectName"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if username.is_empty() || project_name.is_empty() {
                    return None;
                }
                let user_domain_name = raw
                    .get("userDomainName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Default")
                    .trim()
                    .to_string();
                let project_domain_name = raw
                    .get("projectDomainName")
                    .or_else(|| raw.get("credentialProjectDomainName"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Default")
                    .trim()
                    .to_string();
                Some(Self::Password {
                    username,
                    password: secret,
                    user_domain_name,
                    project_name,
                    project_domain_name,
                })
            }
            _ => None,
        }
    }
}

impl fmt::Debug for OpenStackCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApplicationCredential { id, .. } => f
                .debug_struct("ApplicationCredential")
                .field("id", id)
                .field("secret", &"[REDACTED]")
                .finish(),
            Self::Password {
                username,
                user_domain_name,
                project_name,
                project_domain_name,
                ..
            } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .field("user_domain_name", user_domain_name)
                .field("project_name", project_name)
                .field("project_domain_name", project_domain_name)
                .finish(),
        }
    }
}

/// Optional per-cloud collection knobs (`OpenStackCollectionOptions`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCollectionOptions {
    #[serde(default)]
    pub collect_ports: bool,
    #[serde(default)]
    pub port_network_ids: Vec<String>,
    #[serde(default)]
    pub port_project_ids: Vec<String>,
    #[serde(default)]
    pub collect_project_limits: bool,
    #[serde(default)]
    pub swift_recon_addresses: Vec<String>,
    #[serde(default)]
    pub instance_series_mode: Option<String>,
    #[serde(default)]
    pub kept_project_ids: Vec<String>,
}

/// Collection job handed out by `POST /probe/openstack/work` (`OpenStackCollectionJob`).
#[derive(Debug, Clone)]
pub struct OpenStackCollectionJob {
    pub open_stack_cloud_id: String,
    pub cloud_name: String,
    pub auth_url: String,
    pub credential: OpenStackCredential,
    pub regions: Vec<String>,
    pub endpoint_interface: String,
    pub trusted_certificate_fingerprints: Vec<String>,
    pub collection_interval_in_minutes: u64,
    pub settings_version: i64,
    pub options: OpenStackCollectionOptions,
}

impl OpenStackCollectionJob {
    pub fn from_json(raw: &Value) -> Result<Self, String> {
        let open_stack_cloud_id = read_string_id(raw, &["openStackCloudId", "id"])
            .ok_or_else(|| "missing openStackCloudId".to_string())?;
        let cloud_name = raw
            .get("cloudName")
            .or_else(|| raw.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let auth_url = raw
            .get("authUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let credential = OpenStackCredential::from_job_json(raw)
            .ok_or_else(|| "missing or incomplete OpenStack credential".to_string())?;
        let regions =
            read_string_array(raw.get("regions").or_else(|| raw.get("collectionRegions")));
        let endpoint_interface =
            normalize_endpoint_interface(raw.get("endpointInterface").and_then(Value::as_str));
        let trusted_certificate_fingerprints =
            read_fingerprints(raw.get("trustedCertificateFingerprints"));
        let collection_interval_in_minutes = raw
            .get("collectionIntervalInMinutes")
            .and_then(Value::as_u64)
            .filter(|v| *v >= 1)
            .unwrap_or(DEFAULT_OPENSTACK_COLLECTION_INTERVAL_IN_MINUTES);
        let settings_version = raw
            .get("settingsVersion")
            .or_else(|| raw.get("collectionSettingsVersion"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let options = raw
            .get("options")
            .or_else(|| raw.get("collectionOptions"))
            .and_then(|v| serde_json::from_value::<OpenStackCollectionOptions>(v.clone()).ok())
            .unwrap_or_default();

        Ok(Self {
            open_stack_cloud_id,
            cloud_name,
            auth_url,
            credential,
            regions,
            endpoint_interface,
            trusted_certificate_fingerprints,
            collection_interval_in_minutes,
            settings_version,
            options,
        })
    }
}

/// Connection test job handed out by `POST /probe/openstack/work` (`OpenStackConnectionTestJob`).
#[derive(Debug, Clone)]
pub struct OpenStackConnectionTestJob {
    pub open_stack_cloud_connection_test_id: String,
    pub auth_url: String,
    pub credential: OpenStackCredential,
    pub regions: Vec<String>,
    pub endpoint_interface: String,
    pub trusted_certificate_fingerprints: Vec<String>,
}

impl OpenStackConnectionTestJob {
    pub fn from_json(raw: &Value) -> Result<Self, String> {
        let open_stack_cloud_connection_test_id = read_string_id(
            raw,
            &[
                "openStackCloudConnectionTestId",
                "openStackConnectionTestId",
                "id",
            ],
        )
        .ok_or_else(|| "missing openStackCloudConnectionTestId".to_string())?;
        let auth_url = raw
            .get("authUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let credential = OpenStackCredential::from_job_json(raw)
            .ok_or_else(|| "missing or incomplete OpenStack credential".to_string())?;
        let regions =
            read_string_array(raw.get("regions").or_else(|| raw.get("collectionRegions")));
        let endpoint_interface =
            normalize_endpoint_interface(raw.get("endpointInterface").and_then(Value::as_str));
        let trusted_certificate_fingerprints =
            read_fingerprints(raw.get("trustedCertificateFingerprints"));

        Ok(Self {
            open_stack_cloud_connection_test_id,
            auth_url,
            credential,
            regions,
            endpoint_interface,
            trusted_certificate_fingerprints,
        })
    }
}

/// API check job handed out by `POST /probe/openstack/checks/work` (`OpenStackApiCheckJob`).
#[derive(Debug, Clone)]
pub struct OpenStackApiCheckJob {
    pub open_stack_cloud_check_id: String,
    pub open_stack_cloud_id: String,
    pub cloud_name: String,
    pub auth_url: String,
    pub regions: Vec<String>,
    pub endpoint_interface: String,
    pub trusted_certificate_fingerprints: Vec<String>,
    pub settings_version: i64,
    pub credential: OpenStackCredential,
    pub interval_in_minutes: u64,
}

impl OpenStackApiCheckJob {
    pub fn from_json(raw: &Value) -> Result<Self, String> {
        let open_stack_cloud_check_id = read_string_id(raw, &["openStackCloudCheckId", "id"])
            .ok_or_else(|| "missing openStackCloudCheckId".to_string())?;
        let open_stack_cloud_id = read_string_id(raw, &["openStackCloudId"])
            .unwrap_or_else(|| open_stack_cloud_check_id.clone());
        let cloud_name = raw
            .get("cloudName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let auth_url = raw
            .get("authUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let credential = OpenStackCredential::from_job_json(raw)
            .ok_or_else(|| "missing or incomplete OpenStack credential".to_string())?;
        let regions = read_string_array(raw.get("regions"));
        let endpoint_interface =
            normalize_endpoint_interface(raw.get("endpointInterface").and_then(Value::as_str));
        let trusted_certificate_fingerprints =
            read_fingerprints(raw.get("trustedCertificateFingerprints"));
        let settings_version = raw
            .get("settingsVersion")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let interval_in_minutes = raw
            .get("intervalInMinutes")
            .or_else(|| raw.get("apiCheckIntervalInMinutes"))
            .and_then(Value::as_u64)
            .filter(|v| *v >= 1)
            .unwrap_or(DEFAULT_OPENSTACK_API_CHECK_INTERVAL_IN_MINUTES);

        Ok(Self {
            open_stack_cloud_check_id,
            open_stack_cloud_id,
            cloud_name,
            auth_url,
            regions,
            endpoint_interface,
            trusted_certificate_fingerprints,
            settings_version,
            credential,
            interval_in_minutes,
        })
    }
}

/// Optional lifecycle check knobs (`OpenStackLifecycleCheckOptions`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackLifecycleCheckOptions {
    #[serde(default)]
    pub flavor: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub network: Option<String>,
    #[serde(default)]
    pub is_floating_ip_enabled: bool,
    #[serde(default)]
    pub floating_ip_network: Option<String>,
    #[serde(default)]
    pub is_volume_enabled: bool,
    #[serde(default)]
    pub volume_size_in_gib: Option<u64>,
    #[serde(default)]
    pub volume_type: Option<String>,
}

/// Lifecycle check job handed out by `POST /probe/openstack/checks/work` (`OpenStackLifecycleCheckJob`).
#[derive(Clone)]
pub struct OpenStackLifecycleCheckJob {
    pub open_stack_cloud_check_id: String,
    pub open_stack_cloud_id: String,
    pub cloud_name: String,
    pub auth_url: String,
    pub regions: Vec<String>,
    pub endpoint_interface: String,
    pub trusted_certificate_fingerprints: Vec<String>,
    pub settings_version: i64,
    pub credential: OpenStackCredential,
    pub interval_in_minutes: u64,
    pub check_key: String,
    pub expected_project_name: String,
    pub pinned_project_id: Option<String>,
    pub options: OpenStackLifecycleCheckOptions,
    pub os_profiler_key: Option<String>,
    pub is_sweep_only: bool,
}

impl fmt::Debug for OpenStackLifecycleCheckJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackLifecycleCheckJob")
            .field("open_stack_cloud_check_id", &self.open_stack_cloud_check_id)
            .field("open_stack_cloud_id", &self.open_stack_cloud_id)
            .field("cloud_name", &self.cloud_name)
            .field("auth_url", &self.auth_url)
            .field("regions", &self.regions)
            .field("endpoint_interface", &self.endpoint_interface)
            .field("settings_version", &self.settings_version)
            .field("credential", &self.credential)
            .field("interval_in_minutes", &self.interval_in_minutes)
            .field("check_key", &self.check_key)
            .field("expected_project_name", &self.expected_project_name)
            .field("pinned_project_id", &self.pinned_project_id)
            .field("options", &self.options)
            .field(
                "os_profiler_key",
                &self.os_profiler_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("is_sweep_only", &self.is_sweep_only)
            .finish()
    }
}

impl OpenStackLifecycleCheckJob {
    pub fn from_json(raw: &Value) -> Result<Self, String> {
        let open_stack_cloud_check_id = read_string_id(raw, &["openStackCloudCheckId", "id"])
            .ok_or_else(|| "missing openStackCloudCheckId".to_string())?;
        let open_stack_cloud_id = read_string_id(raw, &["openStackCloudId"])
            .unwrap_or_else(|| open_stack_cloud_check_id.clone());
        let cloud_name = raw
            .get("cloudName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let auth_url = raw
            .get("authUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let credential = OpenStackCredential::from_job_json(raw)
            .ok_or_else(|| "missing or incomplete OpenStack credential".to_string())?;
        let regions = read_string_array(raw.get("regions"));
        let endpoint_interface =
            normalize_endpoint_interface(raw.get("endpointInterface").and_then(Value::as_str));
        let trusted_certificate_fingerprints =
            read_fingerprints(raw.get("trustedCertificateFingerprints"));
        let settings_version = raw
            .get("settingsVersion")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let interval_in_minutes = raw
            .get("intervalInMinutes")
            .or_else(|| raw.get("lifecycleCheckIntervalInMinutes"))
            .and_then(Value::as_u64)
            .filter(|v| *v >= 1)
            .unwrap_or(DEFAULT_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES);
        let check_key = raw
            .get("checkKey")
            .and_then(Value::as_str)
            .filter(|s| is_openstack_check_key(s))
            .map(ToString::to_string)
            .unwrap_or_else(|| get_openstack_check_key(&open_stack_cloud_check_id));
        let expected_project_name = raw
            .get("expectedProjectName")
            .or_else(|| raw.get("lifecycleProjectName"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let pinned_project_id = raw
            .get("pinnedProjectId")
            .or_else(|| raw.get("pinnedLifecycleProjectId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let options = raw
            .get("options")
            .or_else(|| raw.get("lifecycleCheckOptions"))
            .and_then(|v| serde_json::from_value::<OpenStackLifecycleCheckOptions>(v.clone()).ok())
            .unwrap_or_default();
        let os_profiler_key = raw
            .get("osProfilerKey")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_sweep_only = raw
            .get("isSweepOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        Ok(Self {
            open_stack_cloud_check_id,
            open_stack_cloud_id,
            cloud_name,
            auth_url,
            regions,
            endpoint_interface,
            trusted_certificate_fingerprints,
            settings_version,
            credential,
            interval_in_minutes,
            check_key,
            expected_project_name,
            pinned_project_id,
            options,
            os_profiler_key,
            is_sweep_only,
        })
    }
}

// =========================================================================
// Report wire types (`OpenStackProbeCollection.ts` & `OpenStackCheck.ts`)
// =========================================================================

/// Outcome of collecting one OpenStack service in one region (`OpenStackServiceOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenStackServiceOutcome {
    Succeeded,
    Partial,
    Refused,
    Failed,
    BackingOff,
    NotDeployed,
    NotDue,
}

impl OpenStackServiceOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "Succeeded",
            Self::Partial => "Partial",
            Self::Refused => "Refused",
            Self::Failed => "Failed",
            Self::BackingOff => "BackingOff",
            Self::NotDeployed => "NotDeployed",
            Self::NotDue => "NotDue",
        }
    }
}

/// Whether Nova servers were read whole or via `changes-since` (`OpenStackInstanceReadMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenStackInstanceReadMode {
    Full,
    Incremental,
}

impl OpenStackInstanceReadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Incremental => "Incremental",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackServiceSummary {
    pub service: OpenStackServiceType,
    pub region_name: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<OpenStackCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing_off_until: Option<String>,
    pub duration_in_ms: u64,
    pub request_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_answer_in_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_for_in_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCollectionSummary {
    pub credential_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub role_names: Vec<String>,
    pub compute_microversions: BTreeMap<String, String>,
    pub instance_read_modes: BTreeMap<String, String>,
    pub region_names: Vec<String>,
    pub services: Vec<OpenStackServiceSummary>,
    pub hypervisor_count: usize,
    pub instance_count: usize,
    pub network_count: usize,
    pub volume_count: usize,
    pub project_count: usize,
    pub resource_count: usize,
    pub datapoint_count: usize,
    pub request_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_summary_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_cycle_in_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_cycle_ends_at: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCollectionReport {
    pub open_stack_cloud_id: String,
    pub settings_version: i64,
    pub collected_at: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<OpenStackCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<OpenStackPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<OpenStackCollectionSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_metrics: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_logs: Option<Vec<Value>>,
    pub duration_in_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackAccessRead {
    pub region_name: String,
    pub service: OpenStackServiceType,
    pub read: String,
    pub access: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goes_without: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackConnectionTestSummary {
    pub credential_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub role_names: Vec<String>,
    pub has_access_rules: bool,
    pub is_unrestricted: bool,
    pub can_probably_write: bool,
    pub regions_in_catalog: Vec<String>,
    pub services_by_region: BTreeMap<String, Vec<OpenStackServiceType>>,
    pub access_level: String,
    pub reads: Vec<OpenStackAccessRead>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackConnectionTestReport {
    pub open_stack_cloud_connection_test_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<OpenStackCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<OpenStackPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<OpenStackConnectionTestSummary>,
    pub duration_in_ms: u64,
}

// =========================================================================
// Check report wire types (`OpenStackCheck.ts`)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackApiTokenResult {
    pub status: String,
    pub duration_in_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<OpenStackCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackApiServiceResult {
    pub region_name: String,
    pub service_type: String,
    pub service_name: String,
    pub read: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub duration_in_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCertificateResult {
    pub host: String,
    pub port: u16,
    pub valid_to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint256: Option<String>,
    pub region_names: Vec<String>,
    pub service_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackApiCheckResult {
    pub started_at: String,
    pub duration_in_ms: u64,
    pub region_names: Vec<String>,
    pub token: OpenStackApiTokenResult,
    pub services: Vec<OpenStackApiServiceResult>,
    pub certificates: Vec<OpenStackCertificateResult>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCheckFault {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u16>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackLifecycleStepResult {
    pub step: String,
    pub status: String,
    pub duration_in_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<OpenStackCheckFault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCheckRemovedResource {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub age_in_minutes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackLifecycleJanitorResult {
    pub removed: Vec<OpenStackCheckRemovedResource>,
    pub remaining_count: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackLifecycleRun {
    pub run_id: String,
    pub region_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<OpenStackCheckFault>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub steps: Vec<OpenStackLifecycleStepResult>,
    pub phases: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub janitor: Option<OpenStackLifecycleJanitorResult>,
    pub leftover_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    pub request_count: usize,
    pub write_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackCheckReport {
    pub open_stack_cloud_check_id: String,
    pub settings_version: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<OpenStackApiCheckResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Vec<OpenStackLifecycleRun>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auth_url_normalizes_and_refuses_http_and_loopback() {
        let ok = normalize_openstack_auth_url("https://keystone.example.com:5000/v3/");
        assert!(ok.is_ok());
        if let Ok(addr) = ok {
            assert_eq!(addr.url, "https://keystone.example.com:5000");
            assert_eq!(addr.host, "keystone.example.com");
            assert_eq!(addr.port, 5000);
        }

        let prefixed = normalize_openstack_auth_url("https://cloud.example.com/identity/v3");
        assert!(prefixed.is_ok());
        if let Ok(addr) = prefixed {
            assert_eq!(addr.url, "https://cloud.example.com/identity");
            assert_eq!(addr.path_prefix, "/identity");
        }

        assert!(normalize_openstack_auth_url("http://keystone.example.com:5000").is_err());
        assert!(normalize_openstack_auth_url("https://127.0.0.1:5000").is_err());
        assert!(normalize_openstack_auth_url("https://169.254.169.254/v3").is_err());
        assert!(normalize_openstack_auth_url("https://user:pass@keystone.example.com").is_err());

        let refusal = get_catalog_url_refusal("http://nova.internal:8774/v2.1");
        assert_eq!(refusal.as_ref().map(|r| r.code), Some("insecure"));
        assert!(get_catalog_url_refusal("https://nova.internal:8774/v2.1").is_none());
    }

    #[test]
    fn check_name_round_trips_and_rejects_strangers() {
        let key = get_openstack_check_key("check-uuid-1");
        assert_eq!(key.len(), 12);
        let run_id = build_openstack_check_run_id(1_730_723_637_000, "a1b2c3");
        let name = build_openstack_check_name(&key, &run_id, "server");
        assert!(name.is_ok());
        if let Ok(n) = name {
            let parsed = parse_openstack_check_name(&n);
            assert!(parsed.is_some());
            if let Some(p) = parsed {
                assert_eq!(p.check_key, key);
                assert_eq!(p.run_id, run_id);
                assert_eq!(p.part, "server");
            }
            assert!(parse_openstack_check_name(&format!("{n}-old")).is_none());
        }
        assert!(parse_openstack_check_name("oneuptime-check-web").is_none());
        assert!(parse_openstack_check_name(
            "oneuptime-check-0123456789ab-20261301000000-abcdef-server"
        )
        .is_none());
    }

    #[test]
    fn trace_signing_produces_valid_hmac_and_base64url() {
        let headers =
            get_openstack_trace_headers("secret-key", "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee");
        assert!(headers.contains_key(OSPROFILER_TRACE_INFO_HEADER));
        assert_eq!(
            headers.get(OSPROFILER_TRACE_HMAC_HEADER).map(String::len),
            Some(40)
        );
        assert_eq!(
            read_openstack_trace_id("4e3e0ec6-2938-40b1-8504-09eb1d4b0dee").as_deref(),
            Some("4e3e0ec6293840b1850409eb1d4b0dee")
        );
    }

    #[test]
    fn report_splitter_splits_large_metrics_and_keeps_summary_on_part_zero_only() {
        let dp = |i: usize| -> Value {
            json!({
                "attributes": [{"key": "id", "value": {"stringValue": format!("srv-{i:04}")}}],
                "timeUnixNano": "1730723637000000000",
                "asDouble": 0.0
            })
        };
        let resource = json!({
            "resource": {"attributes": []},
            "scopeMetrics": [{
                "scope": {"name": "oneuptime-probe-openstack", "version": "1.0.0"},
                "metrics": [{
                    "name": "openstack_nova_server_status",
                    "description": "server_status",
                    "gauge": {"dataPoints": (0..40).map(dp).collect::<Vec<_>>()}
                }]
            }]
        });
        let report = OpenStackCollectionReport {
            open_stack_cloud_id: "cloud-1".to_string(),
            settings_version: 3,
            collected_at: "2026-01-01T00:00:00.000Z".to_string(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(OpenStackCollectionSummary {
                credential_kind: "applicationCredential".to_string(),
                project_name: Some("ops".to_string()),
                role_names: vec!["reader".to_string()],
                compute_microversions: BTreeMap::new(),
                instance_read_modes: BTreeMap::new(),
                region_names: vec!["RegionOne".to_string()],
                services: Vec::new(),
                hypervisor_count: 1,
                instance_count: 40,
                network_count: 0,
                volume_count: 0,
                project_count: 1,
                resource_count: 1,
                datapoint_count: 40,
                request_count: 5,
                is_summary_mode: None,
                refresh_cycle_in_minutes: None,
                first_cycle_ends_at: None,
                warnings: Vec::new(),
            }),
            resource_metrics: Some(vec![resource]),
            resource_logs: Some(vec![json!({"resource": {"attributes": []}})]),
            duration_in_ms: 120,
        };
        let parts = split_openstack_collection_report(report, 2048);
        assert!(
            parts.len() >= 2,
            "expected split into >=2 parts, got {}",
            parts.len()
        );
        assert!(parts[0].summary.is_some());
        assert!(parts[0].resource_logs.is_some());
        for later in &parts[1..] {
            assert!(later.summary.is_none());
            assert!(later.resource_logs.is_none());
            assert!(later
                .resource_metrics
                .as_ref()
                .is_some_and(|m| !m.is_empty()));
        }
    }

    #[test]
    fn credential_debug_never_leaks_secret_or_password() {
        let app = OpenStackCredential::ApplicationCredential {
            id: "cred-1".to_string(),
            secret: "super-secret-value".to_string(),
        };
        let pwd = OpenStackCredential::Password {
            username: "alice".to_string(),
            password: "my-secret-password".to_string(),
            user_domain_name: "Default".to_string(),
            project_name: "demo".to_string(),
            project_domain_name: "Default".to_string(),
        };
        assert!(!format!("{app:?}").contains("super-secret-value"));
        assert!(!format!("{pwd:?}").contains("my-secret-password"));
    }
}
