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

// =========================================================================
// Auth URL & Catalog URL validation (`OpenStackAuthUrl.ts`)
// =========================================================================

/// Normalized Keystone base URL (`OpenStackAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackAddress {
    /// Canonical HTTPS URL without trailing slash or `/v3`.
    pub url: String,
    /// Lowercase hostname (unbracketed IPv6).
    pub host: String,
    pub port: u16,
    /// Leading path prefix before `/v3` (e.g. `"/identity"` or `""`).
    pub path_prefix: String,
}

/// Refusal reason returned by `get_catalog_url_refusal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogUrlRefusal {
    pub code: &'static str,
    pub message: String,
}

/// Checks whether a host literal is loopback, link-local, metadata, or reserved
/// (`VMwareVCenterAddress.isForbiddenHost`).
pub fn is_forbidden_host_literal(host: &str) -> bool {
    let lower = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "localhost.localdomain"
        || lower == "metadata.google.internal"
    {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_forbidden_vcenter_ip(ip);
    }
    false
}

/// Normalizes and validates a Keystone Auth URL (`OpenStackAuthUrl.normalize`).
pub fn normalize_openstack_auth_url(raw: &str) -> Result<OpenStackAddress, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter Keystone's HTTPS address, such as https://keystone.example.com:5000."
                .to_string(),
        );
    }
    if trimmed.len() > 2048 {
        return Err("That address is too long.".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("That address contains whitespace.".to_string());
    }

    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };

    let parsed = Url::parse(&with_scheme).map_err(|_| {
        "That is not a valid address. Enter Keystone's HTTPS URL, such as https://keystone.example.com:5000."
            .to_string()
    })?;

    if parsed.scheme() == "http" {
        return Err(
            "Keystone must use HTTPS so credentials are not sent in the clear. Use https://, or the OpenStack agent if this cloud has no TLS."
                .to_string(),
        );
    }
    if parsed.scheme() != "https" {
        return Err("Keystone's address must start with https://.".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Leave credentials out of Keystone's address; enter them in the fields below."
                .to_string(),
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Keystone's address cannot include a query or fragment.".to_string());
    }

    let host_raw = parsed
        .host_str()
        .ok_or_else(|| "Keystone's address has no host name.".to_string())?;
    let host = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err("Keystone's address has no host name.".to_string());
    }
    if is_forbidden_host_literal(&host) {
        return Err(format!(
            "The probe does not connect to {host}: loopback, link-local, cloud metadata and other reserved addresses are not allowed."
        ));
    }

    let port = parsed.port().unwrap_or(443);
    if port == 0 {
        return Err("Keystone's port must be between 1 and 65535.".to_string());
    }

    // Strip trailing slashes and a trailing `/v3` (or `/v3/...`) segment.
    let mut path = parsed.path().trim_end_matches('/').to_string();
    if let Some(idx) = path.find("/v3") {
        let after = &path[idx + 3..];
        if after.is_empty() || after.starts_with('/') {
            path.truncate(idx);
        }
    }
    let path_prefix = path.trim_end_matches('/').to_string();

    let formatted_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let port_part = if port == 443 {
        String::new()
    } else {
        format!(":{port}")
    };
    let url = format!("https://{formatted_host}{port_part}{path_prefix}");

    Ok(OpenStackAddress {
        url,
        host,
        port,
        path_prefix,
    })
}

/// Validates a service URL returned in Keystone's catalog (`OpenStackAuthUrl.getCatalogUrlRefusal`).
pub fn get_catalog_url_refusal(raw: &str) -> Option<CatalogUrlRefusal> {
    let trimmed = raw.trim();
    let parsed = match Url::parse(trimmed) {
        Ok(u) => u,
        Err(_) => {
            return Some(CatalogUrlRefusal {
                code: "invalid",
                message: format!("The catalog's URL \"{trimmed}\" is not a valid address."),
            });
        }
    };

    if parsed.scheme() == "http" {
        return Some(CatalogUrlRefusal {
            code: "insecure",
            message: format!(
                "The catalog gives plain HTTP ({trimmed}), and the probe will not send a token in the clear. Turn on TLS for this endpoint, pick an interface that uses HTTPS, or use the OpenStack agent."
            ),
        });
    }
    if parsed.scheme() != "https" {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: format!("The catalog's URL \"{trimmed}\" does not use HTTPS."),
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: "The catalog's URL contains credentials, which the probe will not send."
                .to_string(),
        });
    }
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Some(CatalogUrlRefusal {
            code: "invalid",
            message: format!("The catalog's URL \"{trimmed}\" has no host name."),
        });
    }
    if is_forbidden_host_literal(&host) {
        return Some(CatalogUrlRefusal {
            code: "forbidden",
            message: format!(
                "The probe does not connect to {host}: it is a loopback, link-local, cloud metadata or other reserved address."
            ),
        });
    }
    None
}

