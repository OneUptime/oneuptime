//! What the running instances of an App Platforms environment use (`CloudResourceInstance`):
//! the CPU and memory Amazon's container metrics and a container's own say of each, as
//! Node's ingest read them (`bufferCloudResourceSnapshotMetric`,
//! `flushCloudResourceSnapshotBuffer`).

use super::container_host::{
    cpu_value_to_percent, number_points, point_time, point_value, InventoryWriteError,
};
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use super::{attributes_of, slot};
use crate::discovery::cloud_apps::{record_instance, InstanceSighting};
use crate::discovery::cloud_platform::instance_name;
use crate::otlp_codec::ResourceMetrics;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::BTreeMap;

/// `CLOUD_SNAPSHOT_METRICS`.
const METRICS: [&str; 8] = [
    "ecs.task.cpu.utilized",
    "ecs.task.memory.utilized",
    "ecs.task.memory.usage",
    "container.cpu.utilized",
    "container.memory.utilized",
    "container.memory.usage",
    "container.cpu.utilization",
    "container.memory.usage.total",
];

/// One reading of an instance.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    value: f64,
    /// It is of the whole task, and not of one of its containers.
    of_task: bool,
    observed_at: DateTime<Utc>,
}

impl Sample {
    /// `shouldReplaceCloudSnapshotSample`: the task's own reading stands before a
    /// container's, and the latest before an earlier one.
    fn keep_in(self, kept: &mut Option<Self>) {
        if kept
            .is_none_or(|kept| (self.of_task, self.observed_at) >= (kept.of_task, kept.observed_at))
        {
            *kept = Some(self);
        }
    }
}

/// What a request says one instance uses (`CloudResourceInstanceMetricBufferEntry`).
#[derive(Debug, Clone, Default, PartialEq)]
struct InstanceReading {
    cpu_percent: Option<Sample>,
    memory_bytes: Option<Sample>,
}

/// What a request says the environments' instances use, by environment and instance name.
#[derive(Debug, Default)]
pub struct CloudInstanceInventory {
    environments: BTreeMap<String, BTreeMap<String, InstanceReading>>,
}

impl CloudInstanceInventory {
    /// Whether nothing was read.
    pub fn is_empty(&self) -> bool {
        self.environments.is_empty()
    }

    /// Reads one resource's metrics, all of one instance of the environment.
    pub fn observe(
        &mut self,
        environment_id: &str,
        resource_metrics: &ResourceMetrics,
        received_at: DateTime<Utc>,
    ) {
        let mut reading = InstanceReading::default();
        for (name, unit, point) in number_points(resource_metrics, &METRICS) {
            let Some(value) = point_value(point) else {
                continue;
            };
            let (kept, value) = match name.as_str() {
                "ecs.task.cpu.utilized" | "container.cpu.utilized" => {
                    (&mut reading.cpu_percent, value)
                }
                "container.cpu.utilization" => (
                    &mut reading.cpu_percent,
                    cpu_value_to_percent(value, unit.as_deref()),
                ),
                "ecs.task.memory.utilized" | "container.memory.utilized" => (
                    &mut reading.memory_bytes,
                    (value * 1024.0 * 1024.0).trunc().max(0.0),
                ),
                _ => (&mut reading.memory_bytes, value.trunc().max(0.0)),
            };
            Sample {
                value,
                of_task: name.starts_with("ecs.task."),
                observed_at: point_time(point, received_at),
            }
            .keep_in(kept);
        }
        if reading == InstanceReading::default() {
            return;
        }
        let Some(instance) = instance_name(attributes_of(resource_metrics)) else {
            return;
        };
        let kept = slot(slot(&mut self.environments, environment_id), &instance);
        if let Some(sample) = reading.cpu_percent {
            sample.keep_in(&mut kept.cpu_percent);
        }
        if let Some(sample) = reading.memory_bytes {
            sample.keep_in(&mut kept.memory_bytes);
        }
    }

