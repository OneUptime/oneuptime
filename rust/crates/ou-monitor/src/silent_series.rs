//! The series of a resource that stopped reporting (`HostAbsenceSeries.ts`,
//! `IoTDeviceAbsenceSeries.ts`).
//!
//! A query by host has a series for each host that sent something. One that stopped has none, so
//! no criteria is judged on it and nobody hears of it. A monitor that asks about missing data gets
//! an empty series for it instead: its alert names the host, and resolves once the host is back.
//!
//! Expected to report are the hosts, clusters, databases and so on that did in the last day. One
//! that was switched off for good ages out of that, and does not alert for ever. The devices of
//! an IoT fleet are registered by hand: each is expected until its credential is turned off. One
//! that is new since the window ended was not there to report in it.
//!
//! [`last_heard`] has the other half: what a monitor acts on already is not over because nothing
//! is heard of it any more.

use crate::criteria_types::{extra_check_on, monitor_type};
use crate::infra_scoping::AbsenceKind;
use crate::json::items;
use crate::metric_formula::SeriesAttributes;
use crate::retry_hints::judged_criteria;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_telemetry::canonicalize_entity_value;
use ou_telemetry::probe_readings::read_every_sql;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

mod between_readings;
mod last_heard;

pub(crate) use between_readings::{is_between_readings, monitor_type_of, BETWEEN_READINGS};
use between_readings::{LastReading, Window};
pub(crate) use last_heard::{
    data_watch_in_labels, data_watches_in_step, labels_of_resources, CannotRunWatch, DataWatchId,
    NamedResource, Registry, SilentReason, SilentSeries,
};

/// How long a resource is expected to report again after it last did
/// (`HOST_ABSENCE_EXPECTED_WINDOW_MINUTES`).
const EXPECTED_FOR_HOURS: i64 = 24;

/// How many resources a monitor expects to hear from (`LIMIT_MAX`): the first ones by name.
pub(crate) const MAX_EXPECTED: usize = 10_000;

impl AbsenceKind {
    /// The attributes that name a resource of the kind in its telemetry: a monitor grouped by one
    /// of them has a series for each.
    const fn keys(&self) -> &'static [&'static str] {
        match self {
            Self::Host => &["resource.host.name", "host.name"],
            Self::Database => &[
                "oneuptime.database.server.id",
                "resource.oneuptime.database.server.id",
            ],
            Self::KubernetesCluster => &[
                "resource.k8s.cluster.name",
                "k8s.cluster.name",
                "oneuptime.kubernetes.cluster.name",
                "resource.oneuptime.kubernetes.cluster.name",
            ],
            Self::DockerHost => &[
                "oneuptime.docker.host.name",
                "resource.oneuptime.docker.host.name",
                "resource.host.name",
                "host.name",
            ],
            Self::PodmanHost => &[
                "oneuptime.podman.host.name",
                "resource.oneuptime.podman.host.name",
                "resource.host.name",
                "host.name",
            ],
            Self::DockerSwarmCluster => &[
                "resource.docker.swarm.cluster.name",
                "docker.swarm.cluster.name",
            ],
            Self::ProxmoxCluster => &["resource.proxmox.cluster.name", "proxmox.cluster.name"],
            Self::OpenStackCloud => &["resource.openstack.cloud.name", "openstack.cloud.name"],
            Self::VmwareVCenter => &["resource.vmware.vcenter.name", "vmware.vcenter.name"],
            Self::XcpNgPool => &["resource.xcp_ng.pool.id", "xcp_ng.pool.id"],
            Self::CephCluster => &["resource.ceph.cluster.name", "ceph.cluster.name"],
            Self::StorageArray => &["resource.storage.array.name", "storage.array.name"],
            Self::IoTDevice { .. } => &["device.id"],
        }
    }

    /// Where the resources of the kind are listed: the table, its column with the name their
    /// telemetry carries, and the one with the time they last reported. `None` for the devices of
    /// an IoT fleet, which are expected whenever they last did.
    const fn registry(&self) -> Option<[&'static str; 3]> {
        const LAST_SEEN: &str = "lastSeenAt";
        Some(match self {
            Self::Host => ["Host", "hostIdentifier", LAST_SEEN],
            Self::Database => ["DatabaseServer", "_id", "collectorLastSeenAt"],
            Self::KubernetesCluster => ["KubernetesCluster", "clusterIdentifier", LAST_SEEN],
            Self::DockerHost => ["DockerHost", "hostIdentifier", LAST_SEEN],
            Self::PodmanHost => ["PodmanHost", "hostIdentifier", LAST_SEEN],
            Self::DockerSwarmCluster => ["DockerSwarmCluster", "name", LAST_SEEN],
            Self::ProxmoxCluster => ["ProxmoxCluster", "name", LAST_SEEN],
            Self::OpenStackCloud => ["OpenStackCloud", "name", LAST_SEEN],
            Self::VmwareVCenter => ["VMwareVCenter", "name", LAST_SEEN],
            Self::XcpNgPool => ["XcpNgPool", "poolIdentifier", LAST_SEEN],
            Self::CephCluster => ["CephCluster", "name", LAST_SEEN],
            Self::StorageArray => ["StorageArray", "name", LAST_SEEN],
            Self::IoTDevice { .. } => return None,
        })
    }

    /// A name as telemetry holds it: that of a host in lower case, a device's as it is.
    fn in_telemetry(&self, name: &str) -> String {
        match self {
            Self::Host | Self::DockerHost | Self::PodmanHost => canonicalize_entity_value(name),
            Self::IoTDevice { .. } => name.to_string(),
            _ => name.trim().to_string(),
        }
    }
}

