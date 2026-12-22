//! Security Connections, Telemetry Mentions, and Resource Security (Node's
//! `Server/Utils/SecurityEvent/Connections/*` & `SecurityCaseAPI` routes):
//!
//! - `POST /api/security-case/connections`: resolves what a case or set of entities names in the
//!   rest of OneUptime (hosts, container hosts, Kubernetes clusters, OpenStack clouds, network
//!   devices, cloud resources, serverless functions, services, monitors, project members) and
//!   reads what is happening on each (active incidents, active alerts, monitors, recent changes,
//!   inventory links, on-call schedules, teams).
//! - `POST /api/security-case/connections/telemetry`: searches the project's logs (`LogItemV3`) and
//!   traces (`SpanItemV3`) over the same window for the values the case or entities name, keeping
//!   every searched value out of ClickHouse plans (`#11623`).
//! - `POST /api/security-case/resource-security`: Security card summary for one OneUptime record
//!   over the last 7 days (event/finding counts, open cases, highest entity risk).
//! - `POST /api/security-case/resource-security-scope`: locked scope for a record's own Security
//!   Events page (`#5769`).

pub mod connections;
pub mod match_rules;
pub mod records;
mod records_logs;
pub mod resource_security;
pub mod routes;
pub mod telemetry;

use chrono::{DateTime, NaiveDateTime, Utc};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::rollup::compute_entity_key;
use ou_db_pg::DbError;
use ou_security::log_parsers::cloud_audit_resources::{
    build_catalog_aws_arn, get_google_monitored_resource_name, is_aws_region,
    read_lambda_function_name, CloudTrailPlace,
};
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The kinds of OneUptime record a security entity can be (`SecurityConnectionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityConnectionKind {
    /// A monitored host (`Host`).
    Host,
    /// A Docker host (`DockerHost`).
    DockerHost,
    /// A Podman host (`PodmanHost`).
    PodmanHost,
    /// A Kubernetes cluster (`KubernetesCluster`).
    KubernetesCluster,
    /// An OpenStack cloud (`OpenStackCloud`).
    OpenStackCloud,
    /// A network device (`NetworkDevice`).
    NetworkDevice,
    /// A cloud resource (`CloudResource`).
    CloudResource,
    /// A serverless function (`ServerlessFunction`).
    ServerlessFunction,
    /// A service (`Service`).
    Service,
    /// A monitor (`Monitor`).
    Monitor,
    /// A project member (`User`).
    User,
    /// An inventory item (`InventoryItem`), used only on the way back for Resource Security.
    InventoryItem,
}

/// Display order of connection kinds (`SECURITY_CONNECTION_KINDS`).
pub const SECURITY_CONNECTION_KINDS: [SecurityConnectionKind; 12] = [
    SecurityConnectionKind::Host,
    SecurityConnectionKind::DockerHost,
    SecurityConnectionKind::PodmanHost,
    SecurityConnectionKind::KubernetesCluster,
    SecurityConnectionKind::OpenStackCloud,
    SecurityConnectionKind::NetworkDevice,
    SecurityConnectionKind::CloudResource,
    SecurityConnectionKind::ServerlessFunction,
    SecurityConnectionKind::Service,
    SecurityConnectionKind::Monitor,
    SecurityConnectionKind::User,
    SecurityConnectionKind::InventoryItem,
];

impl SecurityConnectionKind {
    /// Parses a wire string into a [`SecurityConnectionKind`].
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Host" => Some(Self::Host),
            "DockerHost" => Some(Self::DockerHost),
            "PodmanHost" => Some(Self::PodmanHost),
            "KubernetesCluster" => Some(Self::KubernetesCluster),
            "OpenStackCloud" => Some(Self::OpenStackCloud),
            "NetworkDevice" => Some(Self::NetworkDevice),
            "CloudResource" => Some(Self::CloudResource),
            "ServerlessFunction" => Some(Self::ServerlessFunction),
            "Service" => Some(Self::Service),
            "Monitor" => Some(Self::Monitor),
            "User" => Some(Self::User),
            "InventoryItem" => Some(Self::InventoryItem),
            _ => None,
        }
    }

    /// Sort index matching `SECURITY_CONNECTION_KINDS`.
    pub const fn order(self) -> usize {
        match self {
            Self::Host => 0,
            Self::DockerHost => 1,
            Self::PodmanHost => 2,
            Self::KubernetesCluster => 3,
            Self::OpenStackCloud => 4,
            Self::NetworkDevice => 5,
            Self::CloudResource => 6,
            Self::ServerlessFunction => 7,
            Self::Service => 8,
            Self::Monitor => 9,
            Self::User => 10,
            Self::InventoryItem => 11,
        }
    }

    /// Canonical wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::DockerHost => "DockerHost",
            Self::PodmanHost => "PodmanHost",
            Self::KubernetesCluster => "KubernetesCluster",
            Self::OpenStackCloud => "OpenStackCloud",
            Self::NetworkDevice => "NetworkDevice",
            Self::CloudResource => "CloudResource",
            Self::ServerlessFunction => "ServerlessFunction",
            Self::Service => "Service",
            Self::Monitor => "Monitor",
            Self::User => "User",
            Self::InventoryItem => "InventoryItem",
        }
    }

    /// How one record of this kind is called in a sentence (`SECURITY_CONNECTION_KIND_NOUNS`).
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::DockerHost => "Docker host",
            Self::PodmanHost => "Podman host",
            Self::KubernetesCluster => "Kubernetes cluster",
            Self::OpenStackCloud => "OpenStack cloud",
            Self::NetworkDevice => "Network device",
            Self::CloudResource => "Cloud resource",
            Self::ServerlessFunction => "Serverless function",
            Self::Service => "Service",
            Self::Monitor => "Monitor",
            Self::User => "Member",
            Self::InventoryItem => "Inventory item",
        }
    }

    /// Relation column on `Incident` and `Alert` Affected Resources (`RECORD_RELATION_COLUMNS`),
    /// or `None` for kinds that are never linked onto incidents/alerts.
    pub const fn affected_resource_relation(self) -> Option<&'static str> {
        match self {
            Self::Host => Some("hosts"),
            Self::DockerHost => Some("dockerHosts"),
            Self::PodmanHost => Some("podmanHosts"),
            Self::KubernetesCluster => Some("kubernetesClusters"),
            Self::OpenStackCloud => Some("openStackClouds"),
            Self::NetworkDevice => Some("networkDevices"),
            Self::CloudResource => Some("cloudResources"),
            Self::Service => Some("services"),
            Self::ServerlessFunction | Self::Monitor | Self::User | Self::InventoryItem => None,
        }
    }

    /// Whether `Incident` and `Alert` Affected Resources list this kind
    /// (`CONNECTION_KIND_AFFECTED_RESOURCES`).
    pub const fn is_affected_resource(self) -> bool {
        self.affected_resource_relation().is_some()
    }
}

/// How sure OneUptime is of a connection (`SecurityConnectionCertainty`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityConnectionCertainty {
    /// Exact identity match.
    Exact,
    /// Possible match that a person should weigh.
    Possible,
}

/// Why a security entity is (or may be) a OneUptime record (`SecurityConnectionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityConnectionReason {
    /// The event was read from this resource's own logs ("Your logs").
    LogSource,
    /// The resource reports exactly this name.
    HostName,
    /// One name is the other's short form (`web-1` and `web-1.acme.internal`).
    ShortHostName,
    /// The event names the record's name without saying what it is (`Other`).
    UntypedValue,
    /// The Kubernetes cluster of this `k8s.cluster.name`.
    ClusterName,
    /// The OpenStack cloud of this `openstack.cloud.name`.
    CloudName,
    /// The network device of this name, hostname, or DNS name.
    DeviceName,
    /// The only resource holding this public address.
    Address,
    /// A private address: another network can use it for another machine.
    PrivateAddress,
    /// More than one resource holds this address.
    SharedAddress,
    /// The project member with this email.
    Email,
    /// The cloud resource of this ARN / Azure ID / Google Cloud resource name.
    ResourceId,
    /// A host name the cloud resource answers on.
    CloudEndpoint,
    /// The monitor checks this host, address, or URL host.
    MonitorTarget,
}

impl SecurityConnectionReason {
    /// Order within a certainty (`REASON_ORDER`).
    pub const fn order(self) -> usize {
        match self {
            Self::LogSource => 0,
            Self::HostName => 1,
            Self::ClusterName => 2,
            Self::CloudName => 3,
            Self::DeviceName => 4,
            Self::ResourceId => 5,
            Self::CloudEndpoint => 6,
            Self::MonitorTarget => 7,
            Self::Address => 8,
            Self::Email => 9,
            Self::ShortHostName => 10,
            Self::UntypedValue => 11,
            Self::PrivateAddress => 12,
            Self::SharedAddress => 13,
        }
    }

    /// Canonical wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LogSource => "LogSource",
            Self::HostName => "HostName",
            Self::ShortHostName => "ShortHostName",
            Self::UntypedValue => "UntypedValue",
            Self::ClusterName => "ClusterName",
            Self::CloudName => "CloudName",
            Self::DeviceName => "DeviceName",
            Self::Address => "Address",
            Self::PrivateAddress => "PrivateAddress",
            Self::SharedAddress => "SharedAddress",
            Self::Email => "Email",
            Self::ResourceId => "ResourceId",
            Self::CloudEndpoint => "CloudEndpoint",
            Self::MonitorTarget => "MonitorTarget",
        }
    }
}

