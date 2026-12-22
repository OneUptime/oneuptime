//! WHAT A CLOUD STANDS ON, AND WHAT GOES WHEN IT GOES (Node's
//! `Types/OpenStack/OpenStackControlPlane.ts` probable-cause logic for alert descriptions).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A target that has said nothing for this long says nothing current
/// (`OPENSTACK_CONTROL_PLANE_NO_READING_MINUTES`).
pub const CONTROL_PLANE_NO_READING_MINUTES: i64 = 10;

/// Status string for a down service/control-plane row (`OPENSTACK_SERVICE_STATUS_DOWN`).
const SERVICE_STATUS_DOWN: &str = "down";

/// Control-plane dependencies an OpenStack cloud stands on (`OpenStackDependency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenStackDependency {
    /// RabbitMQ message broker.
    RabbitMq,
    /// MariaDB / Galera database.
    MariaDb,
    /// Memcached token cache.
    Memcached,
    /// HAProxy API load balancer.
    HaProxy,
    /// OVN and Open vSwitch on a host.
    Network,
    /// libvirt daemon on a compute host.
    Libvirt,
}

impl OpenStackDependency {
    /// Parses the stored fact string (`facts.dependency`).
    pub fn from_fact(value: &str) -> Option<Self> {
        match value {
            "rabbitmq" => Some(Self::RabbitMq),
            "mariadb" => Some(Self::MariaDb),
            "memcached" => Some(Self::Memcached),
            "haproxy" => Some(Self::HaProxy),
            "network" => Some(Self::Network),
            "libvirt" => Some(Self::Libvirt),
            _ => None,
        }
    }

    /// Display title (`OPENSTACK_DEPENDENCY_DEFINITIONS[dep].title`).
    pub const fn title(self) -> &'static str {
        match self {
            Self::RabbitMq => "RabbitMQ",
            Self::MariaDb => "MariaDB and Galera",
            Self::Memcached => "Memcached",
            Self::HaProxy => "HAProxy",
            Self::Network => "OVN and Open vSwitch",
            Self::Libvirt => "libvirt",
        }
    }

    /// What its failure takes down (`OPENSTACK_DEPENDENCY_DEFINITIONS[dep].takesDown`).
    pub const fn takes_down(self) -> &'static str {
        match self {
            Self::RabbitMq => {
                "Every OpenStack service talks through RabbitMQ. With it gone nova-compute stops reporting within a minute, and on ML2/OVS Neutron's agents do too, while the APIs go on answering, so whatever they ask a worker to do hangs or fails. Instances that are already running carry on."
            }
            Self::MariaDb => {
                "Every API keeps its state in MariaDB. With the cluster gone Keystone cannot issue a token, every API starts failing and the conductors stop, so nothing can be read or changed. Instances that are already running carry on."
            }
            Self::Memcached => {
                "The APIs cache Keystone's tokens in Memcached. With it gone every request validates its token the long way, so the APIs slow down and Keystone takes the load. Nothing stops."
            }
            Self::HaProxy => {
                "HAProxy is the way in to every API. A backend with no server left is an API nobody can reach, however healthy its service is, and everything that calls it fails too."
            }
            Self::Network => {
                "OVN and Open vSwitch carry the instances' traffic. ovn-controller gone from a host leaves what it programmed in place, but new ports and changes on that host do not arrive, and Neutron reads its agents there as down. Open vSwitch gone takes that host's instances off the network. A database with no leader stops every change to the network, on every host."
            }
            Self::Libvirt => {
                "nova-compute runs instances through libvirt. With it gone from a host its instances carry on, but none can be started, stopped or moved there, and nova-compute disables itself on that host, so it reads as disabled and not as down, and it stays disabled for a while after libvirt is back."
            }
        }
    }
}

/// Fields of a `ControlPlane` `OpenStackResource` row read for probable causes
/// (`OpenStackControlPlaneRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct ControlPlaneRow {
    /// Target/host name (`name`).
    pub name: Option<String>,
    /// Region name (`regionName`).
    pub region_name: Option<String>,
    /// Current status (`status`).
    pub status: Option<String>,
    /// Stored facts JSON (`facts`).
    pub facts: Option<Value>,
    /// Last seen timestamp (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// A control-plane dependency that is currently down and probably caused a part's failure
/// (`OpenStackProbableCause`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbableCause {
    /// Which dependency is down.
    pub dependency: OpenStackDependency,
    /// Its region.
    pub region_name: Option<String>,
    /// The specific machine, for per-host dependencies (`libvirt`, `network`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// `getOpenStackDependencyOfRow`.
pub fn dependency_of_row(row: &ControlPlaneRow) -> Option<OpenStackDependency> {
    row.facts
        .as_ref()
        .and_then(|facts| facts.get("dependency"))
        .and_then(Value::as_str)
        .and_then(OpenStackDependency::from_fact)
}