// =========================================================================
// Multipart report splitting (`OpenStackReportParts.ts`)
// =========================================================================

/// Measures the exact UTF-8 byte length of serialized JSON `resourceMetrics`.
pub fn get_openstack_metrics_size_in_bytes(resource_metrics: &[Value]) -> usize {
    serde_json::to_vec(resource_metrics)
        .map(|v| v.len())
        .unwrap_or(0)
}

/// Splits an `OpenStackCollectionReport` into one or more parts each within
/// `max_bytes_per_part` (48 MiB default), putting `summary` and `resourceLogs`
/// on part 0 only (`splitOpenStackCollectionReport` in `OpenStackReportParts.ts`).
pub fn split_openstack_collection_report(
    report: OpenStackCollectionReport,
    max_bytes_per_part: usize,
) -> Vec<OpenStackCollectionReport> {
    let Some(resource_metrics) = report.resource_metrics.as_ref() else {
        return vec![report];
    };
    if resource_metrics.is_empty()
        || get_openstack_metrics_size_in_bytes(resource_metrics) <= max_bytes_per_part
    {
        return vec![report];
    }

    let mut chunks: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut current_bytes: usize = 2; // "[]"

    for resource in resource_metrics {
        let single_bytes = serde_json::to_vec(resource).map(|v| v.len()).unwrap_or(0);
        if single_bytes + 2 <= max_bytes_per_part {
            if !current.is_empty() && current_bytes + 1 + single_bytes > max_bytes_per_part {
                chunks.push(std::mem::take(&mut current));
                current_bytes = 2;
            }
            if !current.is_empty() {
                current_bytes += 1;
            }
            current.push(resource.clone());
            current_bytes += single_bytes;
            continue;
        }

        // Single resource exceeds `max_bytes_per_part`: split its datapoints across multiple
        // copies of the same resource/scope envelope.
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_bytes = 2;
        }
        let split_resources = split_single_resource(resource, max_bytes_per_part);
        for part in split_resources {
            chunks.push(vec![part]);
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    if chunks.is_empty() {
        return vec![report];
    }

    let mut parts = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if idx == 0 {
            parts.push(OpenStackCollectionReport {
                open_stack_cloud_id: report.open_stack_cloud_id.clone(),
                settings_version: report.settings_version,
                collected_at: report.collected_at.clone(),
                status: report.status.clone(),
                error_code: report.error_code,
                error_message: report.error_message.clone(),
                presented_certificate: report.presented_certificate.clone(),
                summary: report.summary.clone(),
                resource_metrics: Some(chunk),
                resource_logs: report.resource_logs.clone(),
                duration_in_ms: report.duration_in_ms,
            });
        } else {
            parts.push(OpenStackCollectionReport {
                open_stack_cloud_id: report.open_stack_cloud_id.clone(),
                settings_version: report.settings_version,
                collected_at: report.collected_at.clone(),
                status: report.status.clone(),
                error_code: report.error_code,
                error_message: report.error_message.clone(),
                presented_certificate: None,
                summary: None,
                resource_metrics: Some(chunk),
                resource_logs: None,
                duration_in_ms: report.duration_in_ms,
            });
        }
    }
    parts
}