/// Telemetry signal searched by `POST /api/security-case/connections/telemetry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityTelemetrySignal {
    /// Logs (`LogItemV3`).
    Logs,
    /// Traces (`SpanItemV3`).
    Traces,
}

/// Window `[start, end]` read by Connected Signals and Security Case Context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityConnectionWindow {
    /// Inclusive window start.
    pub start: DateTime<Utc>,
    /// Inclusive window end.
    pub end: DateTime<Utc>,
}

/// Record a log line was sent under (`SecurityLogResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityLogResource {
    /// `ServiceType` string stored on the log row (`OpenTelemetry`, `Host`, etc.).
    pub resource_type: String,
    /// Record UUID.
    pub id: String,
}

/// Cloud resource or serverless function whose own log line or span an event came from (`#10033`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityLogOwner {
    /// `CloudResource` or `ServerlessFunction`.
    pub kind: SecurityConnectionKind,
    /// Stamped cloud resource ID or `faas.name`.
    pub value: String,
}

/// Facts of a cloud activity change event's title (`CloudChangeTitleFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudChangeTitleFacts {
    /// Cloud operation name (e.g. `DeleteLoadBalancer`).
    pub operation: String,
    /// Resource name or cloud resource ID, or empty string.
    pub resource: String,
    /// Whether the cloud operation failed.
    pub failed: bool,
}