/// `isOpenStackControlPlaneRowCurrent`: whether `lastSeenAt` is within 10 minutes of `now`.
pub fn is_control_plane_row_current(row: &ControlPlaneRow, now: DateTime<Utc>) -> bool {
    let Some(seen_at) = row.last_seen_at else {
        return false;
    };
    now.signed_duration_since(seen_at).num_milliseconds()
        <= CONTROL_PLANE_NO_READING_MINUTES * 60_000
}

fn is_down(row: &ControlPlaneRow) -> bool {
    row.status.as_deref() == Some(SERVICE_STATUS_DOWN)
}

/// `isOpenStackDependencyDown`: cluster is down when every node is down, or for MariaDB/Galera
/// when every answering node has `galeraOn == true` and `clusterPrimary == false`.
pub fn is_dependency_down(dependency: OpenStackDependency, rows: &[&ControlPlaneRow]) -> bool {
    if rows.is_empty() {
        return false;
    }
    if rows.iter().all(|row| is_down(row)) {
        return true;
    }
    if dependency == OpenStackDependency::MariaDb {
        let answering: Vec<&ControlPlaneRow> =
            rows.iter().copied().filter(|row| !is_down(row)).collect();
        return answering.iter().all(|row| {
            let facts = row.facts.as_ref();
            facts.and_then(|f| f.get("clusterPrimary")) == Some(&Value::Bool(false))
                && facts.and_then(|f| f.get("galeraOn")) == Some(&Value::Bool(true))
        });
    }
    false
}

fn short_host(name: Option<&str>) -> &str {
    name.unwrap_or("").split('.').next().unwrap_or("")
}

fn is_same_machine(first: Option<&str>, second: Option<&str>) -> bool {
    let a = short_host(first);
    let b = short_host(second);
    !a.is_empty() && a == b
}

fn is_network_worker(worker: &str) -> bool {
    let lower = worker.to_ascii_lowercase();
    lower.contains("neutron") || lower.contains("ovn") || lower.contains("openvswitch")
}

/// `getOpenStackProbableCauses`: what a failed `Service` or `Api` part probably failed because of.
pub fn probable_causes(
    part_kind: &str,
    part_name: Option<&str>,
    part_host: Option<&str>,
    region_name: Option<&str>,
    rows: &[ControlPlaneRow],
    now: DateTime<Utc>,
) -> Vec<ProbableCause> {
    let region = region_name.filter(|r| !r.is_empty());
    let current: Vec<&ControlPlaneRow> = rows
        .iter()
        .filter(|row| {
            row.region_name.as_deref().filter(|r| !r.is_empty()) == region
                && is_control_plane_row_current(row, now)
        })
        .collect();
    let rows_of = |dependency: OpenStackDependency| -> Vec<&ControlPlaneRow> {
        current
            .iter()
            .copied()
            .filter(|row| dependency_of_row(row) == Some(dependency))
            .collect()
    };
    let mut causes = Vec::new();
    let add_whole = |causes: &mut Vec<ProbableCause>, dependency: OpenStackDependency| {
        let dep_rows = rows_of(dependency);
        if is_dependency_down(dependency, &dep_rows) {
            causes.push(ProbableCause {
                dependency,
                region_name: region.map(str::to_string),
                host: None,
            });
        }
    };
    let add_on_host = |causes: &mut Vec<ProbableCause>, dependency: OpenStackDependency| {
        let Some(host) = part_host.filter(|h| !h.is_empty()) else {
            return;
        };
        if rows_of(dependency).iter().any(|row| {
            is_down(row)
                && (row.name.as_deref() == Some(host)
                    || is_same_machine(row.name.as_deref(), Some(host)))
        }) {
            causes.push(ProbableCause {
                dependency,
                region_name: region.map(str::to_string),
                host: Some(host.to_string()),
            });
        }
    };

    if part_kind == "Api" {
        add_whole(&mut causes, OpenStackDependency::MariaDb);
        add_whole(&mut causes, OpenStackDependency::HaProxy);
        return causes;
    }

    if part_kind != "Service" {
        return causes;
    }

    add_whole(&mut causes, OpenStackDependency::RabbitMq);
    add_whole(&mut causes, OpenStackDependency::MariaDb);

    let worker = part_name.unwrap_or("");
    if worker == "nova-compute" {
        add_on_host(&mut causes, OpenStackDependency::Libvirt);
    }
    if is_network_worker(worker) {
        add_on_host(&mut causes, OpenStackDependency::Network);
    }

    causes
}