fn split_single_resource(resource: &Value, max_bytes: usize) -> Vec<Value> {
    let Some(obj) = resource.as_object() else {
        return vec![resource.clone()];
    };
    let Some(scope_metrics) = obj.get("scopeMetrics").and_then(Value::as_array) else {
        return vec![resource.clone()];
    };
    let Some(first_scope) = scope_metrics.first().and_then(Value::as_object) else {
        return vec![resource.clone()];
    };
    let Some(metrics) = first_scope.get("metrics").and_then(Value::as_array) else {
        return vec![resource.clone()];
    };

    let resource_header = obj
        .get("resource")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({ "attributes": [] }));
    let scope_header = first_scope
        .get("scope")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let wrap = |slice: Vec<Value>| -> Value {
        serde_json::json!({
            "resource": resource_header,
            "scopeMetrics": [{
                "scope": scope_header,
                "metrics": slice,
            }]
        })
    };

    let envelope_overhead = serde_json::to_vec(&wrap(Vec::new()))
        .map(|v| v.len())
        .unwrap_or(256)
        + 64;
    let budget = max_bytes.saturating_sub(envelope_overhead).max(1024);

    let mut out: Vec<Value> = Vec::new();
    let mut cur_metrics: Vec<Value> = Vec::new();
    let mut cur_bytes: usize = 0;

    for metric in metrics {
        let m_bytes = serde_json::to_vec(metric).map(|v| v.len()).unwrap_or(0);
        if m_bytes <= budget {
            if !cur_metrics.is_empty() && cur_bytes + 1 + m_bytes > budget {
                out.push(wrap(std::mem::take(&mut cur_metrics)));
                cur_bytes = 0;
            }
            cur_metrics.push(metric.clone());
            cur_bytes += m_bytes + 1;
            continue;
        }

        // Split a single metric's `gauge.dataPoints` across chunks.
        if !cur_metrics.is_empty() {
            out.push(wrap(std::mem::take(&mut cur_metrics)));
            cur_bytes = 0;
        }
        let Some(m_obj) = metric.as_object() else {
            out.push(wrap(vec![metric.clone()]));
            continue;
        };
        let Some(dps) = m_obj
            .get("gauge")
            .and_then(Value::as_object)
            .and_then(|g| g.get("dataPoints"))
            .and_then(Value::as_array)
        else {
            out.push(wrap(vec![metric.clone()]));
            continue;
        };

        let mut dp_chunk: Vec<Value> = Vec::new();
        let mut dp_bytes: usize = 0;
        let dp_budget = budget.saturating_sub(256).max(1024);

        for dp in dps {
            let b = serde_json::to_vec(dp).map(|v| v.len()).unwrap_or(0);
            if !dp_chunk.is_empty() && dp_bytes + 1 + b > dp_budget {
                let mut clone_m = m_obj.clone();
                clone_m.insert(
                    "gauge".to_string(),
                    serde_json::json!({ "dataPoints": std::mem::take(&mut dp_chunk) }),
                );
                out.push(wrap(vec![Value::Object(clone_m)]));
                dp_bytes = 0;
            }
            dp_chunk.push(dp.clone());
            dp_bytes += b + 1;
        }
        if !dp_chunk.is_empty() {
            let mut clone_m = m_obj.clone();
            clone_m.insert(
                "gauge".to_string(),
                serde_json::json!({ "dataPoints": dp_chunk }),
            );
            out.push(wrap(vec![Value::Object(clone_m)]));
        }
    }

    if !cur_metrics.is_empty() {
        out.push(wrap(cur_metrics));
    }

    if out.is_empty() {
        vec![resource.clone()]
    } else {
        out
    }
}

// =========================================================================
// Lifecycle check naming (`OpenStackCheckName.ts`) & OSProfiler signing
// =========================================================================

/// Twelve lowercase hex characters of SHA-256 of the check ID (`getOpenStackCheckKey`).
pub fn get_openstack_check_key(check_id: &str) -> String {
    let digest = Sha256::digest(check_id.to_ascii_lowercase().as_bytes());
    hex::encode(digest)[..OPENSTACK_CHECK_KEY_LENGTH].to_string()
}

pub fn is_openstack_check_key(value: &str) -> bool {
    value.len() == OPENSTACK_CHECK_KEY_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// UTC stamp `YYYYMMDDHHMMSS` (`getOpenStackCheckStamp`).
pub fn get_openstack_check_stamp(at_ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(at_ms).unwrap_or_else(Utc::now);
    dt.format("%Y%m%d%H%M%S").to_string()
}

/// Builds a run ID `<stamp>-<random>` (`buildOpenStackCheckRunId`).
pub fn build_openstack_check_run_id(started_at_ms: i64, random_hex: &str) -> String {
    format!("{}-{random_hex}", get_openstack_check_stamp(started_at_ms))
}

/// Parsed lifecycle check resource name (`ParsedOpenStackCheckName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOpenStackCheckName {
    pub check_key: String,
    pub run_id: String,
    pub started_at_ms: i64,
    pub part: String,
}

