//! WHAT IN THE REST OF ONEUPTIME IS WHICH PART OF A CLOUD (pure parts of Node's
//! `Types/OpenStack/OpenStackLinks.ts` and `OpenStackInstanceMetrics.ts` instance-id matchers).
//!
//! No link is made on a guess: a name that matches two parts links to neither.

use ou_kubernetes::js_builtins::{number_to_string, trim};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum entries named in each across-products list (`OPENSTACK_REACH_LIST_LIMIT`).
pub const OPENSTACK_REACH_LIST_LIMIT: usize = 50;

/// Maximum hostname length allowed by DNS (`OPENSTACK_HOST_NAME_MAX_LENGTH`).
const HOST_NAME_MAX_LENGTH: usize = 255;

/// Maximum `spec.providerID` length accepted (`OPENSTACK_PROVIDER_ID_MAX_LENGTH`).
const PROVIDER_ID_MAX_LENGTH: usize = 512;

/// Magnum Heat driver server roles (`OPENSTACK_MAGNUM_SERVER_ROLES`).
const MAGNUM_SERVER_ROLES: [&str; 3] = ["master", "node", "minion"];

/// How far past what a cluster was asked for the numbers of its servers are looked for: a server
/// keeps its number when another goes, so a cluster scaled down and up again holds higher ones
/// (`OPENSTACK_MAGNUM_SERVER_NUMBERS_PAST_COUNT`).
const MAGNUM_SERVER_NUMBERS_PAST_COUNT: u16 = 20;

/// Kubernetes itself says that a cluster should not pass this many nodes
/// (`OPENSTACK_MAGNUM_SERVER_NUMBERS_READ`).
const MAGNUM_SERVER_NUMBERS_READ: u16 = 5_000;

/// Generic hostnames that name no machine in particular (`NAMES_OF_NO_MACHINE_IN_PARTICULAR`).
const NAMES_OF_NO_MACHINE_IN_PARTICULAR: [&str; 6] = [
    "localhost",
    "localhost.localdomain",
    "localhost6",
    "localhost6.localdomain6",
    "ip6-localhost",
    "ip6-loopback",
];

/// An instance a hypervisor's failure takes with it (`OpenStackLinkedInstance`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedInstance {
    /// Instance UUID (`externalId`).
    pub id: String,
    /// Display name, when known.
    pub name: Option<String>,
}

/// A monitored Host linked to an OpenStack hypervisor or guest instance (`OpenStackLinkedHost`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedHost {
    /// OneUptime `Host._id`.
    pub id: String,
    /// Display name or `hostIdentifier`.
    pub name: String,
    /// True when this Host is the hypervisor itself rather than a guest instance on it.
    pub is_hypervisor: bool,
}

/// A Kubernetes node running on an OpenStack instance (`OpenStackLinkedKubernetesNode`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedKubernetesNode {
    /// OneUptime `KubernetesCluster._id`.
    pub cluster_id: String,
    /// Cluster name.
    pub cluster_name: String,
    /// Kubernetes node name.
    pub node_name: String,
    /// Lowercase OpenStack instance UUID.
    pub instance_id: String,
}

/// Summary of one Kubernetes cluster reached through its nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedKubernetesCluster {
    /// OneUptime `KubernetesCluster._id`.
    pub id: String,
    /// Cluster name.
    pub name: String,
    /// How many of the cluster's nodes sit on this part.
    pub node_count: usize,
}

/// A OneUptime Service running on linked hosts or Kubernetes nodes (`OpenStackLinkedService`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedService {
    /// OneUptime `Service._id`.
    pub id: String,
    /// Service name.
    pub name: String,
}

/// What a failed OpenStack part reaches beyond the cloud (`OpenStackReachAcrossProducts`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReachAcrossProducts {
    /// Total instances on this hypervisor (present on hypervisor reach, absent on instance reach).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_count: Option<usize>,
    /// Named instances (capped at `OPENSTACK_REACH_LIST_LIMIT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<Vec<LinkedInstance>>,
    /// Total linked Hosts (hypervisor + guests).
    #[serde(default)]
    pub host_count: usize,
    /// Named Hosts (capped at `OPENSTACK_REACH_LIST_LIMIT`).
    #[serde(default)]
    pub hosts: Vec<LinkedHost>,
    /// Total linked Kubernetes nodes.
    #[serde(default)]
    pub kubernetes_node_count: usize,
    /// Named Kubernetes nodes (capped at `OPENSTACK_REACH_LIST_LIMIT`).
    #[serde(default)]
    pub kubernetes_nodes: Vec<LinkedKubernetesNode>,
    /// Kubernetes clusters those nodes belong to, most nodes first.
    #[serde(default)]
    pub kubernetes_clusters: Vec<LinkedKubernetesCluster>,
    /// Total linked Services.
    #[serde(default)]
    pub service_count: usize,
    /// Named Services (capped at `OPENSTACK_REACH_LIST_LIMIT`).
    #[serde(default)]
    pub services: Vec<LinkedService>,
}