/// `describeOpenStackProbableCause`: the exact English sentence written in an alert description.
pub fn describe_probable_cause(cause: &ProbableCause) -> String {
    let where_text = if let Some(host) = cause.host.as_deref().filter(|h| !h.is_empty()) {
        format!(" on {host}")
    } else if let Some(region) = cause.region_name.as_deref().filter(|r| !r.is_empty()) {
        format!(" in {region}")
    } else {
        String::new()
    };
    format!(
        "{} is down{}. {}",
        cause.dependency.title(),
        where_text,
        cause.dependency.takes_down()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    #[test]
    fn rabbitmq_and_libvirt_probable_causes_match_node() {
        let now = Utc::now();
        let rows = vec![
            ControlPlaneRow {
                name: Some("rabbit-1".to_string()),
                region_name: Some("RegionOne".to_string()),
                status: Some("down".to_string()),
                facts: Some(json!({ "dependency": "rabbitmq" })),
                last_seen_at: Some(now - Duration::minutes(1)),
            },
            ControlPlaneRow {
                name: Some("compute-1.internal".to_string()),
                region_name: Some("RegionOne".to_string()),
                status: Some("down".to_string()),
                facts: Some(json!({ "dependency": "libvirt" })),
                last_seen_at: Some(now - Duration::minutes(1)),
            },
        ];
        let causes = probable_causes(
            "Service",
            Some("nova-compute"),
            Some("compute-1"),
            Some("RegionOne"),
            &rows,
            now,
        );
        assert_eq!(causes.len(), 2);
        assert!(describe_probable_cause(&causes[0]).starts_with("RabbitMQ is down in RegionOne."));
        assert!(describe_probable_cause(&causes[1]).starts_with("libvirt is down on compute-1."));
    }

    #[test]
    fn covers_all_dependencies_mariadb_non_primary_api_and_network_causes() {
        let now = Utc::now();
        for (fact, title) in [
            ("rabbitmq", "RabbitMQ"),
            ("mariadb", "MariaDB and Galera"),
            ("memcached", "Memcached"),
            ("haproxy", "HAProxy"),
            ("network", "OVN and Open vSwitch"),
            ("libvirt", "libvirt"),
        ] {
            let dep = OpenStackDependency::from_fact(fact);
            assert!(dep.is_some());
            if let Some(d) = dep {
                assert_eq!(d.title(), title);
                assert!(!d.takes_down().is_empty());
            }
        }
        assert_eq!(OpenStackDependency::from_fact("unknown"), None);

        // Missing last_seen_at is not current.
        let stale = ControlPlaneRow {
            name: Some("db-1".to_string()),
            region_name: Some("RegionOne".to_string()),
            status: Some("down".to_string()),
            facts: Some(json!({ "dependency": "mariadb" })),
            last_seen_at: None,
        };
        assert!(!is_control_plane_row_current(&stale, now));

        // Galera non-primary answering row counts MariaDB as down; HAProxy down; network down on host.
        let rows = vec![
            ControlPlaneRow {
                name: Some("db-1".to_string()),
                region_name: Some("RegionOne".to_string()),
                status: Some("up".to_string()),
                facts: Some(
                    json!({ "dependency": "mariadb", "galeraOn": true, "clusterPrimary": false }),
                ),
                last_seen_at: Some(now - Duration::minutes(1)),
            },
            ControlPlaneRow {
                name: Some("lb-1".to_string()),
                region_name: Some("RegionOne".to_string()),
                status: Some("down".to_string()),
                facts: Some(json!({ "dependency": "haproxy" })),
                last_seen_at: Some(now - Duration::minutes(1)),
            },
            ControlPlaneRow {
                name: Some("net-1.internal".to_string()),
                region_name: Some("RegionOne".to_string()),
                status: Some("down".to_string()),
                facts: Some(json!({ "dependency": "network" })),
                last_seen_at: Some(now - Duration::minutes(1)),
            },
        ];
        let api_causes =
            probable_causes("Api", Some("compute"), None, Some("RegionOne"), &rows, now);
        assert_eq!(api_causes.len(), 2);
        assert!(
            probable_causes("Hypervisor", None, None, Some("RegionOne"), &rows, now).is_empty()
        );

        let net_causes = probable_causes(
            "Service",
            Some("neutron-ovn-agent"),
            Some("net-1"),
            Some("RegionOne"),
            &rows,
            now,
        );
        assert!(net_causes
            .iter()
            .any(|c| c.dependency == OpenStackDependency::Network
                && c.host.as_deref() == Some("net-1")));
        // Missing host does not add per-host cause.
        let no_host = probable_causes(
            "Service",
            Some("neutron-ovn-agent"),
            None,
            Some("RegionOne"),
            &rows,
            now,
        );
        assert!(!no_host
            .iter()
            .any(|c| c.dependency == OpenStackDependency::Network));

        // Describe without region or host.
        let bare = ProbableCause {
            dependency: OpenStackDependency::Memcached,
            region_name: None,
            host: None,
        };
        assert!(describe_probable_cause(&bare).starts_with("Memcached is down."));
    }
}