/// Who has no series in the window of a check.
#[derive(Debug)]
pub(crate) struct Missing {
    /// The labels of a series for each resource that was expected and has none.
    pub(crate) labels: Vec<Map<String, Value>>,
    /// Whether there are more resources than [`MAX_EXPECTED`]: the silence of one of those is
    /// not noticed.
    pub(crate) has_more: bool,
    /// The labels of those that a probe reads less often: their next reading is still to come,
    /// and nobody misses them yet.
    pub(crate) between_readings: Vec<Map<String, Value>>,
}

/// A resource that should report.
struct Expected {
    name: String,
    /// `None` for the devices of an IoT fleet, which no probe reads.
    last_reading: Option<LastReading>,
}

/// The resources whose silence a grouped monitor tells of.
#[derive(Debug)]
pub(crate) struct ExpectedSeries {
    pub(crate) kind: AbsenceKind,
    /// The attribute the monitor is grouped by.
    key: String,
}

impl ExpectedSeries {
    /// Those of a step of a monitor that watches every resource of the kind `watched`, or of a
    /// Metrics monitor, which can be grouped by host or by database.
    ///
    /// There are none when the step is grouped by anything else too, when no criteria asks about
    /// missing data, and when a query reads only some of the resources, by an attribute of its
    /// own (`only_some`): who is silent among those is not known.
    pub(crate) fn of_step(
        monitor_type: &str,
        step: &Map<String, Value>,
        watched: Option<&AbsenceKind>,
        group_by: &[String],
        only_some: bool,
    ) -> Option<Self> {
        let [key] = group_by else {
            return None;
        };
        if only_some
            || !judged_criteria(step)
                .into_iter()
                .any(asks_about_missing_data)
        {
            return None;
        }
        let of_a_metrics_monitor = (monitor_type == monitor_type::METRICS)
            .then_some([AbsenceKind::Host, AbsenceKind::Database]);
        let kind = watched
            .cloned()
            .into_iter()
            .chain(of_a_metrics_monitor.into_iter().flatten())
            .find(|kind| kind.keys().contains(&key.as_str()))?;
        Some(Self {
            kind,
            key: key.clone(),
        })
    }

    /// Whether the silence of one can only be told from a read that was not cut. A device that is
    /// registered may have reported in the part of the window that was left out.
    pub(crate) const fn needs_the_whole_window(&self) -> bool {
        matches!(self.kind, AbsenceKind::IoTDevice { .. })
    }