/// `isOpenStackReachEmpty`: instances are part of the cloud rather than beyond it, so only
/// hosts, Kubernetes nodes, and services count toward whether cross-product reach is empty.
pub fn is_reach_across_products_empty(reach: &ReachAcrossProducts) -> bool {
    reach.host_count == 0 && reach.kubernetes_node_count == 0 && reach.service_count == 0
}

fn count_of(count: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        number_to_string(count as f64),
        if count == 1 { one } else { many }
    )
}

/// `describeOpenStackReachAcrossProducts`: "1 host, 2 Kubernetes nodes in 1 cluster, 3 services".
pub fn describe_reach_across_products(reach: &ReachAcrossProducts) -> String {
    let mut parts = Vec::new();
    if reach.host_count > 0 {
        parts.push(count_of(reach.host_count, "host", "hosts"));
    }
    if reach.kubernetes_node_count > 0 {
        parts.push(format!(
            "{} in {}",
            count_of(
                reach.kubernetes_node_count,
                "Kubernetes node",
                "Kubernetes nodes"
            ),
            count_of(reach.kubernetes_clusters.len(), "cluster", "clusters"),
        ));
    }
    if reach.service_count > 0 {
        parts.push(count_of(reach.service_count, "service", "services"));
    }
    parts.join(", ")
}

