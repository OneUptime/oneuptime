//! What an incident or alert a monitor's criteria would open is about besides its monitor, as
//! its create attaches it (`WhoIsToldService.attachResources`, `MonitorResourceContext`), for
//! the owner and label rules that inherit from it:
//!
//! - what the monitor's configuration names (`resolveResourceContextForMonitor`);
//! - what someone linked the monitor to by hand (`resolveLinkedResourcesForMonitor`).
//!
//! Both are read by [`ou_workers::monitor_resources`], as the server's record creation reads
//! them for every incident and alert it opens, so Setup Health says a host's owners own what
//! opens exactly when the record the server creates is linked to that host. Every kind is read
//! as the create reads it; a resolve holds the kinds an owner or label rule inherits from:
//! hosts, Kubernetes clusters, Docker and Podman hosts, and services.
//!
//! Neither path ever fails a resolve: a read that fails links nothing from that path, as the
//! create links nothing and creates the record (Node logs it and goes on).

use super::record_rules::InheritSource;
use crate::state::DomainError;
use ou_workers::monitor_resources::{self, ResolvedResources, ResourceKind};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The kind of resource a source a rule inherits from is, besides the monitor.
fn kind_of(source: InheritSource) -> Option<ResourceKind> {
    Some(match source {
        InheritSource::Monitors => return None,
        InheritSource::Hosts => ResourceKind::Host,
        InheritSource::KubernetesClusters => ResourceKind::KubernetesCluster,
        InheritSource::DockerHosts => ResourceKind::DockerHost,
        InheritSource::PodmanHosts => ResourceKind::PodmanHost,
        InheritSource::Services => ResourceKind::Service,
    })
}

/// The resources a record is about, of each kind a rule inherits from, each once: what the
/// monitor's configuration names, then what it was linked to by hand (`attachResolvedResources`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordResources {
    resolved: ResolvedResources,
}

impl RecordResources {
    /// Its resources of one kind, by id; none for the monitor, which a resolve holds itself.
    pub fn ids(&self, source: InheritSource) -> &[String] {
        kind_of(source).map_or(&[], |kind| self.resolved.ids(kind))
    }

    /// It is about nothing a rule inherits from besides its monitor.
    pub fn is_empty(&self) -> bool {
        InheritSource::ALL
            .into_iter()
            .all(|source| self.ids(source).is_empty())
    }

    /// Everything it is about, of every kind, as the create links it.
    #[cfg(any(test, feature = "testing"))]
    pub fn resolved(&self) -> &ResolvedResources {
        &self.resolved
    }
}

impl From<ResolvedResources> for RecordResources {
    fn from(resolved: ResolvedResources) -> Self {
        Self { resolved }
    }
}

/// What a monitor's configuration names (`resolveResourceContextForMonitor`): its steps on
/// their resources' current values, the identifiers they name, and the project's rows those
/// are. None for a monitor whose configuration names nothing, without a read; none when a
/// lookup fails - linking is no reason to fail what opens.
pub async fn configured_resources(
    pool: &PgPool,
    project: Uuid,
    monitor_id: &str,
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> RecordResources {
    monitor_resources::configured_resources(pool, project, monitor_id, monitor_type, monitor_steps)
        .await
        .into()
}

/// What someone linked the monitor to by hand (`resolveLinkedResourcesForMonitor`, Monitor >
/// Overview > Linked Resources): what a website, API or synthetic monitor watches, which its
/// configuration cannot name. None when the read fails. The network devices it reports on are
/// left out: no rule inherits from them.
pub async fn linked_resources(pool: &PgPool, project: Uuid, monitor_id: &str) -> RecordResources {
    let Ok(monitor) = Uuid::parse_str(monitor_id) else {
        return RecordResources::default();
    };
    match monitor_resources::linked_by_hand(pool, project, monitor).await {
        Ok(linked) => linked.into(),
        Err(error) => {
            tracing::error!(
                "WhoIsTold: could not read the linked resources of monitor {monitor_id}: {error}"
            );
            RecordResources::default()
        }
    }
}

/// What an incident or alert a monitor opens is about besides the monitor, read once per
/// monitor however many records its criteria open (`attachResources`): what its configuration
/// names, then what it was linked to by hand, each once.
#[derive(Debug, Default)]
pub struct ResourcesRead {
    by_monitor: HashMap<String, RecordResources>,
}

impl ResourcesRead {
    /// The resources what `monitor` opens is about, read the first time they are asked for.
    pub async fn of(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        monitor_id: &str,
        monitor_type: &str,
        monitor_steps: Option<&Value>,
    ) -> RecordResources {
        let key = monitor_id.trim().to_lowercase();
        if let Some(known) = self.by_monitor.get(&key) {
            return known.clone();
        }
        let configured =
            configured_resources(pool, project, monitor_id, monitor_type, monitor_steps).await;
        let linked = linked_resources(pool, project, monitor_id).await;
        let mut about = configured.resolved;
        about.merge_all(&linked.resolved);
        let about = RecordResources::from(about);
        self.by_monitor.insert(key, about.clone());
        about
    }
}

/// A source's label table, the column it names a resource by, and the resource's table
/// (`HostLabel`, ... - the `labels` relation the engines read).
fn label_table(source: InheritSource) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match source {
        InheritSource::Monitors => return None,
        InheritSource::Hosts => ("HostLabel", "hostId", "Host"),
        InheritSource::KubernetesClusters => (
            "KubernetesClusterLabel",
            "kubernetesClusterId",
            "KubernetesCluster",
        ),
        InheritSource::DockerHosts => ("DockerHostLabel", "dockerHostId", "DockerHost"),
        InheritSource::PodmanHosts => ("PodmanHostLabel", "podmanHostId", "PodmanHost"),
        InheritSource::Services => ("ServiceLabel", "serviceId", "Service"),
    })
}

