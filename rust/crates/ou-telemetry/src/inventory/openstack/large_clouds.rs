//! A large cloud (`OpenStackSummaryMode`): past five thousand instances, only the series of
//! the projects its cloud chose are kept, with those of an instance or a volume that is not
//! settled, and two series written here say how many instances each status and each project
//! holds. Its inventory is counted once a minute and not at every batch.

use super::instances::InstanceMetricsOptions;
use super::service;
use super::store::{Cloud, InstanceCount};
use super::{REGION_ATTRIBUTE, SERVICE_LABEL};
use crate::inventory::snapshot::text_label;
use crate::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric,
    OtlpMetricData, OtlpResource, ResourceMetrics, ScopeMetrics,
};
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// `OPENSTACK_SUMMARY_MODE_INSTANCE_LIMIT`.
const SUMMARY_MODE_INSTANCE_LIMIT: i64 = 5000;

/// `OPENSTACK_INSTANCES_BY_STATUS_SERIES`.
pub const INSTANCES_BY_STATUS_SERIES: &str = "openstack_nova_instances_by_status";
/// `OPENSTACK_INSTANCES_BY_PROJECT_SERIES`.
pub const INSTANCES_BY_PROJECT_SERIES: &str = "openstack_nova_instances_by_project";

/// The scope the two series come under (`SCOPE_NAME`).
const SUMMARY_SCOPE_NAME: &str = "oneuptime-openstack-summary";

const CHOICE_TTL: Duration = Duration::from_secs(60);
const RECOUNT_EVERY: Duration = Duration::from_secs(60);
const LARGE_CLOUD_TTL: Duration = Duration::from_secs(30 * 60);
const SUMMARY_SERIES_EVERY: Duration = Duration::from_secs(110);
const MAX_CLOUDS: usize = 5000;

static CHOICES: LazyLock<Mutex<TtlCache<Arc<CloudChoice>>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_CLOUDS)));
static LARGE_CLOUDS: LazyLock<Mutex<TtlCache<()>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_CLOUDS)));
static RECOUNTED: LazyLock<Mutex<TtlCache<()>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_CLOUDS)));
static SERIES_WRITTEN: LazyLock<Mutex<TtlCache<()>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(MAX_CLOUDS)));

/// What a cloud's row says of which series are kept.
#[derive(Debug, Clone, Default)]
pub struct CloudChoice {
    /// What its people chose.
    pub options: InstanceMetricsOptions,
    /// How many instances it held when it was last counted.
    pub instance_count: i64,
    /// Its name.
    pub name: String,
}

impl CloudChoice {
    /// `isOpenStackSummaryMode`.
    pub fn is_summary_mode(&self) -> bool {
        !self.options.keeps_all() && self.instance_count > SUMMARY_MODE_INSTANCE_LIMIT
    }

    /// `isOpenStackDatapointKept`: whether a large cloud keeps a reading of `metric`.
    pub fn keeps(&self, metric: &str, labels: &[KeyValue]) -> bool {
        // `OPENSTACK_SUMMARY_MODE_SERIES` and `SETTLED_STATUSES`.
        let settled: &[&str] = match metric {
            "openstack_nova_server_status" => &[
                "ACTIVE",
                "SHUTOFF",
                "SUSPENDED",
                "PAUSED",
                "SHELVED",
                "SHELVED_OFFLOADED",
            ],
            "openstack_cinder_volume_gb" | "openstack_cinder_volume_status" => {
                &["available", "in-use"]
            }
            "openstack_nova_server_local_gb"
            | "openstack_placement_resource_provider_allocations" => return false,
            _ => return true,
        };
        if text_label(labels, "tenant_id")
            .is_some_and(|project| self.options.project_ids.iter().any(|kept| kept == project))
        {
            return true;
        }
        !settled.contains(&text_label(labels, "status").unwrap_or(""))
    }
}