/// Strictly parses `oneuptime-check-<12hex>-<YYYYMMDDHHMMSS>-<6hex>-<part>` (`parseOpenStackCheckName`).
pub fn parse_openstack_check_name(name: &str) -> Option<ParsedOpenStackCheckName> {
    const MAX_NAME_LEN: usize = OPENSTACK_CHECK_NAME_PREFIX.len() + 12 + 1 + 14 + 1 + 6 + 1 + 6;
    if name.len() > MAX_NAME_LEN || !name.starts_with(OPENSTACK_CHECK_NAME_PREFIX) {
        return None;
    }
    let rest = &name[OPENSTACK_CHECK_NAME_PREFIX.len()..];
    let mut pieces = rest.split('-');
    let check_key = pieces.next()?;
    let stamp = pieces.next()?;
    let random = pieces.next()?;
    let part = pieces.next()?;
    if pieces.next().is_some() {
        return None;
    }
    if !is_openstack_check_key(check_key) {
        return None;
    }
    if random.len() != 6
        || !random
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    if !matches!(part, "server" | "volume" | "sg" | "fip") {
        return None;
    }
    if stamp.len() != 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i32 = stamp[0..4].parse().ok()?;
    let month: u32 = stamp[4..6].parse().ok()?;
    let day: u32 = stamp[6..8].parse().ok()?;
    let hour: u32 = stamp[8..10].parse().ok()?;
    let minute: u32 = stamp[10..12].parse().ok()?;
    let second: u32 = stamp[12..14].parse().ok()?;
    let dt = Utc
        .with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()?;

    Some(ParsedOpenStackCheckName {
        check_key: check_key.to_string(),
        run_id: format!("{stamp}-{random}"),
        started_at_ms: dt.timestamp_millis(),
        part: part.to_string(),
    })
}

/// Builds and round-trip validates a lifecycle check resource name (`buildOpenStackCheckName`).
pub fn build_openstack_check_name(
    check_key: &str,
    run_id: &str,
    part: &str,
) -> Result<String, String> {
    let name = format!("{OPENSTACK_CHECK_NAME_PREFIX}{check_key}-{run_id}-{part}");
    if parse_openstack_check_name(&name).is_none() {
        return Err(format!(
            "\"{name}\" is not a name the lifecycle check can read back."
        ));
    }
    Ok(name)
}

/// Lifecycle run time budget in ms (`getOpenStackLifecycleRunBudgetInMs`).
pub fn get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes: u64) -> u64 {
    let minutes = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES);
    let max_run_ms: u64 = 40 * 60_000;
    ((minutes * 60_000 * 9) / 10).min(max_run_ms)
}

/// Janitor minimum age before deleting a check-owned resource (`getOpenStackJanitorAgeInMs`).
pub fn get_openstack_janitor_age_in_ms(interval_in_minutes: u64) -> u64 {
    interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) * 2 * 60_000
}

/// Signs an HTTP request for OSProfiler (`getOpenStackTraceHeaders` in `OpenStackTraceSigning.ts`).
pub fn get_openstack_trace_headers(hmac_key: &str, trace_id: &str) -> BTreeMap<String, String> {
    let payload = format!(r#"{{"base_id":"{trace_id}","parent_id":"{trace_id}"}}"#);
    let info = URL_SAFE.encode(payload.as_bytes());
    let mut mac = match HmacSha1::new_from_slice(hmac_key.as_bytes()) {
        Ok(m) => m,
        Err(_) => return BTreeMap::new(),
    };
    mac.update(info.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    let mut headers = BTreeMap::new();
    headers.insert(OSPROFILER_TRACE_INFO_HEADER.to_string(), info);
    headers.insert(OSPROFILER_TRACE_HMAC_HEADER.to_string(), sig);
    headers
}

/// Converts a dashed UUID to an OTLP 32-char lowercase hex trace ID (`readOpenStackTraceId`).
pub fn read_openstack_trace_id(uuid: &str) -> Option<String> {
    let stripped: String = uuid.chars().filter(|c| *c != '-').collect();
    if stripped.len() == 32 && stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(stripped.to_ascii_lowercase())
    } else {
        None
    }
}

// =========================================================================
// Capacity, Flavor Request, CloudKitty & RBD helpers
// =========================================================================

pub const OPENSTACK_COMPUTE_STATUS_DISABLED_TRAIT: &str = "COMPUTE_STATUS_DISABLED";

/// What Nova asks Placement for one instance of a flavor (`OpenStackFlavorRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenStackFlavorRequest {
    pub resources: BTreeMap<String, u64>,
    pub required_traits: Vec<String>,
    pub forbidden_traits: Vec<String>,
}

