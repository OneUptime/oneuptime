//! What OpenStack's control plane runs on (`OpenStackControlPlaneScan`): RabbitMQ, MariaDB,
//! Memcached, HAProxy, OVN and libvirt, each read by an exporter of its own whose series
//! the collector labels with what it is and the host it runs on. One row is one of them on
//! one host.

use super::{
    iso, keep, kind, CloudSnapshot, REGION_ATTRIBUTE, SCRAPE_UP_METRIC, STATUS_DOWN, STATUS_UP,
};
use crate::inventory::js::js_number_value;
use crate::inventory::snapshot::Reading;
use serde_json::Value;

/// `OPENSTACK_DEPENDENCY_LABEL`: what the exporter reads.
const DEPENDENCY_LABEL: &str = "openstack_dependency";

/// `OPENSTACK_EXPORTER_HOST_LABEL`: the host it runs on.
pub(super) const EXPORTER_HOST_LABEL: &str = "openstack_exporter_host";

/// `OPENSTACK_RABBITMQ_LINK_UP`: the state of a link between two RabbitMQ nodes that works.
const RABBITMQ_LINK_UP: f64 = 3.0;

const RABBITMQ_IDENTITY: &str = "rabbitmq_identity_info";
const HAPROXY_BACKEND_STATUS: &str = "haproxy_backend_status";
const HAPROXY_SERVER_STATUS: &str = "haproxy_server_status";
const HAPROXY_RESPONSES: &str = "haproxy_backend_http_responses_increase";
const RAFT_LEADER: &str = "ovn_raft_cluster_leader";
const RABBITMQ_LINK: &str = "erlang_vm_dist_node_state";
const MEMCACHED_COMMANDS: &str = "memcached_commands_increase";

/// `OpenStackDependency`, and whether an exporter of it that answers is enough to say it is
/// up (`UP_MEANS_UP`): the exporter of the others answers while what it reads is down.
fn dependency(label: &str) -> Option<(&'static str, bool)> {
    Some(match label {
        "rabbitmq" => ("rabbitmq", true),
        "mariadb" => ("mariadb", false),
        "memcached" => ("memcached", false),
        "haproxy" => ("haproxy", true),
        "network" => ("network", true),
        "libvirt" => ("libvirt", false),
        _ => return None,
    })
}

/// `OWN_UP_SERIES`: the series in which an exporter says whether what it reads is up.
fn is_own_up_series(metric: &str) -> bool {
    matches!(metric, "mysql_up" | "memcached_up" | "libvirt_up")
}

/// `NUMBER_FACTS`.
fn number_fact(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "rabbitmq_process_open_fds" => "openFileDescriptors",
        "rabbitmq_process_max_fds" => "maxFileDescriptors",
        "rabbitmq_connections" => "connections",
        "rabbitmq_queues" => "queues",
        "rabbitmq_consumers" => "consumers",
        "rabbitmq_queue_messages_ready" => "messagesReady",
        "rabbitmq_queue_messages_unacked" => "messagesUnacknowledged",
        "mysql_global_status_wsrep_cluster_size" => "clusterSize",
        "mysql_global_status_wsrep_local_state" => "localState",
        "mysql_global_status_threads_connected" => "threadsConnected",
        "mysql_global_variables_max_connections" => "maxConnections",
        "memcached_current_connections" => "currentConnections",
        "ovs_bridge_port_count" => "bridgePorts",
        "mysql_slow_queries_increase" => "slowQueries",
        "memcached_items_evicted_increase" => "evictions",
        _ => return None,
    })
}

/// `BOOLEAN_FACTS`.
fn flag_fact(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "rabbitmq_alarms_memory_used_watermark" => "memoryAlarm",
        "rabbitmq_alarms_free_disk_space_watermark" => "diskAlarm",
        "rabbitmq_alarms_file_descriptor_limit" => "fileDescriptorAlarm",
        "mysql_global_status_wsrep_cluster_status" => "clusterPrimary",
        "mysql_global_status_wsrep_ready" => "ready",
        "mysql_global_status_wsrep_connected" => "connected",
        "mysql_global_variables_wsrep_desync" => "desynced",
        "mysql_global_variables_wsrep_on" => "galeraOn",
        "ovn_northd_status" => "northdActive",
        _ => return None,
    })
}

