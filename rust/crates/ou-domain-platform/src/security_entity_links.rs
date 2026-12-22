//! Exact links from security entities and event log sources to OneUptime records,
//! matching Node's `SecurityConnectionMatch.ts`, `SecurityConnectedRecords.ts`, and
//! `SecurityConnections.readEntityLinks` / `SecurityEventAlerting.readMatchAffectedResources`.
//!
//! Every alert and incident opened for a security match (a detection rule firing, a
//! threat-intel hit, or a Data Security issue) is linked to what its entities name
//! **exact**ly (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`, `OpenStackCloud`,
//! `NetworkDevice`, `CloudResource`, `Service`), plus any records the logs behind its
//! events were sent under (`oneuptime.log.resource.*`, `oneuptime.log.cloud.resource_id`).
//! A possible match (a short host name, an untyped value, a private IP, or an IP shared by
//! multiple machines) is never linked, so a guess never attaches an alert or incident to the
//! wrong resource.
//!
//! All resolution delegates to the canonical [`crate::security_case_connections`] engine.

use crate::security_case_connections::connections::read_entity_links as read_connected_entity_links;
use crate::security_case_connections::match_rules::{
    get_event_connection_window, is_log_of_cloud_resource as match_log_of_cloud_resource,
    match_address as match_address_verdict, match_host_name as match_host_name_verdict,
    match_resource_id as match_resource_id_verdict, read_record_addresses_from_str,
    record_reports_address as record_reports_address_opt,
};
use crate::security_case_connections::records::get_log_resource_kind;
use crate::security_case_connections::{
    SecurityConnectionCertainty, SecurityConnectionKind, SecurityConnectionReason,
    SecurityConnectionWindow,
};
use crate::security_protected_addresses::normalize_cloud_host as normalize_cloud_endpoint_host;
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

pub use crate::security_case_connections::connections::MAX_LOG_RESOURCES;
pub use crate::security_case_connections::match_rules::{
    fold_connection_value, get_short_host_name, is_email_like, is_host_name_like,
    read_cloud_endpoint_hosts, MAX_EMAIL_LENGTH, MAX_HOST_NAME_LENGTH, NETWORK_DEVICE_ID_ATTRIBUTE,
    SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES, SECURITY_CONNECTION_MAX_ADDRESSES,
    SECURITY_CONNECTION_MAX_ENTITIES, SECURITY_CONNECTION_MAX_RESOURCES,
    SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE,
    SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
pub use ou_security::log_parsers::client_address_trust::canonical_address;
pub use ou_security::log_parsers::helpers::{
    get_azure_resource_id_key, get_resource_id_match_key, is_cloud_resource_id_like,
    MAX_RESOURCE_ID_LENGTH,
};

/// How sure a connection is (`SecurityConnectionCertainty`).
pub type ConnectionCertainty = SecurityConnectionCertainty;

/// The linkable OneUptime resource kinds (`CONNECTION_KIND_AFFECTED_RESOURCES`),
/// ordered identically to `SECURITY_CONNECTION_KINDS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkableResourceKind {
    /// `Host` -> relation `"hosts"`
    Host,
    /// `DockerHost` -> relation `"dockerHosts"`
    DockerHost,
    /// `PodmanHost` -> relation `"podmanHosts"`
    PodmanHost,
    /// `KubernetesCluster` -> relation `"kubernetesClusters"`
    KubernetesCluster,
    /// `OpenStackCloud` -> relation `"openStackClouds"`
    OpenStackCloud,
    /// `NetworkDevice` -> relation `"networkDevices"`
    NetworkDevice,
    /// `CloudResource` -> relation `"cloudResources"`
    CloudResource,
    /// `Service` -> relation `"services"`
    Service,
}

impl LinkableResourceKind {
    const fn to_connection_kind(self) -> SecurityConnectionKind {
        match self {
            Self::Host => SecurityConnectionKind::Host,
            Self::DockerHost => SecurityConnectionKind::DockerHost,
            Self::PodmanHost => SecurityConnectionKind::PodmanHost,
            Self::KubernetesCluster => SecurityConnectionKind::KubernetesCluster,
            Self::OpenStackCloud => SecurityConnectionKind::OpenStackCloud,
            Self::NetworkDevice => SecurityConnectionKind::NetworkDevice,
            Self::CloudResource => SecurityConnectionKind::CloudResource,
            Self::Service => SecurityConnectionKind::Service,
        }
    }