fn is_group_prefix(prefix: &str, word: &str) -> bool {
    prefix.starts_with(word)
        && prefix[word.len()..]
            .bytes()
            .all(|b| b == b'_' || b == b'-' || b.is_ascii_alphanumeric())
}

fn json_to_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Computes `OpenStackFlavorRequest` matching `getOpenStackFlavorRequest` in `OpenStackCapacity.ts`.
pub fn get_openstack_flavor_request(
    vcpus: Option<f64>,
    ram_mib: Option<f64>,
    disk_gib: Option<f64>,
    ephemeral_gib: Option<f64>,
    swap_mib: Option<f64>,
    extra_specs: &Map<String, Value>,
) -> OpenStackFlavorRequest {
    let vcpus_val = vcpus.unwrap_or(0.0).max(0.0) as u64;
    let is_pinned = extra_specs.get("hw:cpu_policy").and_then(Value::as_str) == Some("dedicated");
    let mut resources: BTreeMap<String, u64> = BTreeMap::new();
    let cpu_key = if is_pinned { "PCPU" } else { "VCPU" };
    let mut cpu_count = vcpus_val;
    if is_pinned
        && extra_specs
            .get("hw:emulator_threads_policy")
            .and_then(Value::as_str)
            == Some("isolate")
    {
        cpu_count = cpu_count.saturating_add(1);
    }
    resources.insert(cpu_key.to_string(), cpu_count);
    resources.insert(
        "MEMORY_MB".to_string(),
        ram_mib.unwrap_or(0.0).max(0.0) as u64,
    );
    let swap_gib = (swap_mib.unwrap_or(0.0).max(0.0) / 1024.0).ceil() as u64;
    let total_disk = disk_gib.unwrap_or(0.0).max(0.0) as u64
        + ephemeral_gib.unwrap_or(0.0).max(0.0) as u64
        + swap_gib;
    resources.insert("DISK_GB".to_string(), total_disk);

    let mut required_traits: BTreeSet<String> = BTreeSet::new();
    let mut forbidden_traits: BTreeSet<String> = BTreeSet::new();
    match extra_specs
        .get("hw:cpu_thread_policy")
        .and_then(Value::as_str)
    {
        Some("isolate") => {
            forbidden_traits.insert("HW_CPU_HYPERTHREADING".to_string());
        }
        Some("require") => {
            required_traits.insert("HW_CPU_HYPERTHREADING".to_string());
        }
        _ => {}
    }

    for (key, value) in extra_specs {
        let Some((prefix, name)) = key.split_once(':') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if is_group_prefix(prefix, "resources") {
            if let Some(amount) = json_to_u64(Some(value)) {
                if prefix == "resources" {
                    resources.insert(name.to_string(), amount);
                } else {
                    let prev = resources.get(name).copied().unwrap_or(0);
                    resources.insert(name.to_string(), prev.saturating_add(amount));
                }
            }
        } else if is_group_prefix(prefix, "trait") {
            match value.as_str() {
                Some("required") => {
                    required_traits.insert(name.to_string());
                }
                Some("forbidden") => {
                    forbidden_traits.insert(name.to_string());
                }
                _ => {}
            }
        }
    }

    resources.retain(|_, v| *v > 0);

    OpenStackFlavorRequest {
        resources,
        required_traits: required_traits.into_iter().collect(),
        forbidden_traits: forbidden_traits.into_iter().collect(),
    }
}