    /// Who is missing among `reporting`, the series of a `window`.
    pub(crate) async fn missing_among<'a>(
        &self,
        reporting: impl Iterator<Item = &'a SeriesAttributes>,
        pool: &PgPool,
        project_id: Uuid,
        window: Window,
    ) -> Result<Missing, sqlx::Error> {
        let mut known: HashSet<String> = reporting
            .filter_map(|labels| labels.get(&self.key))
            .map(|name| self.kind.in_telemetry(name))
            .collect();
        let listed = self.listed(pool, project_id, window.1).await?;
        let mut missing = Missing {
            labels: Vec::new(),
            has_more: listed.len() > MAX_EXPECTED,
            between_readings: Vec::new(),
        };
        for expected in listed.into_iter().take(MAX_EXPECTED) {
            let name = self.kind.in_telemetry(&expected.name);
            if name.is_empty() || !known.insert(name.clone()) {
                continue;
            }
            let labels = Map::from_iter([(self.key.clone(), Value::String(name))]);
            let last_reading = expected.last_reading;
            if last_reading.is_some_and(|last| last.is_the_latest_due(window)) {
                missing.between_readings.push(labels);
            } else {
                missing.labels.push(labels);
            }
        }
        Ok(missing)
    }

    /// Counts those as missing that were read in the window after all, `read` by their names: the
    /// reading had none of what the monitor looks at.
    pub(crate) fn miss_those_read(&self, read: &[String], missing: &mut Missing) {
        let read: HashSet<String> = read
            .iter()
            .map(|name| self.kind.in_telemetry(name))
            .collect();
        for labels in std::mem::take(&mut missing.between_readings) {
            let name = labels.get(&self.key).and_then(Value::as_str);
            if name.is_some_and(|name| read.contains(name)) {
                missing.labels.push(labels);
            } else {
                missing.between_readings.push(labels);
            }
        }
    }

    /// Those that should report by `window_end`: one more than are expected when there are more.
    async fn listed(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        window_end: DateTime<Utc>,
    ) -> Result<Vec<Expected>, sqlx::Error> {
        let most = MAX_EXPECTED as i64 + 1;
        if let AbsenceKind::IoTDevice { fleet_identifier } = &self.kind {
            let devices: Vec<String> = sqlx::query_scalar(
                r#"SELECT device."externalId"
                   FROM "IoTDeviceCredential" device
                   INNER JOIN "IoTFleet" fleet ON fleet."_id" = device."iotFleetId"
                   WHERE device."projectId" = $1
                     AND device."deletedAt" IS NULL
                     AND device."isEnabled"
                     AND fleet."deletedAt" IS NULL
                     AND LOWER(fleet."name") = $2
                     AND device."createdAt" < $3
                   ORDER BY device."externalId"
                   LIMIT $4"#,
            )
            .bind(project_id)
            .bind(fleet_identifier.trim().to_lowercase())
            .bind(window_end)
            .bind(most)
            .fetch_all(pool)
            .await?;
            let devices = devices.into_iter().map(|name| Expected {
                name,
                last_reading: None,
            });
            return Ok(devices.collect());
        }
        let Some([table, name, last_seen]) = self.kind.registry() else {
            return Ok(Vec::new());
        };
        let read_every = read_every_sql(table).unwrap_or("NULL::integer");
        let sql = format!(
            r#"SELECT record."{name}"::text, record."{last_seen}", {read_every}
               FROM "{table}" AS record
               WHERE record."projectId" = $1
                 AND record."deletedAt" IS NULL
                 AND record."isArchived" IS NOT TRUE
                 AND record."{last_seen}" >= $2
                 AND record."createdAt" < $3
               ORDER BY 1
               LIMIT $4"#
        );
        let listed: Vec<(String, DateTime<Utc>, Option<i32>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(window_end - ChronoDuration::hours(EXPECTED_FOR_HOURS))
                .bind(window_end)
                .bind(most)
                .fetch_all(pool)
                .await?;
        let listed = listed.into_iter().map(|(name, at, read_every)| Expected {
            name,
            last_reading: Some(LastReading { at, read_every }),
        });
        Ok(listed.collect())
    }
}

/// Whether a criteria says what missing data means: nobody would hear of a silent series that no
/// criteria asks about (`monitorStepOptsIntoNoDataDetection`).
fn asks_about_missing_data(criteria: &Map<String, Value>) -> bool {
    conditions_on_a_metric(criteria).any(says_what_missing_data_means)
}

/// Whether a criteria says itself what becomes of a series that nothing is heard of: each of its
/// conditions on a metric does. "Is Not Empty" says nothing of what is missing.
pub(crate) fn judges_silence(criteria: &Map<String, Value>) -> bool {
    let mut conditions = conditions_on_a_metric(criteria).peekable();
    conditions.peek().is_some()
        && conditions.all(|one| {
            says_what_missing_data_means(one) && filter_type(one) != Some("Is Not Empty")
        })
}