    const fn from_connection_kind(kind: SecurityConnectionKind) -> Option<Self> {
        match kind {
            SecurityConnectionKind::Host => Some(Self::Host),
            SecurityConnectionKind::DockerHost => Some(Self::DockerHost),
            SecurityConnectionKind::PodmanHost => Some(Self::PodmanHost),
            SecurityConnectionKind::KubernetesCluster => Some(Self::KubernetesCluster),
            SecurityConnectionKind::OpenStackCloud => Some(Self::OpenStackCloud),
            SecurityConnectionKind::NetworkDevice => Some(Self::NetworkDevice),
            SecurityConnectionKind::CloudResource => Some(Self::CloudResource),
            SecurityConnectionKind::Service => Some(Self::Service),
            SecurityConnectionKind::ServerlessFunction
            | SecurityConnectionKind::Monitor
            | SecurityConnectionKind::User
            | SecurityConnectionKind::InventoryItem => None,
        }
    }

    /// Relation column name on `Alert` and `Incident` (`AI_AFFECTED_RESOURCE_KINDS`).
    pub const fn relation_column(self) -> &'static str {
        match self.to_connection_kind().affected_resource_relation() {
            Some(column) => column,
            None => "services",
        }
    }

    /// Maps `ServiceType` stored on a log row to a linkable resource kind (`LOG_RESOURCE_KINDS`).
    pub fn from_log_service_type(service_type: &str) -> Option<Self> {
        get_log_resource_kind(service_type.trim()).and_then(Self::from_connection_kind)
    }
}

/// A matched linkable OneUptime resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedResource {
    /// The resource kind.
    pub kind: LinkableResourceKind,
    /// The resource's UUID.
    pub id: Uuid,
    /// Its display name (used for deterministic ordering).
    pub name: String,
    /// Whether any match for this resource was exact.
    pub certainty: ConnectionCertainty,
}

/// Window of events for reading log-source connections (`SecurityConnectionWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventConnectionWindow {
    /// Window start.
    pub start: DateTime<Utc>,
    /// Window end.
    pub end: DateTime<Utc>,
}

impl EventConnectionWindow {
    /// Half an hour either side of `time`, ending no later than `now` (`getEventConnectionWindow`).
    pub fn around(time: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let window = get_event_connection_window(time, now);
        Self {
            start: window.start,
            end: window.end,
        }
    }
}

/// Whether an event entity name matches a resource name (`matchHostName`).
pub fn match_host_name(
    entity_value: &str,
    entity_type: &str,
    resource_name: &str,
    allow_short_name: bool,
) -> Option<ConnectionCertainty> {
    let verdict = match_host_name_verdict(
        entity_value,
        Some(entity_type),
        Some(resource_name),
        SecurityConnectionReason::HostName,
    )?;
    if !allow_short_name && verdict.reason == SecurityConnectionReason::ShortHostName {
        return None;
    }
    Some(verdict.certainty)
}

/// Whether `entity_value` matches `provider_resource_id` (`matchResourceId`).
pub fn match_resource_id(
    entity_value: &str,
    provider_resource_id: &str,
) -> Option<ConnectionCertainty> {
    match_resource_id_verdict(entity_value, Some(provider_resource_id)).map(|v| v.certainty)
}

/// Whether a stamped `oneuptime.log.cloud.resource_id` belongs to a `CloudResource`
/// (`isLogOfCloudResource`).
pub fn is_log_of_cloud_resource(stamped_id: &str, provider_resource_id: &str) -> bool {
    match_log_of_cloud_resource(stamped_id, Some(provider_resource_id))
}

/// What an address says about the record holding it (`matchAddress`).
pub fn match_address(address: &str, holder_count: usize) -> Option<ConnectionCertainty> {
    match_address_verdict(address, holder_count).map(|v| v.certainty)
}

/// Parses a comma/space-separated list of IP addresses, skipping local ones (`readRecordAddresses`).
pub fn read_record_addresses(text: &str) -> Vec<String> {
    read_record_addresses_from_str(Some(text))
}

/// Whether `record_addresses` contains `address` (`recordReportsAddress`).
pub fn record_reports_address(record_addresses: &str, address: &str) -> bool {
    record_reports_address_opt(Some(record_addresses), address)
}

/// Normalizes a cloud endpoint host (`normalizeCloudHost`).
pub fn normalize_cloud_host(value: &str) -> String {
    normalize_cloud_endpoint_host(value)
}

/// Resolves exact linkable OneUptime records for `entities` (`SecurityConnections.readEntityLinks`).
pub async fn read_entity_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: EventConnectionWindow,
) -> Vec<LinkedResource> {
    let records = read_connected_entity_links(
        pool,
        clickhouse,
        project_id,
        entities,
        SecurityConnectionWindow {
            start: window.start,
            end: window.end,
        },
    )
    .await;
    records
        .into_iter()
        .filter_map(|record| {
            let kind = LinkableResourceKind::from_connection_kind(record.kind)?;
            let id = Uuid::parse_str(&record.id).ok()?;
            Some(LinkedResource {
                kind,
                id,
                name: record.name,
                certainty: record.certainty,
            })
        })
        .collect()
}