/// Facts of a cloud health change event's title (`CloudHealthTitleFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudHealthTitleFacts {
    /// `"aws"`, `"azure-service"`, `"azure-resource"`, or `"gcp"`.
    pub source: String,
    /// Provider event name or current availability state.
    pub event: String,
    /// Event status or previous state; empty string when none.
    pub status: String,
    /// AWS Health event type code when event matches `describeAwsHealthEventType(code)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aws_event_type_code: Option<String>,
}

/// Whether a PostgreSQL read was refused for who is asking (role or plan), not failed
/// (`RefusedRead.isRefusedRead`).
pub const fn is_refused_db_error(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
    )
}

/// Whether an analytics scope/read error was a role/plan refusal (`isRefusedRead`).
pub const fn is_refused_analytics_error(error: &AnalyticsApiError) -> bool {
    matches!(
        error,
        AnalyticsApiError::NotAuthorized(_)
            | AnalyticsApiError::Refused(
                ExceptionCode::NotAuthorizedException | ExceptionCode::PaymentRequiredException,
                _
            )
    )
}

/// Parses a ClickHouse timestamp (`"2026-10-14 09:00:00.000000000"` or RFC 3339) in UTC.
/// Returns `None` for empty strings, invalid timestamps, or epoch (`<= 0`).
pub fn parse_clickhouse_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let raw = value.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    let dt = DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
                .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
                .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
        })
        .ok()?;
    (dt.timestamp_millis() > 0).then_some(dt)
}