/// Formats sorted `CLASS:AMOUNT,...` query string (`toOpenStackResourcesQuery`).
pub fn to_openstack_resources_query(resources: &BTreeMap<String, u64>) -> String {
    resources
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Builds `GET /allocation_candidates` query parameters (`getOpenStackCandidatesQuery`).
pub fn get_openstack_candidates_query(
    request: &OpenStackFlavorRequest,
) -> BTreeMap<String, String> {
    let mut required = request.required_traits.clone();
    for t in &request.forbidden_traits {
        required.push(format!("!{t}"));
    }
    required.push(format!("!{OPENSTACK_COMPUTE_STATUS_DISABLED_TRAIT}"));
    let mut query = BTreeMap::new();
    query.insert(
        "resources".to_string(),
        to_openstack_resources_query(&request.resources),
    );
    query.insert("required".to_string(), required.join(","));
    query
}

/// Short hostname (`getOpenStackShortHostName`).
pub fn get_openstack_short_host_name(host_name: &str) -> String {
    let name = host_name.trim();
    if name.parse::<IpAddr>().is_ok() || name.contains(':') {
        return name.to_string();
    }
    match name.find('.') {
        Some(dot) if dot > 0 => name[..dot].to_string(),
        _ => name.to_string(),
    }
}

/// Host state for capacity calculation (`getOpenStackCapacityHostState`).
pub fn get_openstack_capacity_host_state(
    status: Option<&str>,
    admin_state: Option<&str>,
) -> &'static str {
    if matches!(admin_state, Some("disabled" | "down")) {
        return "disabled";
    }
    if matches!(status, Some("down" | "stopped")) {
        return "lost";
    }
    "up"
}

#[derive(Debug, Clone)]
pub struct OpenStackCandidateFit {
    pub root_provider_uuid: String,
    pub fit: u64,
}

#[derive(Debug, Clone)]
pub struct OpenStackCandidateHost {
    pub name: String,
    pub zone: Option<String>,
    pub aggregates: Vec<String>,
    pub state: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackPlacementAnswer {
    pub fits: u64,
    pub hosts_with_room: u64,
    pub is_capped: bool,
    pub by_zone: BTreeMap<String, u64>,
    pub by_aggregate: BTreeMap<String, u64>,
}

/// Parses `GET /allocation_candidates` (`readOpenStackAllocationCandidates`).
pub fn read_openstack_allocation_candidates(
    body: &Map<String, Value>,
) -> Vec<OpenStackCandidateFit> {
    let Some(requests) = body.get("allocation_requests").and_then(Value::as_array) else {
        return Vec::new();
    };
    let summaries = body.get("provider_summaries").and_then(Value::as_object);

    let mut best: BTreeMap<String, u64> = BTreeMap::new();
    for request in requests {
        let Some(allocations) = request.get("allocations").and_then(Value::as_object) else {
            continue;
        };
        let mut fit: Option<u64> = None;
        let mut root: Option<String> = None;
        let mut is_compute_root = false;

        for (provider_uuid, alloc_val) in allocations {
            let summary = summaries
                .and_then(|s| s.get(provider_uuid))
                .and_then(Value::as_object);
            let held = summary
                .and_then(|s| s.get("resources"))
                .and_then(Value::as_object);
            let asked = alloc_val.get("resources").and_then(Value::as_object);
            let provider_root = summary
                .and_then(|s| s.get("root_provider_uuid"))
                .and_then(Value::as_str)
                .unwrap_or(provider_uuid.as_str())
                .to_string();

            let Some(asked_map) = asked else {
                continue;
            };
            for (resource_class, amount_val) in asked_map {
                let Some(amount) = json_to_f64(Some(amount_val)).filter(|a| *a > 0.0) else {
                    continue;
                };
                let reading = held
                    .and_then(|h| h.get(resource_class))
                    .and_then(Value::as_object);
                let Some(capacity) = reading.and_then(|r| json_to_f64(r.get("capacity"))) else {
                    continue;
                };
                let used = reading
                    .and_then(|r| json_to_f64(r.get("used")))
                    .unwrap_or(0.0);
                let count = ((capacity - used).max(0.0) / amount).floor() as u64;
                fit = Some(match fit {
                    Some(prev) => prev.min(count),
                    None => count,
                });

                let is_compute = matches!(resource_class.as_str(), "VCPU" | "PCPU" | "MEMORY_MB");
                if root.is_none() || (is_compute && !is_compute_root) {
                    root = Some(provider_root.clone());
                    is_compute_root = is_compute;
                }
            }
        }

        if let (Some(root_uuid), Some(f)) = (root, fit) {
            let entry = best.entry(root_uuid).or_insert(0);
            if f > *entry {
                *entry = f;
            }
        }
    }

    best.into_iter()
        .map(|(root_provider_uuid, fit)| OpenStackCandidateFit {
            root_provider_uuid,
            fit,
        })
        .collect()
}

/// Aggregates candidate fits across zones and aggregates (`getOpenStackPlacementAnswer`).
pub fn get_openstack_placement_answer(
    candidates: &[OpenStackCandidateFit],
    provider_names: &HashMap<String, String>,
    hosts_by_short_name: &HashMap<String, OpenStackCandidateHost>,
    candidate_limit: usize,
    request_count: usize,
) -> OpenStackPlacementAnswer {
    let mut answer = OpenStackPlacementAnswer {
        fits: 0,
        hosts_with_room: 0,
        is_capped: request_count >= candidate_limit,
        by_zone: BTreeMap::new(),
        by_aggregate: BTreeMap::new(),
    };

    for candidate in candidates {
        let host = provider_names
            .get(&candidate.root_provider_uuid)
            .and_then(|name| hosts_by_short_name.get(&get_openstack_short_host_name(name)));

        if let Some(h) = host {
            if h.state != "up" {
                continue;
            }
        }

        answer.fits = answer.fits.saturating_add(candidate.fit);
        if candidate.fit > 0 {
            answer.hosts_with_room = answer.hosts_with_room.saturating_add(1);
        }

        let zone = host.and_then(|h| h.zone.clone()).unwrap_or_default();
        *answer.by_zone.entry(zone).or_insert(0) += candidate.fit;

        if let Some(h) = host {
            for agg in &h.aggregates {
                *answer.by_aggregate.entry(agg.clone()).or_insert(0) += candidate.fit;
            }
        }
    }
    answer
}

/// Checks whether a Cinder storage protocol is Ceph RBD (`isOpenStackRbdProtocol`).
pub fn is_openstack_rbd_protocol(protocol: Option<&str>) -> bool {
    matches!(
        protocol
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "ceph" | "rbd"
    )
}

/// Parsed RBD location `<cluster>:<conf>:<fsid>:<user>:<pool>` (`parseOpenStackRbdLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackRbdLocation {
    pub cluster_name: Option<String>,
    pub fsid: String,
    pub pool_name: Option<String>,
}

