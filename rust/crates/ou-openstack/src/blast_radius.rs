//! WHAT A FAILED PART TAKES WITH IT, AND WHOSE IT IS (Node's `Types/OpenStack/OpenStackBlastRadius.ts`).
//!
//! "What runs on it?" and "whose is it?" are the first two questions when a part of a cloud fails,
//! and OpenStack answers them with several lists joined by hand. The notices, a part's page and an
//! incident read this one answer, so none of them can count differently. The reads it is built from
//! are the server's (`OpenStackResourceService.getBlastRadius`).

use crate::capacity::OrderedMap;
use crate::links::ReachAcrossProducts;
use ou_kubernetes::js_builtins::{locale_compare_default, number_to_string, serialize_number};
pub use ou_markdown::{remove_openstack_reach_from_description, OPENSTACK_REACH_HEADING};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::cmp::Ordering;
use std::collections::HashMap;

/// How many projects a radius names, most affected first (`OPENSTACK_BLAST_RADIUS_PROJECT_LIMIT`).
pub const BLAST_RADIUS_PROJECT_LIMIT: usize = 50;

/// One of a radius's counts (`OpenStackBlastRadiusCount`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Count {
    /// Instances.
    Instance,
    /// Volumes.
    Volume,
    /// Routers.
    Router,
    /// Floating IPs.
    FloatingIp,
    /// Heat stacks.
    Stack,
    /// Magnum clusters.
    ContainerCluster,
    /// Manila shares.
    Share,
    /// Octavia load balancers.
    LoadBalancer,
    /// Trove databases.
    DatabaseInstance,
    /// Designate zones.
    DnsZone,
    /// Swift containers.
    ObjectContainer,
}

/// Every count and what it is called, in the order a description names them
/// (`OPENSTACK_BLAST_RADIUS_COUNTS`).
pub const COUNTS: [(Count, &str, &str, &str); 11] = [
    (Count::Instance, "instanceCount", "instance", "instances"),
    (Count::Volume, "volumeCount", "volume", "volumes"),
    (Count::Router, "routerCount", "router", "routers"),
    (
        Count::FloatingIp,
        "floatingIpCount",
        "floating IP",
        "floating IPs",
    ),
    (Count::Stack, "stackCount", "stack", "stacks"),
    (
        Count::ContainerCluster,
        "containerClusterCount",
        "Kubernetes cluster",
        "Kubernetes clusters",
    ),
    (Count::Share, "shareCount", "share", "shares"),
    (
        Count::LoadBalancer,
        "loadBalancerCount",
        "load balancer",
        "load balancers",
    ),
    (
        Count::DatabaseInstance,
        "databaseInstanceCount",
        "database",
        "databases",
    ),
    (
        Count::ObjectContainer,
        "objectContainerCount",
        "object container",
        "object containers",
    ),
    (Count::DnsZone, "dnsZoneCount", "DNS zone", "DNS zones"),
];

/// What a radius, or one project of it, holds of each kind.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Holdings {
    /// Instances.
    #[serde(default, serialize_with = "serialize_number")]
    pub instance_count: f64,
    /// Volumes.
    #[serde(default, serialize_with = "serialize_number")]
    pub volume_count: f64,
    /// Routers.
    #[serde(default, serialize_with = "serialize_number")]
    pub router_count: f64,
    /// Floating IPs.
    #[serde(default, serialize_with = "serialize_number")]
    pub floating_ip_count: f64,
    /// Heat stacks.
    #[serde(default, serialize_with = "serialize_number")]
    pub stack_count: f64,
    /// Magnum clusters.
    #[serde(default, serialize_with = "serialize_number")]
    pub container_cluster_count: f64,
    /// Manila shares.
    #[serde(default, serialize_with = "serialize_number")]
    pub share_count: f64,
    /// Octavia load balancers.
    #[serde(default, serialize_with = "serialize_number")]
    pub load_balancer_count: f64,
    /// Trove databases.
    #[serde(default, serialize_with = "serialize_number")]
    pub database_instance_count: f64,
    /// Designate zones.
    #[serde(default, serialize_with = "serialize_number")]
    pub dns_zone_count: f64,
    /// Swift containers.
    #[serde(default, serialize_with = "serialize_number")]
    pub object_container_count: f64,
}

impl Holdings {
    /// `holdings[count]`.
    pub fn get(&self, count: Count) -> f64 {
        match count {
            Count::Instance => self.instance_count,
            Count::Volume => self.volume_count,
            Count::Router => self.router_count,
            Count::FloatingIp => self.floating_ip_count,
            Count::Stack => self.stack_count,
            Count::ContainerCluster => self.container_cluster_count,
            Count::Share => self.share_count,
            Count::LoadBalancer => self.load_balancer_count,
            Count::DatabaseInstance => self.database_instance_count,
            Count::DnsZone => self.dns_zone_count,
            Count::ObjectContainer => self.object_container_count,
        }
    }