    /// Writes what was read, an instance at most once a throttle's window. Never fails: a
    /// failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        for (environment_id, instances) in self.environments {
            let selection = SnapshotThrottle::global()
                .filter_due(
                    "cloud-resource-instance",
                    instances.into_iter().collect(),
                    |(instance, _)| format!("{environment_id}:{instance}"),
                    |(_, reading)| {
                        compute_fingerprint(&[
                            FingerprintPart::Bool(reading.cpu_percent.is_some()),
                            FingerprintPart::Bool(reading.memory_bytes.is_some()),
                        ])
                    },
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match write(pool, project_id, &environment_id, &selection.due).await {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(
                        "Cloud resource instance snapshot writeback failed for {environment_id}: {err}"
                    );
                }
            }
        }
    }
}

async fn write(
    pool: &PgPool,
    project_id: &str,
    environment_id: &str,
    instances: &[(String, InstanceReading)],
) -> Result<(), InventoryWriteError> {
    for (instance, reading) in instances {
        record_instance(
            pool,
            project_id,
            environment_id,
            instance,
            &InstanceSighting {
                cpu_percent: reading.cpu_percent.map(|sample| sample.value),
                memory_bytes: reading.memory_bytes.map(|sample| sample.value),
                ..InstanceSighting::default()
            },
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{
        AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData, OtlpResource,
        ScopeMetrics,
    };

    fn metrics(attributes: &[(&str, &str)], readings: &[(&str, f64, u64)]) -> ResourceMetrics {
        ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: attributes
                    .iter()
                    .map(|(key, value)| KeyValue {
                        key: (*key).to_string(),
                        value: AnyValue::String((*value).to_string()),
                    })
                    .collect(),
                ..OtlpResource::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics: readings
                    .iter()
                    .map(|(name, value, seconds)| OtlpMetric {
                        name: (*name).to_string(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            value: Some(NumberValue::Double(*value)),
                            time_unix_nano: seconds * 1_000_000_000,
                            ..NumberDataPoint::default()
                        }]),
                        ..OtlpMetric::default()
                    })
                    .collect(),
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }
    }

    fn values(reading: &InstanceReading) -> (Option<f64>, Option<f64>) {
        (
            reading.cpu_percent.map(|sample| sample.value),
            reading.memory_bytes.map(|sample| sample.value),
        )
    }

    #[test]
    fn a_task_s_own_reading_stands_before_its_containers() {
        let task = [
            ("aws.ecs.task.arn", "arn:aws:ecs:us-east-1:1:task/prod/abc"),
            ("cloud.platform", "aws_ecs"),
        ];
        let now = Utc::now();
        let mut inventory = CloudInstanceInventory::default();
        inventory.observe(
            "environment",
            &metrics(
                &task,
                &[
                    ("ecs.task.cpu.utilized", 12.5, 100),
                    ("container.cpu.utilized", 80.0, 200),
                    ("Container.Memory.Utilized", 64.0, 100),
                ],
            ),
            now,
        );
        // A container's later request says more of its own memory, and nothing of the task.
        inventory.observe(
            "environment",
            &metrics(
                &task,
                &[
                    ("container.cpu.utilization", 0.9, 300),
                    ("container.memory.usage", 1000.9, 300),
                ],
            ),
            now,
        );
        let readings = inventory
            .environments
            .remove("environment")
            .unwrap_or_default();
        assert_eq!(
            readings
                .iter()
                .map(|(name, reading)| (name.as_str(), values(reading)))
                .collect::<Vec<_>>(),
            [("abc", (Some(12.5), Some(1000.0)))]
        );
    }

    #[test]
    fn what_names_no_instance_or_holds_no_reading_is_left_out() {
        let now = Utc::now();
        let mut inventory = CloudInstanceInventory::default();
        inventory.observe(
            "environment",
            &metrics(
                &[("cloud.platform", "aws_ecs")],
                &[("container.cpu.utilized", 5.0, 1)],
            ),
            now,
        );
        inventory.observe(
            "environment",
            &metrics(
                &[("container.id", "0123")],
                &[
                    ("http.server.requests", 5.0, 1),
                    ("container.cpu.utilized", f64::NAN, 1),
                ],
            ),
            now,
        );
        assert!(inventory.is_empty());
    }
}