pub fn parse_openstack_rbd_location(location_info: Option<&str>) -> Option<OpenStackRbdLocation> {
    let parts: Vec<&str> = location_info?.split(':').collect();
    if parts.len() != 5 {
        return None;
    }
    let cluster_name = parts[0].trim();
    let fsid = parts[2].trim().to_ascii_lowercase();
    let pool_name = parts[4].trim();
    if uuid::Uuid::parse_str(&fsid).is_err() {
        return None;
    }
    Some(OpenStackRbdLocation {
        cluster_name: (!cluster_name.is_empty()).then(|| cluster_name.to_string()),
        fsid,
        pool_name: (!pool_name.is_empty()).then(|| pool_name.to_string()),
    })
}

/// CloudKitty rating period (`OpenStackCloudKittyPeriod`).
#[derive(Debug, Clone)]
pub struct CloudKittyPeriod {
    pub month: String,
    pub begin: String,
    pub end: String,
}

#[derive(Debug, Clone)]
pub struct CloudKittyRow {
    pub project_id: String,
    pub rate: f64,
}

#[derive(Debug, Clone)]
pub struct CloudKittyPage {
    pub rows: Vec<CloudKittyRow>,
    pub total: Option<usize>,
}

/// This month and last month in UTC (`getOpenStackCloudKittyPeriods`).
pub fn get_cloudkitty_periods(now_ms: i64) -> [CloudKittyPeriod; 2] {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let make = |months_back: i32| -> CloudKittyPeriod {
        let total_months = dt.year() * 12 + (dt.month() as i32 - 1) - months_back;
        let y0 = total_months.div_euclid(12);
        let m0 = (total_months.rem_euclid(12) + 1) as u32;
        let next_months = total_months + 1;
        let y1 = next_months.div_euclid(12);
        let m1 = (next_months.rem_euclid(12) + 1) as u32;
        CloudKittyPeriod {
            month: format!("{y0:04}-{m0:02}"),
            begin: format!("{y0:04}-{m0:02}-01T00:00:00"),
            end: format!("{y1:04}-{m1:02}-01T00:00:00"),
        }
    };
    [make(0), make(1)]
}

fn push_cloudkitty_row(
    rows: &mut Vec<CloudKittyRow>,
    project_id: Option<&Value>,
    rate: Option<&Value>,
) {
    let Some(id) = project_id
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 100 && *s != "ALL")
    else {
        return;
    };
    let Some(amount) = json_to_f64(rate).filter(|v| *v > 0.0) else {
        return;
    };
    rows.push(CloudKittyRow {
        project_id: id.to_string(),
        rate: amount,
    });
}