fn conditions_on_a_metric(criteria: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    let conditions = items(criteria.get("filters")).iter();
    conditions.filter(|condition| {
        condition.get("checkOn").and_then(Value::as_str) == Some(extra_check_on::METRIC_VALUE)
    })
}

fn filter_type(condition: &Value) -> Option<&str> {
    condition.get("filterType").and_then(Value::as_str)
}

fn says_what_missing_data_means(condition: &Value) -> bool {
    let policy = condition.pointer("/metricMonitorOptions/onNoDataPolicy");
    filter_type(condition) == Some("Is Empty")
        || matches!(
            policy.and_then(Value::as_str),
            Some("Trigger" | "Treat As Zero")
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A step with one criteria, of one filter.
    fn step(filter: &Value) -> Map<String, Value> {
        let criteria = json!({ "value": { "filters": [filter] } });
        let criteria = json!({ "value": { "monitorCriteriaInstanceArray": [criteria] } });
        Map::from_iter([("monitorCriteria".to_string(), criteria)])
    }

    #[test]
    fn a_monitor_that_asks_about_missing_data_knows_who_should_report() {
        let has_no_data = json!({ "checkOn": "Metric Value", "filterType": "Is Empty" });
        let with_policy = |policy: &str| {
            json!({
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "metricMonitorOptions": { "onNoDataPolicy": policy }
            })
        };
        let host = Some(AbsenceKind::Host);
        let docker = Some(AbsenceKind::DockerHost);
        let device = Some(AbsenceKind::IoTDevice {
            fleet_identifier: "a".to_string(),
        });
        let database = "oneuptime.database.server.id";
        for (monitor_type, watched, keys, filter, expected) in [
            (monitor_type::HOST, &host, "host.name", &has_no_data, true),
            (
                monitor_type::HOST,
                &host,
                "host.name",
                &with_policy("Trigger"),
                true,
            ),
            (
                monitor_type::HOST,
                &host,
                "host.name",
                &with_policy("Treat As Zero"),
                true,
            ),
            (
                monitor_type::HOST,
                &host,
                "host.name",
                &with_policy("Ignore"),
                false,
            ),
            // No host sends its name so.
            (
                monitor_type::HOST,
                &host,
                "oneuptime.host.name",
                &has_no_data,
                false,
            ),
            (
                monitor_type::HOST,
                &host,
                "host.name device",
                &has_no_data,
                false,
            ),
            (monitor_type::HOST, &host, "", &has_no_data, false),
            // The monitor of one host.
            (monitor_type::HOST, &None, "host.name", &has_no_data, false),
            (
                monitor_type::DOCKER,
                &docker,
                "host.name",
                &has_no_data,
                true,
            ),
            (monitor_type::DOCKER, &docker, database, &has_no_data, false),
            (
                monitor_type::METRICS,
                &None,
                "host.name",
                &has_no_data,
                true,
            ),
            (monitor_type::METRICS, &None, database, &has_no_data, true),
            (
                monitor_type::METRICS,
                &None,
                "service.name",
                &has_no_data,
                false,
            ),
            (
                monitor_type::IOT_DEVICE,
                &device,
                "device.id",
                &has_no_data,
                true,
            ),
            (
                monitor_type::IOT_DEVICE,
                &device,
                "resource.device.id",
                &has_no_data,
                false,
            ),
        ] {
            let keys: Vec<String> = keys.split_whitespace().map(str::to_string).collect();
            let of_step = |only_some: bool| {
                ExpectedSeries::of_step(
                    monitor_type,
                    &step(filter),
                    watched.as_ref(),
                    &keys,
                    only_some,
                )
            };
            let told = of_step(false);
            assert_eq!(
                told.is_some(),
                expected,
                "{monitor_type} by {keys:?}: {filter}"
            );
            let needs_all = told.is_some_and(|told| told.needs_the_whole_window());
            assert_eq!(needs_all, expected && watched == &device);
            assert!(
                of_step(true).is_none(),
                "{monitor_type} by {keys:?}: only some"
            );
        }
    }
}
