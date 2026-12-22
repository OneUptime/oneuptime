//! Exact OneUptime records a security case names, linked onto an incident it declares or an alert
//! a playbook pages with (`SecurityConnections.readIncidentLinks`,
//! `SecurityConnectedRecords.resolve`, `SecurityConnectionMatch.ts`).
//!
//! Only **exact** connections among the kinds an incident or alert lists in Affected Resources
//! (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`, `OpenStackCloud`, `NetworkDevice`,
//! `CloudResource`, `Service`) are returned: a possible match (short host name, untyped `Other`
//! entity, private IP address, or address held by multiple records) is never linked.
//!
//! All resolution delegates to the canonical [`crate::security_case_connections`] engine.

use crate::security_case_connections::connections::read_incident_links;
use crate::security_case_connections::match_rules::{
    get_case_connection_window, SECURITY_CONNECTION_MAX_RESOURCES,
};
use crate::security_case_connections::SecurityConnectionKind;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

pub use crate::security_case_connections::match_rules::is_host_name_like;
pub use ou_security::log_parsers::client_address_trust::canonical_address;
pub use ou_security::log_parsers::helpers::{
    get_resource_id_match_key as resource_id_match_key, is_cloud_resource_id_like,
};

/// The most linked records returned (`SECURITY_CONNECTION_MAX_RESOURCES`).
pub const MAX_LINKED_RESOURCES: usize = SECURITY_CONNECTION_MAX_RESOURCES;

/// A kind of OneUptime record an incident or alert can be linked to
/// (`CONNECTION_KIND_AFFECTED_RESOURCES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkedResourceKind {
    Host,
    DockerHost,
    PodmanHost,
    KubernetesCluster,
    OpenStackCloud,
    NetworkDevice,
    CloudResource,
    Service,
}

impl LinkedResourceKind {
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

    /// The relation column on `Incident` and `Alert` (`RECORD_RELATION_COLUMNS`).
    pub const fn relation_column(self) -> &'static str {
        match self.to_connection_kind().affected_resource_relation() {
            Some(column) => column,
            None => "services",
        }
    }

    /// How one record is called in a sentence (`SECURITY_CONNECTION_KIND_NOUNS`).
    pub const fn noun(self) -> &'static str {
        self.to_connection_kind().noun()
    }
}

/// One exact record a case names, ready to be linked onto an `Incident` or `Alert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedCaseResource {
    /// What kind of record it is.
    pub kind: LinkedResourceKind,
    /// Its OneUptime ID.
    pub id: Uuid,
    /// Its display name.
    pub name: String,
}

/// Attaches `linked` onto an `Incident` or `Alert` record map about to be created
/// (`linkRecordToConnectedRecords`).
pub fn apply_linked_resources(record: &mut Map<String, Value>, linked: &[LinkedCaseResource]) {
    let mut by_relation: BTreeMap<&'static str, Vec<Uuid>> = BTreeMap::new();
    for item in linked {
        let ids = by_relation.entry(item.kind.relation_column()).or_default();
        if !ids.contains(&item.id) {
            ids.push(item.id);
        }
    }
    for (relation, ids) in by_relation {
        if !ids.is_empty() {
            let refs: Vec<Value> = ids.into_iter().map(|id| json!({ "_id": id })).collect();
            record.insert(relation.to_string(), Value::Array(refs));
        }
    }
}

/// The first feed item of an incident declared from a security case
/// (`incidentDeclaredFromCaseMarkdown`).
pub fn incident_declared_from_case_markdown(
    case_number: &str,
    case_url: &str,
    linked: &[LinkedCaseResource],
) -> MarkdownText {
    let declared = FeedMarkdown::template(
        &["🛡️ Declared from security case [", "](", ")."],
        &[MarkdownArg::Text(case_number), MarkdownArg::Text(case_url)],
    );
    if linked.is_empty() {
        return declared;
    }
    let items: Vec<MarkdownText> = linked
        .iter()
        .map(|record| {
            FeedMarkdown::template(
                &["", " **", "**"],
                &[
                    MarkdownArg::Text(record.kind.noun()),
                    MarkdownArg::Text(&record.name),
                ],
            )
        })
        .collect();
    let item_args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&item_args, ", ");
    FeedMarkdown::template(
        &["", " Resources affected, as the case names them: ", "."],
        &[
            MarkdownArg::Markdown(&declared),
            MarkdownArg::Markdown(&joined),
        ],
    )
}