/// `SEEN_FACTS`: the series whose being there says a part of the network was seen.
fn seen_fact(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "ovs_memory_rules_total" => "ovsSeenAt",
        "ovs_build_info" => "ovsDatabaseSeenAt",
        "ovnc_encap_ip" => "ovnChassisSeenAt",
        "ovnc_rconn_queued" => "ovnControllerSeenAt",
        _ => return None,
    })
}

/// `isOpenStackControlPlaneDatapoint`.
pub(super) fn is_control_plane_reading(reading: &Reading<'_>) -> bool {
    let metric = reading.metric;
    let is_read = matches!(
        metric,
        SCRAPE_UP_METRIC
            | RABBITMQ_IDENTITY
            | HAPROXY_BACKEND_STATUS
            | HAPROXY_SERVER_STATUS
            | HAPROXY_RESPONSES
            | RAFT_LEADER
            | RABBITMQ_LINK
            | MEMCACHED_COMMANDS
    ) || is_own_up_series(metric)
        || number_fact(metric).is_some()
        || flag_fact(metric).is_some()
        || seen_fact(metric).is_some();
    is_read
        && reading
            .label(DEPENDENCY_LABEL)
            .is_some_and(|label| dependency(label).is_some())
}

impl CloudSnapshot {
    /// `foldOpenStackControlPlaneDatapoint`.
    pub(super) fn observe_control_plane(&mut self, reading: &Reading<'_>) {
        let Some((dependency, up_means_up)) = reading.label(DEPENDENCY_LABEL).and_then(dependency)
        else {
            return;
        };
        let Some(host) = reading.label(EXPORTER_HOST_LABEL) else {
            return;
        };
        let region = reading.label(REGION_ATTRIBUTE);
        let at = reading.observed_at;
        let part = self.part(
            kind::CONTROL_PLANE,
            &format!("{}/{dependency}/{host}", region.unwrap_or("default")),
            at,
        );
        keep(&mut part.name, Some(host));
        keep(&mut part.region_name, region);
        part.tell("dependency", Value::from(dependency));
        let is_on = reading.value > 0.0;
        // A name that is listed when it is down, with when it was seen down.
        let seen_when = |is_seen: bool| if is_seen { iso(at) } else { Value::Null };
        let metric = reading.metric;
        if metric == SCRAPE_UP_METRIC {
            part.tell("scrapeFailed", Value::Bool(!is_on));
            if !is_on {
                part.set_status(Some(STATUS_DOWN), at);
            } else if up_means_up {
                part.set_status(Some(STATUS_UP), at);
            }
        } else if is_own_up_series(metric) {
            part.set_status(Some(if is_on { STATUS_UP } else { STATUS_DOWN }), at);
        } else if let Some(fact) = number_fact(metric) {
            part.tell(fact, js_number_value(reading.value));
        } else if let Some(fact) = flag_fact(metric) {
            part.tell(fact, Value::Bool(is_on));
        } else if let Some(fact) = seen_fact(metric) {
            part.tell(fact, iso(at));
        } else if metric == RABBITMQ_IDENTITY {
            part.tell_if_said("node", reading.label("rabbitmq_node"));
            part.tell_if_said("cluster", reading.label("rabbitmq_cluster"));
        } else if metric == MEMCACHED_COMMANDS {
            if is_on {
                part.tell("askedAt", iso(at));
            }
        } else if metric == RABBITMQ_LINK {
            if let Some(peer) = reading.label("peer") {
                part.tell(
                    &format!("linkDown/{peer}"),
                    seen_when(reading.value < RABBITMQ_LINK_UP),
                );
            }
        } else if metric == RAFT_LEADER {
            if let Some(database) = reading.label("database") {
                part.tell(&format!("raftMember/{database}"), iso(at));
                part.tell(&format!("raftLeader/{database}"), seen_when(is_on));
            }
        } else if let Some(proxy) = reading.label("proxy") {
            let is_down_series = reading.label("state") == Some("DOWN");
            match metric {
                HAPROXY_BACKEND_STATUS if is_down_series => {
                    part.tell(&format!("backendDown/{proxy}"), seen_when(is_on));
                }
                HAPROXY_SERVER_STATUS if is_down_series => {
                    if let Some(server) = reading.label("server") {
                        part.tell(&format!("serverDown/{proxy}/{server}"), seen_when(is_on));
                    }
                }
                HAPROXY_RESPONSES => {
                    if let Some(code) = reading.label("code") {
                        part.tell(
                            &format!("backendResponses/{proxy}/{code}"),
                            js_number_value(reading.value),
                        );
                    }
                }
                _ => {}
            }
        }
    }
}
