//! Whether the resource of an infrastructure monitor still sends what it always sends while it
//! answers its collector (`ResourceHeartbeat.ts`, `ResourceStillReporting.ts`): what tells a
//! window in which every series is gone from one in which the agent has stopped.
//!
//! It is one metric of the resource itself, not anything that has its name: a collector goes on
//! reporting about itself after what it reads has stopped answering.

use super::TelemetryMonitorEvaluator;
use crate::criteria_types::monitor_type;
use crate::evaluator::EvaluationError;
use crate::infra_scoping::{ch_in_list, ch_quote, ch_ts, AbsenceKind};
use crate::silent_series::monitor_type_of;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// The metric of every platform of storage arrays: the array's name tells the arrays apart.
const STORAGE_ARRAY_METRICS: [&str; 8] = [
    "purefa_info",
    "purefb_info",
    "powerstore_cluster",
    "netapp_cluster_new_status",
    "powermax_array_info",
    "powerscale_cluster_health",
    "hpewsapi_array_info",
    "hpenimble_array_info",
];

/// What a kind of resource sends as long as it answers.
struct Heartbeat {
    metrics: &'static [&'static str],
    /// The attribute with the name of the resource.
    names_it: &'static str,
    /// An attribute every resource of the kind has.
    of_kind: Option<(&'static str, &'static str)>,
}

/// The heartbeat of what a monitor of this type watches. The devices of an IoT fleet send, but
/// the fleet itself sends nothing.
fn heartbeat_of(monitor_type: &str) -> Option<Heartbeat> {
    const RUNTIME: &str = "resource.container.runtime";
    let (metrics, names_it, of_kind): (&'static [&'static str], _, _) = match monitor_type {
        monitor_type::HOST => (&["system.memory.usage"], "resource.host.name", None),
        monitor_type::KUBERNETES => (
            &["k8s.node.condition_ready"],
            "resource.k8s.cluster.name",
            None,
        ),
        monitor_type::DOCKER => (
            &["container.memory.percent"],
            "resource.host.name",
            Some((RUNTIME, "docker")),
        ),
        monitor_type::PODMAN => (
            &["container.memory.percent"],
            "resource.host.name",
            Some((RUNTIME, "podman")),
        ),
        monitor_type::DOCKER_SWARM => (
            &["container.memory.percent"],
            "resource.docker.swarm.cluster.name",
            None,
        ),
        monitor_type::PROXMOX => (&["pve_up"], "resource.proxmox.cluster.name", None),
        monitor_type::OPENSTACK => (
            &["openstack_identity_up"],
            "resource.openstack.cloud.name",
            None,
        ),
        monitor_type::VMWARE => (
            &["vcenter.datacenter.cpu.limit"],
            "resource.vmware.vcenter.name",
            None,
        ),
        monitor_type::XCP_NG => (&["xcp_pool_connected"], "resource.xcp_ng.pool.id", None),
        monitor_type::CEPH => (&["ceph_health_status"], "resource.ceph.cluster.name", None),
        monitor_type::STORAGE_ARRAY => {
            (&STORAGE_ARRAY_METRICS, "resource.storage.array.name", None)
        }
        _ => return None,
    };
    Some(Heartbeat {
        metrics,
        names_it,
        of_kind,
    })
}

impl Heartbeat {
    /// The attributes that narrow it to one resource, or to every one of its kind when the
    /// monitor names none.
    fn attributes<'a>(&self, resource: Option<&'a str>) -> Vec<(&'static str, &'a str)> {
        let own = resource.map(|resource| (self.names_it, resource));
        own.into_iter().chain(self.of_kind).collect()
    }

    /// What picks its data points between `start` and `end` in a project.
    fn clauses(
        &self,
        project_id: Uuid,
        resource: Option<&str>,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> String {
        let names: Vec<String> = self.metrics.iter().map(ToString::to_string).collect();
        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("name IN ({})", ch_in_list(&names)),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(end)),
        ];
        for (key, value) in self.attributes(resource) {
            clauses.push(format!(
                "attributes[{}] = {}",
                ch_quote(key),
                ch_quote(value)
            ));
        }
        clauses.join(" AND ")
    }
}

impl TelemetryMonitorEvaluator {
    /// Whether `resource`, which a monitor of this type watches, sent its heartbeat between
    /// `start` and `end`. `None` when it has none or it could not be read: neither says that
    /// the resource still reports.
    pub(super) async fn resource_still_reports(
        &self,
        project_id: Uuid,
        monitor_type: &str,
        resource: Option<&str>,
        window: (DateTime<Utc>, DateTime<Utc>),
    ) -> Option<bool> {
        let heartbeat = heartbeat_of(monitor_type)?;
        let sql = format!(
            "SELECT 1 AS isThere FROM MetricItemV3 WHERE {} LIMIT 1",
            heartbeat.clauses(project_id, resource, window)
        );
        match self.query_rows(&sql).await {
            Ok(rows) => Some(!rows.is_empty()),
            Err(error) => {
                tracing::warn!(
                    project = %project_id,
                    monitor_type,
                    %error,
                    "could not read whether the resource of a monitor still reports"
                );
                None
            }
        }
    }

    /// The names of the resources of a kind that probes read which sent their heartbeat in
    /// `window`.
    pub(super) async fn resources_that_report(
        &self,
        project_id: Uuid,
        kind: &AbsenceKind,
        window: (DateTime<Utc>, DateTime<Utc>),
    ) -> Result<Vec<String>, EvaluationError> {
        let Some(heartbeat) = monitor_type_of(kind).and_then(heartbeat_of) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "SELECT DISTINCT attributes[{}] AS reporting FROM MetricItemV3 WHERE {}",
            ch_quote(heartbeat.names_it),
            heartbeat.clauses(project_id, None, window)
        );
        let rows = self.query_rows(&sql).await?;
        let names = rows.iter().filter_map(|row| row.get("reporting")?.as_str());
        Ok(names.map(ToString::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};
    use std::error::Error;

    /// `node_heartbeats.json` holds what Node's `ResourceHeartbeatUtil` names for each kind of
    /// monitor, with a resource and without one.
    #[test]
    fn the_heartbeat_of_a_resource_is_the_one_node_reads() -> Result<(), Box<dyn Error>> {
        let answers: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/node_heartbeats.json"))?;
        assert_eq!(answers.len(), 24);
        for answer in &answers {
            let monitor_type = answer["monitorType"].as_str().ok_or("a type")?;
            let resource = answer["identifier"]
                .as_str()
                .filter(|name| !name.is_empty());
            let heartbeat = heartbeat_of(monitor_type);
            let metrics = heartbeat
                .as_ref()
                .map_or(&[][..], |heartbeat| heartbeat.metrics);
            assert_eq!(json!(metrics), answer["metricNames"], "{answer}");
            let attributes: Map<String, Value> = heartbeat
                .iter()
                .flat_map(|heartbeat| heartbeat.attributes(resource))
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect();
            assert_eq!(Value::Object(attributes), answer["attributes"], "{answer}");
        }
        Ok(())
    }
}