/// `readChoice`: what the cloud's row says, read once a minute. One that cannot be read
/// keeps its series.
pub async fn read_choice(pool: &PgPool, cloud_id: &str) -> Arc<CloudChoice> {
    if let Some(choice) = CHOICES.lock().get(cloud_id, Instant::now()) {
        return choice;
    }
    let read = async {
        sqlx::query(
            r#"SELECT "name", "instanceCount", "instanceMetricsOptions"
               FROM "OpenStackCloud" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .fetch_optional(pool)
        .await?
        .map(|row| {
            Ok::<_, sqlx::Error>(CloudChoice {
                options: InstanceMetricsOptions::of(
                    row.try_get::<Option<Value>, _>("instanceMetricsOptions")?
                        .as_ref(),
                ),
                instance_count: row
                    .try_get::<Option<i32>, _>("instanceCount")?
                    .unwrap_or(0)
                    .into(),
                name: row.try_get("name")?,
            })
        })
        .transpose()
    }
    .await;
    let choice = Arc::new(match read {
        Ok(choice) => choice.unwrap_or_default(),
        Err(err) => {
            tracing::warn!(
                "Whether OpenStack cloud {cloud_id} is in summary mode could not be read, so it keeps its series: {err}"
            );
            CloudChoice::default()
        }
    });
    CHOICES
        .lock()
        .set(cloud_id, choice.clone(), CHOICE_TTL, Instant::now());
    choice
}

/// `isRecountDue`: a large cloud is counted once a minute, and any other at every batch.
pub(super) fn is_recount_due(cloud_id: &str) -> bool {
    let now = Instant::now();
    !(LARGE_CLOUDS.lock().get(cloud_id, now).is_some()
        && RECOUNTED.lock().get(cloud_id, now).is_some())
}

/// `noteRecount`.
pub(super) fn note_recount(cloud_id: &str, instance_count: i64) {
    if instance_count > SUMMARY_MODE_INSTANCE_LIMIT {
        let now = Instant::now();
        LARGE_CLOUDS.lock().set(cloud_id, (), LARGE_CLOUD_TTL, now);
        RECOUNTED.lock().set(cloud_id, (), RECOUNT_EVERY, now);
    }
}

/// `getSeriesIfDue`: the two series a large cloud's instances are counted in, every two
/// minutes. Never fails: a failure is logged.
pub(super) async fn summary_series_if_due(pool: &PgPool, cloud: &Cloud) -> Option<ResourceMetrics> {
    let choice = read_choice(pool, &cloud.id).await;
    if !choice.is_summary_mode() || choice.name.is_empty() {
        return None;
    }
    {
        let now = Instant::now();
        let mut written = SERIES_WRITTEN.lock();
        if written.get(&cloud.id, now).is_some() {
            return None;
        }
        written.set(&cloud.id, (), SUMMARY_SERIES_EVERY, now);
    }
    match cloud.instance_counts(pool).await {
        Ok((by_status, by_project)) => Some(summary_resource_metrics(
            &choice.name,
            Utc::now(),
            &by_status,
            &by_project,
        )),
        Err(err) => {
            tracing::warn!(
                "OpenStack cloud {}'s summary counts were not written: {err}",
                cloud.id
            );
            None
        }
    }
}

fn text_attribute(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    }
}

/// `buildOpenStackSummaryResourceMetrics`.
fn summary_resource_metrics(
    cloud_name: &str,
    now: DateTime<Utc>,
    by_status: &[InstanceCount],
    by_project: &[InstanceCount],
) -> ResourceMetrics {
    let time_unix_nano = u64::try_from(now.timestamp_millis())
        .unwrap_or(0)
        .saturating_mul(1_000_000);
    let gauge = |name: &str, description: &str, label: &str, counts: &[InstanceCount]| {
        let points = counts
            .iter()
            .map(|count| {
                let mut attributes = vec![text_attribute(
                    label,
                    count
                        .of
                        .as_deref()
                        .filter(|of| !of.is_empty())
                        .unwrap_or("UNKNOWN"),
                )];
                if let Some(region) = count.region_name.as_deref().filter(|name| !name.is_empty()) {
                    attributes.push(text_attribute(REGION_ATTRIBUTE, region));
                }
                attributes.push(text_attribute(SERVICE_LABEL, service::COMPUTE));
                #[allow(clippy::cast_precision_loss)]
                let value = NumberValue::Double(count.count as f64);
                NumberDataPoint {
                    attributes,
                    time_unix_nano,
                    value: Some(value),
                    ..NumberDataPoint::default()
                }
            })
            .collect();
        OtlpMetric {
            name: name.to_string(),
            description: description.to_string(),
            data: OtlpMetricData::Gauge(points),
            ..OtlpMetric::default()
        }
    };
    ResourceMetrics {
        resource: Some(OtlpResource {
            attributes: vec![text_attribute("openstack.cloud.name", cloud_name)],
            ..OtlpResource::default()
        }),
        scope_metrics: vec![ScopeMetrics {
            scope: Some(InstrumentationScope {
                name: SUMMARY_SCOPE_NAME.to_string(),
                ..InstrumentationScope::default()
            }),
            metrics: vec![
                gauge(
                    INSTANCES_BY_STATUS_SERIES,
                    "How many instances are in each status.",
                    "status",
                    by_status,
                ),
                gauge(
                    INSTANCES_BY_PROJECT_SERIES,
                    "How many instances each project holds.",
                    "tenant_id",
                    by_project,
                ),
            ],
            ..ScopeMetrics::default()
        }],
        ..ResourceMetrics::default()
    }
}

/// Forgets what this process read and wrote, for tests.
pub fn clear_memory() {
    CHOICES.lock().clear();
    LARGE_CLOUDS.lock().clear();
    RECOUNTED.lock().clear();
    SERIES_WRITTEN.lock().clear();
}