/// Parses CloudKitty `/v2/summary` (`readOpenStackCloudKittySummary`).
pub fn read_cloudkitty_summary(body: &Map<String, Value>) -> CloudKittyPage {
    let mut rows = Vec::new();
    let total = json_to_f64(body.get("total")).map(|v| v.max(0.0) as usize);
    let Some(results) = body.get("results").and_then(Value::as_array) else {
        return CloudKittyPage {
            rows,
            total: Some(total.unwrap_or(0)),
        };
    };
    let columns = body.get("columns").and_then(Value::as_array);
    let rate_at = columns.and_then(|c| c.iter().position(|v| v.as_str() == Some("rate")));
    let project_at = columns.and_then(|c| c.iter().position(|v| v.as_str() == Some("project_id")));

    for entry in results {
        if let Some(arr) = entry.as_array() {
            if let (Some(p_idx), Some(r_idx)) = (project_at, rate_at) {
                push_cloudkitty_row(&mut rows, arr.get(p_idx), arr.get(r_idx));
            }
        } else if let Some(obj) = entry.as_object() {
            push_cloudkitty_row(&mut rows, obj.get("project_id"), obj.get("rate"));
        }
    }
    CloudKittyPage {
        total: Some(total.unwrap_or(rows.len())),
        rows,
    }
}

/// Parses CloudKitty `/v1/report/summary` (`readOpenStackCloudKittyReport`).
pub fn read_cloudkitty_report(body: &Map<String, Value>) -> CloudKittyPage {
    let mut rows = Vec::new();
    if let Some(summary) = body.get("summary").and_then(Value::as_array) {
        for entry in summary {
            if let Some(obj) = entry.as_object() {
                push_cloudkitty_row(&mut rows, obj.get("tenant_id"), obj.get("rate"));
            }
        }
    }
    CloudKittyPage { rows, total: None }
}

/// Sums CloudKitty rows per project (`addOpenStackCloudKittyRows`).
pub fn add_cloudkitty_rows(rows: &[CloudKittyRow]) -> BTreeMap<String, f64> {
    let mut totals = BTreeMap::new();
    for row in rows {
        *totals.entry(row.project_id.clone()).or_insert(0.0) += row.rate;
    }
    totals
}

// =========================================================================
// Shared JSON helpers
// =========================================================================

pub fn json_to_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|_| n.to_string()),
        _ => None,
    }
}

pub fn json_to_non_empty_text(value: Option<&Value>) -> Option<String> {
    let s = json_to_text(value)?;
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn json_to_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

pub fn json_to_strings(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| json_to_text(Some(v))).collect()
}

pub fn read_string_id(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = raw.get(*key) {
            if let Some(s) = val
                .as_str()
                .or_else(|| val.get("value").and_then(Value::as_str))
            {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn read_string_array(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .map(ToString::to_string)
        .collect()
}

fn read_fingerprints(value: Option<&Value>) -> Vec<String> {
    read_string_array(value)
        .into_iter()
        .filter_map(|fp| normalize_certificate_fingerprint(&fp))
        .collect()
}

fn normalize_endpoint_interface(raw: Option<&str>) -> String {
    match raw.map(str::trim) {
        Some("public" | "internal" | "admin") => raw.unwrap_or_default().trim().to_string(),
        _ => DEFAULT_OPENSTACK_ENDPOINT_INTERFACE.to_string(),
    }
}

/// Parses an ISO/UTC timestamp (adding `Z` when no zone is present, as Nova/Cinder emit).
pub fn parse_openstack_utc_ms(raw: Option<&str>) -> Option<i64> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.timestamp_millis());
    }
    let has_zone = text.ends_with('Z')
        || text.get(10..).is_some_and(|rest| rest.contains('+'))
        || text.get(11..).is_some_and(|rest| rest.contains('-'));
    let normalized = if has_zone {
        text.to_string()
    } else {
        format!("{text}Z")
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.timestamp_millis());
    }
    // Try space separator (`2026-11-04 12:33:57.000000`).
    let with_t = normalized.replace(' ', "T");
    DateTime::parse_from_rfc3339(&with_t)
        .ok()
        .map(|dt| dt.timestamp_millis())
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