    /// `holdings[count] += amount`.
    pub fn add(&mut self, count: Count, amount: f64) {
        let slot = match count {
            Count::Instance => &mut self.instance_count,
            Count::Volume => &mut self.volume_count,
            Count::Router => &mut self.router_count,
            Count::FloatingIp => &mut self.floating_ip_count,
            Count::Stack => &mut self.stack_count,
            Count::ContainerCluster => &mut self.container_cluster_count,
            Count::Share => &mut self.share_count,
            Count::LoadBalancer => &mut self.load_balancer_count,
            Count::DatabaseInstance => &mut self.database_instance_count,
            Count::DnsZone => &mut self.dns_zone_count,
            Count::ObjectContainer => &mut self.object_container_count,
        };
        *slot += amount;
    }

    /// How much of everything it holds, as a project's place among the most affected is ranked.
    fn reach(&self) -> f64 {
        COUNTS
            .iter()
            .fold(0.0, |total, (count, ..)| total + self.get(*count))
    }
}

/// Some of the counts, each with its amount, in the order a description names them: what a radius
/// holds of no project, and what a notice says a project holds on the part.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SomeHoldings(pub Vec<(Count, f64)>);

impl Serialize for SomeHoldings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Number(f64);
        impl Serialize for Number {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serialize_number(&self.0, serializer)
            }
        }
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (count, amount) in &self.0 {
            let key = COUNTS
                .iter()
                .find(|(known, ..)| known == count)
                .map_or("", |(_, key, ..)| *key);
            map.serialize_entry(key, &Number(*amount))?;
        }
        map.end()
    }
}

/// One project a part reaches (`OpenStackBlastRadiusProject`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRadiusProject {
    /// Keystone's ID, because a project can be renamed.
    pub project_id: String,
    /// Its name, when the inventory holds its project row.
    #[serde(default)]
    pub name: Option<String>,
    /// Its domain, when the inventory holds its project row and that row says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_id: Option<String>,
    /// What it holds on the part.
    #[serde(flatten)]
    pub holdings: Holdings,
}

impl BlastRadiusProject {
    /// `holdingsOf`: the counts it holds anything of.
    pub fn some_holdings(&self) -> SomeHoldings {
        SomeHoldings(
            COUNTS
                .iter()
                .map(|(count, ..)| (*count, self.holdings.get(*count)))
                .filter(|(_, amount)| *amount > 0.0)
                .collect(),
        )
    }
}

/// One owning or carried resource named on a blast radius (`OpenStackBlastRadiusOwner`):
/// a Heat stack, a Magnum cluster, an Octavia amphora, or an Octavia load balancer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRadiusOwner {
    /// Its `OpenStackResourceKind`.
    pub kind: String,
    /// Its `externalId`.
    pub external_id: String,
    /// Its display name, when known.
    #[serde(default)]
    pub name: Option<String>,
    /// Its status, when known.
    #[serde(default)]
    pub status: Option<String>,
}

/// What a failed part takes with it (`OpenStackBlastRadius`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRadius {
    /// What it holds, of every project and none.
    #[serde(flatten)]
    pub holdings: Holdings,
    /// The real number of projects, which `projects` can be shorter than.
    #[serde(default, serialize_with = "serialize_number")]
    pub project_count: f64,
    /// Most affected first, at most [`BLAST_RADIUS_PROJECT_LIMIT`] of them.
    #[serde(default)]
    pub projects: Vec<BlastRadiusProject>,
    /// All of them, past the cap, when asked for: a notice has to find one project among them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_project: Option<Vec<BlastRadiusProject>>,
    /// False when what was collected cannot say.
    #[serde(default)]
    pub is_known: bool,
    /// What it takes with it beyond the cloud (hosts, Kubernetes nodes/clusters, services, and
    /// hypervisor instances).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub across_products: Option<ReachAcrossProducts>,
    /// What a failed part belongs to (Magnum cluster of a stack/instance, Heat stack of a cluster/instance/volume).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub belongs_to: Option<Vec<BlastRadiusOwner>>,
    /// Magnum clusters with a server on this hypervisor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magnum_clusters: Option<Vec<BlastRadiusOwner>>,
    /// Amphorae sitting on this hypervisor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amphorae: Option<Vec<BlastRadiusOwner>>,
    /// Load balancers carried by those amphorae.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_balancers: Option<Vec<BlastRadiusOwner>>,
}

impl BlastRadius {
    /// `getEmptyOpenStackBlastRadius`.
    pub fn empty(is_known: bool) -> Self {
        Self {
            is_known,
            ..Self::default()
        }
    }

    /// `radius.everyProject || radius.projects`: every project it names.
    pub fn every_named_project(&self) -> &[BlastRadiusProject] {
        self.every_project.as_deref().unwrap_or(&self.projects)
    }
}