/// Reads a JSON count ClickHouse may return as a number or quoted 64-bit integer string.
pub fn parse_clickhouse_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .map(|f| f.trunc() as u64)
            })
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .or_else(|_| {
                s.trim().parse::<f64>().map(|f| {
                    if f.is_finite() && f > 0.0 {
                        f.trunc() as u64
                    } else {
                        0
                    }
                })
            })
            .unwrap_or(0),
        _ => 0,
    }
}

/// Entity key for an OpenStack cloud (`keyForOpenStackCloud`).
pub fn key_for_openstack_cloud(project_id: &str, cloud_name: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("openstack.cloud.name", cloud_name);
    compute_entity_key(project_id, "openstack.cloud", &attrs)
}

/// Entity key for an inventory-mirrored CI row (`keyForInventoryEntity`).
pub fn key_for_inventory_entity(project_id: &str, entity_type: &str, resource_id: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("oneuptime.resource.id", resource_id);
    compute_entity_key(project_id, entity_type, &attrs)
}

/// Pending invitee profile withheld in a project (`PendingInviteeProfiles.WithheldProfile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WithheldInviteeProfile {
    /// Name typed when the person was invited, if any.
    pub invitee_name: Option<String>,
    /// Email address typed when the person was invited, if any.
    pub invitee_email: Option<String>,
}

