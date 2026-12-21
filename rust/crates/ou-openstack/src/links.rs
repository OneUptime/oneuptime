//! WHAT IN THE REST OF ONEUPTIME IS WHICH PART OF A CLOUD (pure parts of Node's
//! `Types/OpenStack/OpenStackLinks.ts` and `OpenStackInstanceMetrics.ts` instance-id matchers).
//!
//! No link is made on a guess: a name that matches two parts links to neither.

use ou_kubernetes::js_builtins::{number_to_string, trim};
use serde::{Deserialize, Serialize};

/// Maximum entries named in each across-products list (`OPENSTACK_REACH_LIST_LIMIT`).
pub const OPENSTACK_REACH_LIST_LIMIT: usize = 50;

/// Maximum hostname length allowed by DNS (`OPENSTACK_HOST_NAME_MAX_LENGTH`).
const HOST_NAME_MAX_LENGTH: usize = 255;

/// Maximum `spec.providerID` length accepted (`OPENSTACK_PROVIDER_ID_MAX_LENGTH`).
const PROVIDER_ID_MAX_LENGTH: usize = 512;

/// Magnum Heat driver server roles (`OPENSTACK_MAGNUM_SERVER_ROLES`).
const MAGNUM_SERVER_ROLES: [&str; 3] = ["master", "node", "minion"];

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
}