/// `getOnlyOpenStackMatch`: the single match, or `None` when zero or ambiguous.
pub fn only_match<T>(mut matches: Vec<T>) -> Option<T> {
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

/// `getOpenStackStackNameOfServer`: Heat stack name encoded by Magnum's Heat driver
/// (`<stack>-master-<n>`, `<stack>-node-<n>`, `<stack>-minion-<n>`).
pub fn stack_name_of_server(server_name: Option<&str>) -> Option<String> {
    let name = server_name.unwrap_or("");
    let before_number = name.rfind('-')?;
    if before_number == 0 {
        return None;
    }
    let digits = &name[before_number + 1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = &name[..before_number];
    let before_role = prefix.rfind('-')?;
    if before_role == 0 {
        return None;
    }
    let role = &prefix[before_role + 1..];
    if !MAGNUM_SERVER_ROLES.contains(&role) {
        return None;
    }
    Some(prefix[..before_role].to_string())
}

/// `getOpenStackServerNamesOfStack`: the names a stack's servers can have, so that a read can ask
/// for them by name instead of walking every instance of a cloud. The counts are the ones Magnum
/// says the cluster was asked for.
pub fn server_names_of_stack(
    stack_name: &str,
    master_count: Option<f64>,
    node_count: Option<f64>,
) -> Vec<String> {
    let numbers = |count: Option<f64>| {
        let most = f64::from(MAGNUM_SERVER_NUMBERS_READ - MAGNUM_SERVER_NUMBERS_PAST_COUNT);
        // Rounds down, and a count that is none is 0.
        let asked_for = count.unwrap_or(0.0).clamp(0.0, most) as u16;
        0..asked_for + MAGNUM_SERVER_NUMBERS_PAST_COUNT
    };
    MAGNUM_SERVER_ROLES
        .into_iter()
        .flat_map(|role| {
            let count = if role == "master" {
                master_count
            } else {
                node_count
            };
            numbers(count).map(move |number| format!("{stack_name}-{role}-{number}"))
        })
        .collect()
}

/// An instance that a Kubernetes node says it is (`OpenStackServerOfNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerOfNode {
    /// The instance's UUID.
    pub instance_id: String,
    /// The cloud that holds it.
    pub cloud_id: String,
    /// Its region.
    pub region_name: Option<String>,
    /// Its name, which says which stack built it.
    pub name: Option<String>,
}

/// A Magnum cluster, and the stack that built it (`OpenStackMagnumClusterOfStack`).
#[derive(Debug, Clone, PartialEq)]
pub struct MagnumCluster {
    /// The cloud it is in.
    pub cloud_id: String,
    /// Its region.
    pub region_name: Option<String>,
    /// Magnum's UUID of it.
    pub external_id: String,
    /// The name of the Heat stack that built it.
    pub stack_name: String,
    /// Its name.
    pub name: Option<String>,
    /// What Magnum says of it.
    pub status: Option<String>,
    /// How many masters it was asked for.
    pub master_count: Option<f64>,
    /// How many other nodes it was asked for.
    pub node_count: Option<f64>,
}

/// `getOpenStackMagnumClusterOfServers`: the one Magnum cluster these servers say they are, or
/// nothing. A UUID that two clouds hold is a copy of a cloud, which cannot be told apart, so that
/// server says nothing.
pub fn magnum_cluster_of_servers(
    servers: &[ServerOfNode],
    clusters: Vec<MagnumCluster>,
) -> Option<MagnumCluster> {
    let mut times_held: BTreeMap<&str, usize> = BTreeMap::new();
    for server in servers {
        *times_held.entry(&server.instance_id).or_default() += 1;
    }
    let region = |name: &Option<String>| name.clone().filter(|name| !name.is_empty());
    let built_by: BTreeSet<(&str, Option<String>, String)> = servers
        .iter()
        .filter(|server| times_held.get(server.instance_id.as_str()) == Some(&1))
        .filter_map(|server| {
            let stack_name = stack_name_of_server(server.name.as_deref())?;
            Some((
                server.cloud_id.as_str(),
                region(&server.region_name),
                stack_name,
            ))
        })
        .collect();
    only_match(
        clusters
            .into_iter()
            .filter(|cluster| {
                built_by.contains(&(
                    cluster.cloud_id.as_str(),
                    region(&cluster.region_name),
                    cluster.stack_name.clone(),
                ))
            })
            .collect(),
    )
}

fn is_address(name: &str) -> bool {
    if name.contains(':') {
        return true;
    }
    name.bytes().all(|b| b == b'.' || b.is_ascii_digit())
}

fn to_host_name(name: Option<&str>) -> String {
    let lower = trim(name.unwrap_or("")).to_lowercase();
    if lower.len() > HOST_NAME_MAX_LENGTH
        || NAMES_OF_NO_MACHINE_IN_PARTICULAR.contains(&lower.as_str())
    {
        String::new()
    } else {
        lower
    }
}

/// `isOpenStackHostNameMatch`: whether a host's name and a hypervisor's name are one machine.
pub fn is_host_name_match(first: Option<&str>, second: Option<&str>) -> bool {
    let first = to_host_name(first);
    let second = to_host_name(second);
    if first.is_empty() || second.is_empty() {
        return false;
    }
    if first == second {
        return true;
    }
    if is_address(&first) || is_address(&second) {
        return false;
    }
    let first_has_dot = first.contains('.');
    let second_has_dot = second.contains('.');
    if first_has_dot == second_has_dot {
        return false;
    }
    if first_has_dot {
        first.starts_with(&format!("{second}."))
    } else {
        second.starts_with(&format!("{first}."))
    }
}

/// `OpenStackHostNameForms`: exact lowercase candidates plus optional `<short>.%` domain prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostNameForms {
    /// Lowercase exact candidates.
    pub names: Vec<String>,
    /// Lowercase short name when any `<this>.<domain>` matches too.
    pub any_domain_of: Option<String>,
}

/// `getOpenStackHostNameForms`.
pub fn host_name_forms(name: Option<&str>) -> HostNameForms {
    let lower = to_host_name(name);
    if lower.is_empty() {
        return HostNameForms {
            names: Vec::new(),
            any_domain_of: None,
        };
    }
    if is_address(&lower) {
        return HostNameForms {
            names: vec![lower],
            any_domain_of: None,
        };
    }
    match lower.find('.') {
        None => HostNameForms {
            names: vec![lower.clone()],
            any_domain_of: Some(lower),
        },
        Some(dot) => {
            let short = &lower[..dot];
            let names = if short.is_empty() {
                vec![lower]
            } else {
                vec![lower.clone(), short.to_string()]
            };
            HostNameForms {
                names,
                any_domain_of: None,
            }
        }
    }
}