/// Reads which of `user_ids` have ONLY unaccepted invitations in `project_id`
/// (`PendingInviteeProfiles.readWithheldProfilesInProject`), returning the newest non-blank
/// `inviteeName` and `inviteeEmail` recorded on their invitations.
///
/// # Errors
///
/// When PostgreSQL cannot be read.
pub async fn read_withheld_profiles_in_project(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, WithheldInviteeProfile>, String> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query(
        r#"SELECT "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "userId" = ANY($2::uuid[])
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Pending invitee profiles could not be read: {error}"))?;

    let mut accepted: HashMap<Uuid, bool> = HashMap::new();
    let mut pending: HashMap<Uuid, WithheldInviteeProfile> = HashMap::new();

    for row in rows {
        let user_id: Uuid = row
            .try_get("userId")
            .map_err(|error| format!("TeamMember userId read failed: {error}"))?;
        let has_accepted: bool = row
            .try_get::<Option<bool>, _>("hasAcceptedInvitation")
            .map_err(|error| format!("TeamMember hasAcceptedInvitation read failed: {error}"))?
            .unwrap_or(false);
        if has_accepted {
            accepted.insert(user_id, true);
            continue;
        }
        let entry = pending.entry(user_id).or_default();
        if entry.invitee_name.is_none() {
            let name = row
                .try_get::<Option<String>, _>("inviteeName")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if name.is_some() {
                entry.invitee_name = name;
            }
        }
        if entry.invitee_email.is_none() {
            let email = row
                .try_get::<Option<String>, _>("inviteeEmail")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if email.is_some() {
                entry.invitee_email = email;
            }
        }
    }

    for user_id in accepted.keys() {
        pending.remove(user_id);
    }

    Ok(pending)
}

/// Returns the email a project sees for a member (`PendingInviteeProfiles.getAddressInProject`).
pub fn address_in_project(
    user_id: Uuid,
    account_email: Option<&str>,
    withheld: &HashMap<Uuid, WithheldInviteeProfile>,
) -> String {
    withheld
        .get(&user_id)
        .and_then(|p| p.invitee_email.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| account_email.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_string()
}

/// Returns the display name a project sees for a member (`PendingInviteeProfiles.getNameInProject`).
pub fn name_in_project(
    user_id: Uuid,
    account_name: Option<&str>,
    email: &str,
    withheld: &HashMap<Uuid, WithheldInviteeProfile>,
) -> String {
    let email = email.trim();
    if let Some(profile) = withheld.get(&user_id) {
        return profile
            .invitee_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile
                    .invitee_email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(email)
            .to_string();
    }
    account_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(email)
        .to_string()
}

/// Normalizes a serverless platform identifier (`normalizeCloudPlatform` for `FaasCloudPlatform`).
fn normalize_faas_platform(raw: Option<&str>) -> String {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_lambda_function(cloud_provider: Option<&str>, cloud_platform: Option<&str>) -> bool {
    let platform = normalize_faas_platform(cloud_platform);
    if platform == "aws_lambda" {
        return true;
    }
    platform.is_empty()
        && cloud_provider
            .map(|p| p.trim().eq_ignore_ascii_case("aws"))
            .unwrap_or(false)
}

/// Computes a serverless function's cloud resource ID as its cloud's audit log names it
/// (`getServerlessFunctionCloudResourceId`, `#9780`).
pub fn get_serverless_function_cloud_resource_id(
    function_identifier: Option<&str>,
    cloud_provider: Option<&str>,
    cloud_platform: Option<&str>,
    cloud_region: Option<&str>,
    cloud_account_id: Option<&str>,
) -> Option<String> {
    let name = function_identifier.map(str::trim).unwrap_or_default();
    let platform = normalize_faas_platform(cloud_platform);
    let region = cloud_region
        .map(|r| r.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let account_id = cloud_account_id.map(str::trim).unwrap_or_default();

    if name.is_empty() || region.is_empty() || account_id.is_empty() {
        return None;
    }

    if is_lambda_function(cloud_provider, cloud_platform) {
        let (parsed_name, parsed_account) = read_lambda_function_name(name)?;
        if !parsed_account.is_empty()
            || parsed_name != name
            || account_id.len() != 12
            || !account_id.bytes().all(|b| b.is_ascii_digit())
            || !is_aws_region(&region)
        {
            return None;
        }
        return build_catalog_aws_arn(
            "AWS/Lambda",
            &[("FunctionName".to_string(), parsed_name)],
            &CloudTrailPlace {
                account_id: account_id.to_string(),
                region,
            },
            "AWS::Lambda::Function",
        );
    }

    if platform == "gcp_cloud_functions" {
        let mut labels = BTreeMap::new();
        labels.insert("project_id".to_string(), account_id.to_string());
        labels.insert("region".to_string(), region);
        labels.insert("function_name".to_string(), name.to_string());
        return get_google_monitored_resource_name("cloud_function", &labels);
    }

    None
}

fn attr_str<'a>(attrs: &'a Map<String, Value>, key: &str) -> &'a str {
    attrs
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// Reads `CloudChangeTitleFacts` from a stored change event (`readCloudChangeTitleFacts`).
pub fn read_cloud_change_title_facts(
    title: Option<&str>,
    attributes: &Map<String, Value>,
) -> Option<CloudChangeTitleFacts> {
    let source = attr_str(attributes, "oneuptime.change.source");
    let operation = attr_str(attributes, "oneuptime.cloud.operation");
    if source != "cloud" || operation.is_empty() {
        return None;
    }
    let failed = attr_str(attributes, "oneuptime.change.status") == "failed";
    let resource_name = attr_str(attributes, "oneuptime.cloud.resource_name");
    if !resource_name.is_empty() {
        return Some(CloudChangeTitleFacts {
            operation: operation.to_string(),
            resource: resource_name.to_string(),
            failed,
        });
    }
    let resource = read_resource_from_cloud_change_title(title.unwrap_or_default(), operation)?;
    Some(CloudChangeTitleFacts {
        operation: operation.to_string(),
        resource,
        failed,
    })
}

fn read_resource_from_cloud_change_title(title: &str, operation: &str) -> Option<String> {
    let operation = operation.trim();
    if operation.is_empty() {
        return None;
    }
    let mut rest = title.trim();
    if let Some(after) = rest.strip_prefix("Failed: ") {
        rest = after;
    }
    let rest = rest.strip_prefix(operation)?;
    if rest.is_empty() {
        return Some(String::new());
    }
    rest.strip_prefix(" on ").map(|r| r.trim().to_string())
}

fn describe_aws_health_event_type(code: &str) -> String {
    let mut words: Vec<&str> = code.split('_').filter(|w| !w.is_empty()).collect();
    if words.first() == Some(&"AWS") {
        words.remove(0);
    }
    let Some(service) = words.first().copied() else {
        return code.to_string();
    };
    let mut parts = Vec::with_capacity(words.len());
    parts.push(service.to_string());
    for word in words.iter().skip(1) {
        parts.push(word.to_ascii_lowercase());
    }
    parts.join(" ")
}

fn is_known_health_state(source: &str, state: &str) -> bool {
    match source {
        "aws" => matches!(state, "open" | "closed" | "upcoming"),
        "azure-service" => matches!(state, "Active" | "Resolved"),
        "azure-resource" => matches!(state, "Available" | "Unavailable" | "Degraded" | "Unknown"),
        "gcp" => matches!(state, "active" | "closed"),
        _ => false,
    }
}

/// Reads `CloudHealthTitleFacts` from a stored health change event (`readCloudHealthTitleFacts`).
pub fn read_cloud_health_title_facts(
    title: Option<&str>,
    attributes: &Map<String, Value>,
) -> Option<CloudHealthTitleFacts> {
    if attr_str(attributes, "oneuptime.change.source") != "cloud-health" {
        return None;
    }
    let title = title.unwrap_or_default().trim();
    let prefixes = [
        ("aws", "AWS Health: "),
        ("azure-service", "Azure Service Health: "),
        ("azure-resource", "Azure Resource Health: "),
        ("gcp", "Google Cloud Service Health: "),
    ];
    let (source, rest) = prefixes
        .iter()
        .find_map(|(src, prefix)| title.strip_prefix(prefix).map(|r| (*src, r.trim())))?;
    if rest.is_empty() {
        return None;
    }

    if source == "azure-resource" {
        if let Some((before, after)) = rest.split_once(" → ") {
            let before = before.trim();
            let after = after.trim();
            if is_known_health_state(source, before) && is_known_health_state(source, after) {
                return Some(CloudHealthTitleFacts {
                    source: source.to_string(),
                    event: after.to_string(),
                    status: before.to_string(),
                    aws_event_type_code: None,
                });
            }
        }
        return Some(CloudHealthTitleFacts {
            source: source.to_string(),
            event: rest.to_string(),
            status: String::new(),
            aws_event_type_code: None,
        });
    }

    let mut event = rest;
    let mut status = "";
    if let Some(without_close) = rest.strip_suffix(')') {
        if let Some((head, state)) = without_close.rsplit_once(" (") {
            if !head.is_empty() && is_known_health_state(source, state) {
                event = head.trim();
                status = state;
            }
        }
    }

    let code = attr_str(attributes, "oneuptime.cloud.operation");
    let aws_event_type_code =
        if source == "aws" && !code.is_empty() && describe_aws_health_event_type(code) == event {
            Some(code.to_string())
        } else {
            None
        };

    Some(CloudHealthTitleFacts {
        source: source.to_string(),
        event: event.to_string(),
        status: status.to_string(),
        aws_event_type_code,
    })
}