/// Reads the exact OneUptime records `case_id` is connected to, among the kinds an incident or
/// alert lists (`SecurityConnections.readIncidentLinks`). Runs as OneUptime (root).
///
/// # Errors
///
/// When the security case row itself cannot be read from Postgres. Enrichment queries that fail
/// log an error and leave out only the kind that failed, matching Node's `Collector.read`.
pub async fn read_case_incident_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Vec<LinkedCaseResource>, String> {
    let records = read_incident_links(pool, clickhouse, project_id, case_id, Utc::now())
        .await
        .map_err(|error| format!("Could not read security case for incident links: {error}"))?;
    Ok(records
        .into_iter()
        .filter_map(|record| {
            let kind = LinkedResourceKind::from_connection_kind(record.kind)?;
            let id = Uuid::parse_str(&record.id).ok()?;
            Some(LinkedCaseResource {
                kind,
                id,
                name: record.name,
            })
        })
        .collect())
}

/// `getCaseConnectionWindow` (`SecurityConnectionMatch.ts`).
pub fn case_connection_window(
    first_detected_at: Option<DateTime<Utc>>,
    last_detected_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let window = get_case_connection_window(first_detected_at, last_detected_at, created_at, now);
    (window.start, window.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_case_connections::match_rules::read_cloud_endpoint_hosts;

    #[test]
    fn canonical_address_and_endpoints_match_node_rules() {
        assert_eq!(
            canonical_address("::ffff:203.0.113.9"),
            Some("203.0.113.9".to_string())
        );
        assert_eq!(
            canonical_address("2001:0DB8::7"),
            Some("2001:db8:0:0:0:0:0:7".to_string())
        );
        let (names, addresses) = read_cloud_endpoint_hosts(Some(&json!([
            "https://Shop.Acme.Example:443/admin",
            "203.0.113.10",
            "127.0.0.1"
        ])));
        assert_eq!(names, vec!["shop.acme.example"]);
        assert_eq!(addresses, vec!["203.0.113.10"]);
    }

    #[test]
    fn incident_declared_from_case_markdown_lists_linked_resources() {
        let empty = incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &[]);
        assert_eq!(
            empty.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1)."
        );

        let linked = vec![
            LinkedCaseResource {
                kind: LinkedResourceKind::Host,
                id: Uuid::new_v4(),
                name: "web-1".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::KubernetesCluster,
                id: Uuid::new_v4(),
                name: "prod-k8s".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::Service,
                id: Uuid::new_v4(),
                name: "checkout".to_string(),
            },
        ];
        let with_links =
            incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &linked);
        assert_eq!(
            with_links.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1). Resources affected, as the case names them: Host **web-1**, Kubernetes cluster **prod-k8s**, Service **checkout**."
        );
    }

    #[test]
    fn apply_linked_resources_deduplicates_per_relation_column() {
        let host_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let mut record = Map::new();
        apply_linked_resources(
            &mut record,
            &[
                LinkedCaseResource {
                    kind: LinkedResourceKind::Host,
                    id: host_id,
                    name: "web-1".to_string(),
                },
                LinkedCaseResource {
                    kind: LinkedResourceKind::Host,
                    id: host_id,
                    name: "web-1".to_string(),
                },
                LinkedCaseResource {
                    kind: LinkedResourceKind::Service,
                    id: svc_id,
                    name: "checkout".to_string(),
                },
            ],
        );
        assert_eq!(record.get("hosts"), Some(&json!([{ "_id": host_id }])));
        assert_eq!(record.get("services"), Some(&json!([{ "_id": svc_id }])));
    }
}