/// Merges a match's own `affected_resources` with what its `entities` name exactly
/// (`SecurityEventAlerting.readMatchAffectedResources`), returning the relation columns
/// (`hosts`, `services`, `kubernetesClusters`, ...) ready for `PgService::create_with`.
pub async fn read_match_affected_resources(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    existing: &Map<String, Value>,
    entities: &[SecurityEntity],
    event_window: Option<EventConnectionWindow>,
) -> Map<String, Value> {
    let mut relations: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for (relation, val) in existing {
        let Some(items) = val.as_array() else {
            continue;
        };
        for item in items {
            let raw_id = item
                .get("_id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str);
            if let Some(id) = raw_id.and_then(|s| Uuid::parse_str(s.trim()).ok()) {
                let id_str = id.to_string();
                if seen.insert((relation.clone(), id_str.clone())) {
                    relations.entry(relation.clone()).or_default().push(id_str);
                }
            }
        }
    }

    if !entities.is_empty() {
        let now = Utc::now();
        let window = event_window.unwrap_or_else(|| EventConnectionWindow::around(now, now));
        let linked = read_entity_links(pool, clickhouse, project_id, entities, window).await;
        for record in linked {
            let relation = record.kind.relation_column().to_string();
            let id_str = record.id.to_string();
            if seen.insert((relation.clone(), id_str.clone())) {
                relations.entry(relation).or_default().push(id_str);
            }
        }
    }

    let mut out = Map::new();
    let mut ordered_relations: BTreeSet<String> = BTreeSet::new();
    for (rel, ids) in relations {
        if ids.is_empty() || !ordered_relations.insert(rel.clone()) {
            continue;
        }
        let stubs: Vec<Value> = ids.into_iter().map(|id| json!({ "_id": id })).collect();
        out.insert(rel, Value::Array(stubs));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_signals::entities::{ENTITY_HOST, ENTITY_OTHER};

    #[test]
    fn host_name_matching_distinguishes_exact_from_possible() {
        assert_eq!(
            match_host_name(
                "web-1.acme.internal",
                ENTITY_HOST,
                "WEB-1.acme.internal",
                true
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_host_name("web-1", ENTITY_HOST, "web-1.acme.internal", true),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_host_name("web-1", ENTITY_HOST, "web-1.acme.internal", false),
            None
        );
        assert_eq!(
            match_host_name("web-1", ENTITY_OTHER, "web-1", true),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_host_name("web-1.prod.acme", ENTITY_HOST, "web-1.staging.acme", true),
            None
        );
        assert!(!is_host_name_like("203.0.113.5"));
        assert!(!is_host_name_like("web..acme.internal"));
    }

    #[test]
    fn address_matching_requires_single_public_holder_for_exact() {
        assert_eq!(
            match_address("203.0.113.5", 1),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_address("203.0.113.5", 2),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(
            match_address("10.0.1.5", 1),
            Some(ConnectionCertainty::Possible)
        );
        assert_eq!(match_address("127.0.0.1", 1), None);
        assert_eq!(
            canonical_address("::ffff:203.0.113.5").as_deref(),
            Some("203.0.113.5")
        );
    }

    #[test]
    fn resource_id_matching_obeys_provider_case_rules() {
        // AWS ARN is case-sensitive.
        assert_eq!(
            match_resource_id(
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_resource_id(
                "arn:aws:dynamodb:us-east-1:123456789012:table/Orders",
                "arn:aws:dynamodb:us-east-1:123456789012:table/orders",
            ),
            None
        );
        // Azure resource ID is case-insensitive and strips trailing slashes.
        assert_eq!(
            match_resource_id(
                "/SUBSCRIPTIONS/ABC/resourceGroups/RG/providers/Microsoft.Compute/virtualMachines/vm1/",
                "/subscriptions/abc/resourcegroups/rg/providers/microsoft.compute/virtualmachines/vm1",
            ),
            Some(ConnectionCertainty::Exact)
        );
        // GCP full resource name is case-sensitive.
        assert_eq!(
            match_resource_id(
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
            ),
            Some(ConnectionCertainty::Exact)
        );
        assert_eq!(
            match_resource_id(
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/Web1",
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/web1",
            ),
            None
        );
    }

    #[test]
    fn cloud_endpoints_split_host_names_and_non_local_ips() {
        let val = json!([
            "https://lb.acme.example:443/health",
            "203.0.113.9:8080",
            "127.0.0.1",
            "http://[2001:db8::1]:8443/api"
        ]);
        let (names, addrs) = read_cloud_endpoint_hosts(Some(&val));
        assert_eq!(names, vec!["lb.acme.example"]);
        assert_eq!(addrs, vec!["203.0.113.9", "2001:db8:0:0:0:0:0:1"]);
    }

    #[test]
    fn log_cloud_resource_attribute_uses_canonical_oneuptime_key() {
        assert_eq!(
            SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE,
            "oneuptime.log.cloud.resource_id"
        );
    }
}