/// The table of a source's resources; none for the monitor, which a resolve holds itself.
pub fn resource_table(source: InheritSource) -> Option<&'static str> {
    label_table(source).map(|(_, _, resource_table)| resource_table)
}

/// The labels of a source's resources, each resource's in turn (`readInheritedLabels`, one
/// `findOneById` with its labels per resource): a resource that is gone has none. Whether each
/// is the project's own is the plan's to say.
pub async fn labels_of(
    pool: &PgPool,
    source: InheritSource,
    resources: &[String],
) -> Result<Vec<String>, DomainError> {
    let Some((table, column, resource_table)) = label_table(source) else {
        return Ok(Vec::new());
    };
    let mut labels: Vec<String> = Vec::new();
    for resource in resources {
        let Ok(id) = Uuid::parse_str(resource) else {
            continue;
        };
        let of_resource: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT l."labelId"::text FROM "{table}" l
               JOIN "{resource_table}" r ON r."_id" = l."{column}" AND r."deletedAt" IS NULL
               WHERE l."{column}" = $1
               ORDER BY l."labelId" ASC"#
        )))
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(|error| {
            DomainError::Internal(format!(
                "Who is told could not read the labels of a {resource_table}: {error}"
            ))
        })?;
        labels.extend(of_resource);
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_record_is_about_says_the_kinds_a_rule_inherits_from_and_holds_every_kind() {
        let mut resolved = ResolvedResources::default();
        resolved.merge(ResourceKind::Host, &["h1".to_string()]);
        resolved.merge(ResourceKind::Service, &["s1".to_string()]);
        resolved.merge(ResourceKind::DockerHost, &["d1".to_string()]);
        resolved.merge(ResourceKind::PodmanHost, &["p1".to_string()]);
        resolved.merge(ResourceKind::KubernetesCluster, &["k1".to_string()]);
        let about = RecordResources::from(resolved);
        assert_eq!(about.ids(InheritSource::Hosts), ["h1"]);
        assert_eq!(about.ids(InheritSource::Services), ["s1"]);
        assert_eq!(about.ids(InheritSource::DockerHosts), ["d1"]);
        assert_eq!(about.ids(InheritSource::PodmanHosts), ["p1"]);
        assert_eq!(about.ids(InheritSource::KubernetesClusters), ["k1"]);
        assert!(about.ids(InheritSource::Monitors).is_empty());
        assert!(!about.is_empty());

        // A record about a Ceph cluster alone is about nothing a rule inherits from, and still
        // holds the cluster its create links.
        let mut ceph = ResolvedResources::default();
        ceph.merge(ResourceKind::CephCluster, &["c1".to_string()]);
        let about = RecordResources::from(ceph);
        assert!(about.is_empty());
        assert_eq!(about.resolved().ids(ResourceKind::CephCluster), ["c1"]);
        assert!(RecordResources::default().is_empty());
    }
}