/// One count of a radius, by project: what each of the part's projects holds of one kind
/// (`counts[number]` of `buildOpenStackBlastRadius`). A project of `None` is one the inventory
/// names no project of.
pub type CountByProject = (Count, Vec<(Option<String>, f64)>);

/// `buildOpenStackBlastRadius`: a radius from each kind of thing's counts per project. A project
/// with no ID in the inventory cannot be told to anyone, so it counts towards the totals and is not
/// named.
pub fn build_blast_radius(
    counts: &[CountByProject],
    project_names: &HashMap<String, String>,
    project_domains: &HashMap<String, String>,
    is_known: bool,
    include_every_project: bool,
) -> BlastRadius {
    let mut radius = BlastRadius::empty(is_known);
    let mut projects: OrderedMap<BlastRadiusProject> = OrderedMap::default();
    for (count, by_project) in counts {
        for (project_id, amount) in by_project {
            radius.holdings.add(*count, *amount);
            let Some(project_id) = project_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            let project = projects.entry_or(project_id, || BlastRadiusProject {
                project_id: project_id.to_string(),
                name: project_names
                    .get(project_id)
                    .filter(|name| !name.is_empty())
                    .cloned(),
                domain_id: project_domains
                    .get(project_id)
                    .filter(|domain| !domain.is_empty())
                    .cloned(),
                holdings: Holdings::default(),
            });
            project.holdings.add(*count, *amount);
        }
    }
    let projects = projects.into_values();
    radius.project_count = projects.len() as f64;
    if include_every_project {
        radius.every_project = Some(projects.clone());
    }
    let mut ranked = projects;
    ranked.sort_by(|first, second| {
        let difference = second.holdings.reach() - first.holdings.reach();
        if difference < 0.0 {
            Ordering::Less
        } else if difference > 0.0 {
            Ordering::Greater
        } else {
            locale_compare_default(&first.project_id, &second.project_id)
        }
    });
    ranked.truncate(BLAST_RADIUS_PROJECT_LIMIT);
    radius.projects = ranked;
    radius
}

/// `mergeOpenStackBlastRadii`: what several parts take with them, as one. A project on two hosts
/// of a zone is one project, holding what it holds on both. Known only when every part's reach is.
pub fn merge_blast_radii(radii: &[BlastRadius]) -> BlastRadius {
    let mut counts: Vec<CountByProject> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut domains: HashMap<String, String> = HashMap::new();
    for radius in radii {
        for (count, ..) in COUNTS {
            let mut by_project: Vec<(Option<String>, f64)> = radius
                .every_named_project()
                .iter()
                .map(|project| {
                    (
                        Some(project.project_id.clone()),
                        project.holdings.get(count),
                    )
                })
                .collect();
            // What a radius counted of no project, or past what it names, stays in the total.
            let named = by_project
                .iter()
                .fold(0.0, |total, (_, amount)| total + amount);
            if radius.holdings.get(count) > named {
                by_project.push((None, radius.holdings.get(count) - named));
            }
            counts.push((count, by_project));
        }
        for project in radius.every_named_project() {
            if let Some(name) = project.name.as_deref().filter(|name| !name.is_empty()) {
                names.insert(project.project_id.clone(), name.to_string());
            }
            if let Some(domain) = project
                .domain_id
                .as_deref()
                .filter(|domain| !domain.is_empty())
            {
                domains.insert(project.project_id.clone(), domain.to_string());
            }
        }
    }
    build_blast_radius(
        &counts,
        &names,
        &domains,
        radii.iter().all(|radius| radius.is_known),
        true,
    )
}

/// `isOpenStackBlastRadiusEmpty`.
pub fn is_blast_radius_empty(radius: &BlastRadius) -> bool {
    COUNTS
        .iter()
        .all(|(count, ..)| radius.holdings.get(*count) == 0.0)
}

/// `countOf`: "3 instances", "1 instance".
fn count_of(count: f64, one: &str, other: &str) -> String {
    format!(
        "{} {}",
        number_to_string(count),
        if count == 1.0 { one } else { other }
    )
}

/// `describeOpenStackBlastRadiusCounts`: "42 instances, 3 volumes".
pub fn describe_holdings(holdings: &Holdings) -> String {
    COUNTS
        .iter()
        .filter(|(count, ..)| holdings.get(*count) > 0.0)
        .map(|(count, _, one, other)| count_of(holdings.get(*count), one, other))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `describeOpenStackBlastRadius`: "42 instances, 3 volumes in 7 projects".
pub fn describe_blast_radius(radius: &BlastRadius) -> String {
    let things = describe_holdings(&radius.holdings);
    if things.is_empty() {
        return things;
    }
    if radius.project_count > 0.0 {
        format!(
            "{things} in {}",
            count_of(radius.project_count, "project", "projects")
        )
    } else {
        things
    }
}