fn is_uuid_36(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

/// `isOpenStackInstanceId`: exact 36-char UUID.
pub fn is_instance_id(value: Option<&str>) -> bool {
    value.is_some_and(is_uuid_36)
}

/// `getOpenStackInstanceIdOfProviderId`: extracts lowercase instance UUID from
/// `openstack:///<uuid>` or `openstack://<region>/<uuid>`.
pub fn instance_id_of_provider_id(provider_id: Option<&str>) -> Option<String> {
    let value = trim(provider_id.unwrap_or(""));
    if value.len() > PROVIDER_ID_MAX_LENGTH {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let rest = lower.strip_prefix("openstack://")?;
    let slash = rest.find('/')?;
    let tail = &rest[slash + 1..];
    if is_uuid_36(tail) {
        Some(tail.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_name_and_provider_id_match_node() {
        assert_eq!(
            stack_name_of_server(Some("k8s-prod-abc123-node-0")).as_deref(),
            Some("k8s-prod-abc123")
        );
        assert_eq!(
            stack_name_of_server(Some("k8s-prod-master-2")).as_deref(),
            Some("k8s-prod")
        );
        assert_eq!(stack_name_of_server(Some("plain-vm-0")), None);
        assert_eq!(
            instance_id_of_provider_id(Some("openstack:///11111111-2222-3333-4444-555555555555"))
                .as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(
            instance_id_of_provider_id(Some(
                "openstack://RegionOne/AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE"
            ))
            .as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(
            instance_id_of_provider_id(Some("aws:///us-east-1a/i-123")),
            None
        );
    }

    #[test]
    fn host_name_matching_matches_node() {
        assert!(is_host_name_match(
            Some("compute-01"),
            Some("compute-01.example.internal")
        ));
        assert!(!is_host_name_match(
            Some("compute-01.a"),
            Some("compute-01.b")
        ));
        assert!(!is_host_name_match(Some("localhost"), Some("localhost")));
        assert!(!is_host_name_match(Some("10.0.0.1"), Some("10.0.0.10")));
        assert_eq!(
            host_name_forms(Some("compute-01")),
            HostNameForms {
                names: vec!["compute-01".to_string()],
                any_domain_of: Some("compute-01".to_string()),
            }
        );
        assert_eq!(
            host_name_forms(Some("compute-01.example.internal")),
            HostNameForms {
                names: vec![
                    "compute-01.example.internal".to_string(),
                    "compute-01".to_string(),
                ],
                any_domain_of: None,
            }
        );
    }

    #[test]
    fn describe_reach_across_products_matches_node() {
        let reach = ReachAcrossProducts {
            host_count: 1,
            kubernetes_node_count: 2,
            kubernetes_clusters: vec![LinkedKubernetesCluster {
                id: "c1".to_string(),
                name: "prod-k8s".to_string(),
                node_count: 2,
            }],
            service_count: 3,
            ..ReachAcrossProducts::default()
        };
        assert!(!is_reach_across_products_empty(&reach));
        assert_eq!(
            describe_reach_across_products(&reach),
            "1 host, 2 Kubernetes nodes in 1 cluster, 3 services"
        );
    }

    #[test]
    fn covers_only_match_stack_names_host_forms_and_provider_ids() {
        assert_eq!(only_match(vec![42]), Some(42));
        assert_eq!(only_match::<i32>(vec![]), None);
        assert_eq!(only_match(vec![1, 2]), None);

        assert_eq!(stack_name_of_server(Some("-0")), None);
        assert_eq!(stack_name_of_server(Some("cluster-node-abc")), None);
        assert_eq!(stack_name_of_server(Some("-node-0")), None);
        assert_eq!(stack_name_of_server(Some("cluster-other-0")), None);
        assert_eq!(
            stack_name_of_server(Some("my-k8s-master-0")).as_deref(),
            Some("my-k8s")
        );

        assert!(is_host_name_match(Some("compute-1"), Some("compute-1")));
        assert!(is_host_name_match(
            Some("compute-1.local"),
            Some("compute-1")
        ));
        assert!(!is_host_name_match(
            Some("2001:db8::1"),
            Some("2001:db8::2")
        ));
        assert!(!is_host_name_match(Some("localhost"), Some("localhost")));

        assert_eq!(
            host_name_forms(Some("localhost")),
            HostNameForms {
                names: Vec::new(),
                any_domain_of: None,
            }
        );
        assert_eq!(
            host_name_forms(Some("10.0.0.5")),
            HostNameForms {
                names: vec!["10.0.0.5".to_string()],
                any_domain_of: None,
            }
        );
        assert_eq!(
            host_name_forms(Some(".leading")),
            HostNameForms {
                names: vec![".leading".to_string()],
                any_domain_of: None,
            }
        );

        let uuid = "12345678-1234-4234-8234-1234567890ab";
        assert!(is_instance_id(Some(uuid)));
        assert!(!is_instance_id(Some("not-a-uuid")));
        assert_eq!(
            instance_id_of_provider_id(Some("openstack:///12345678-1234-4234-8234-1234567890AB"))
                .as_deref(),
            Some(uuid)
        );
        assert_eq!(
            instance_id_of_provider_id(Some("openstack:///bad-id")),
            None
        );
        assert_eq!(
            instance_id_of_provider_id(Some(&"a".repeat(PROVIDER_ID_MAX_LENGTH + 1))),
            None
        );
    }

    #[test]
    fn the_servers_of_a_stack_are_asked_for_by_every_name_they_can_have() {
        let names = server_names_of_stack("shop-x7", Some(3.0), Some(2.9));
        assert_eq!(names.len(), 23 + 22 + 22);
        for name in ["shop-x7-master-0", "shop-x7-node-0", "shop-x7-minion-21"] {
            assert!(names.iter().any(|one| one == name), "{name}");
        }
        // Each is a name of that stack, which is what the other end reads it back as.
        assert!(names
            .iter()
            .all(|name| stack_name_of_server(Some(name)).as_deref() == Some("shop-x7")));
        // Neither a cluster that does not say its size nor one that says nonsense asks for all.
        assert_eq!(server_names_of_stack("a", None, Some(-4.0)).len(), 60);
        assert_eq!(server_names_of_stack("a", Some(f64::NAN), None).len(), 60);
        assert_eq!(server_names_of_stack("a", Some(1e9), None).len(), 5_040);
    }

    #[test]
    fn servers_say_which_magnum_cluster_they_are_and_nothing_on_a_guess() {
        let server =
            |instance_id: &str, cloud_id: &str, region: Option<&str>, name: &str| ServerOfNode {
                instance_id: instance_id.to_string(),
                cloud_id: cloud_id.to_string(),
                region_name: region.map(str::to_string),
                name: Some(name.to_string()),
            };
        let cluster =
            |external_id: &str, cloud_id: &str, region: Option<&str>, stack: &str| MagnumCluster {
                cloud_id: cloud_id.to_string(),
                region_name: region.map(str::to_string),
                external_id: external_id.to_string(),
                stack_name: stack.to_string(),
                name: None,
                status: None,
                master_count: None,
                node_count: None,
            };
        let of = |servers: &[ServerOfNode], clusters: &[MagnumCluster]| {
            magnum_cluster_of_servers(servers, clusters.to_vec()).map(|found| found.external_id)
        };
        let shop = cluster("shop", "lab", Some("one"), "shop-x7");
        let stock = cluster("stock", "lab", Some("one"), "stock-y8");
        let nodes = [
            server("i-1", "lab", Some("one"), "shop-x7-master-0"),
            server("i-2", "lab", Some("one"), "shop-x7-node-0"),
            // A machine joined by hand says nothing either way.
            server("i-3", "lab", Some("one"), "gpu-box"),
        ];
        let both = [shop.clone(), stock.clone()];
        assert_eq!(of(&nodes, &both).as_deref(), Some("shop"));

        // A server of a second cluster, and a stack of the name in another region or cloud.
        let mut mixed = nodes.to_vec();
        mixed.push(server("i-4", "lab", Some("one"), "stock-y8-node-0"));
        assert_eq!(of(&mixed, &both), None);
        let elsewhere = [
            cluster("two", "lab", Some("two"), "shop-x7"),
            cluster("other", "copy", Some("one"), "shop-x7"),
        ];
        assert_eq!(of(&nodes, &elsewhere), None);

        // Two clouds hold the instance: it could be either.
        let held_twice = [
            server("i-1", "lab", Some("one"), "shop-x7-master-0"),
            server("i-1", "copy", Some("one"), "shop-x7-master-0"),
        ];
        assert_eq!(of(&held_twice, &both), None);
        // No region is no region, however it is written.
        let nowhere = [server("i-1", "lab", None, "shop-x7-node-1")];
        assert_eq!(
            of(&nowhere, &[cluster("shop", "lab", Some(""), "shop-x7")]).as_deref(),
            Some("shop")
        );
        assert_eq!(of(&[], &both), None);
    }
}
