//! `OpenStack:RefreshCapacity` (Node's `App/FeatureSet/Workers/Jobs/OpenStack/RefreshCapacity.ts`
//! and `Common/Server/Utils/OpenStack/OpenStackCapacityRefresh.ts`).
//!
//! Every two minutes, the Placement scrape's own pace, for each cloud that is reporting:
//!
//! 1. works out what its inventory adds up to ([`ou_openstack::capacity_refresh`]),
//! 2. keeps the answer on the cloud (`capacitySnapshot`), which is all the Capacity page reads,
//! 3. writes the series the capacity alert templates read, through the metrics ingest as any
//!    other metric ([`ou_openstack::capacity_series`]).
//!
//! A cloud that stopped reporting is left as it was: its page says how old this is, and its
//! series stop too, so what's silent reads as silent. One cloud at a time, so one that fails
//! costs the others nothing; none is started once the run's deadline has passed, and the next
//! run starts with the clouds this one did not reach (`JobRotation`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::{
    parse_datetime_value, AggregateRequest, AggregationInterval, AggregationType, ClickHouseClient,
    MetricRollupRouter, MetricRoutingHints,
};
use ou_openstack::capacity::InstancesOnHost;
use ou_openstack::capacity_refresh::{
    is_due, real_usage_from_peaks, refresh_snapshot, with_forecasts, CapacityRows, HostPeak,
    PreviousSnapshot, RefreshReads, FORECAST_READ_ROW_LIMIT, REAL_USAGE_READ_ROW_LIMIT,
    REAL_USAGE_WINDOW_HOURS,
};
use ou_openstack::capacity_series::{
    capacity_resource_metrics, ALLOCATED_SERIES, REGION_ATTRIBUTE, SERIES_LABELS,
};
use ou_openstack::capacity_snapshot::{
    CapacitySnapshot, ResourceRow, FORECAST_EVERY_MINUTES, FORECAST_WINDOW_HOURS,
    MISMATCH_EVERY_MINUTES,
};
use ou_openstack::forecast::{read_capacity_history, HistoryPoint};
use ou_openstack::js::iso;
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::TelemetryImporter;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The job's name, as Node's `RunCron` knows it.
pub const OPENSTACK_REFRESH_CAPACITY_JOB: &str = "OpenStack:RefreshCapacity";

/// The resource attribute the OpenStack agent stamps on every batch, which every read of a
/// cloud's series goes through (`OPENSTACK_CLOUD_RESOURCE_ATTRIBUTE`).
pub const OPENSTACK_CLOUD_RESOURCE_ATTRIBUTE: &str = "resource.openstack.cloud.name";

/// What libvirt's or Ceilometer's exporter reports of what a hypervisor's instances use
/// (`OpenStackHypervisorMetric.InstancesCpuUtilization` and `...MemoryUtilization`).
pub const INSTANCES_CPU_UTILIZATION: &str = "openstack.hypervisor.instances.cpu.utilization";
/// See [`INSTANCES_CPU_UTILIZATION`].
pub const INSTANCES_MEMORY_UTILIZATION: &str = "openstack.hypervisor.instances.memory.utilization";
/// The attribute those name the hypervisor by (`OPENSTACK_HYPERVISOR_ATTRIBUTE`).
pub const HYPERVISOR_ATTRIBUTE: &str = "hostname";

/// The most rows of each kind one cloud's capacity reads (`OPENSTACK_TOPOLOGY_STRUCTURE_LIMIT`,
/// `OPENSTACK_CAPACITY_FLAVOR_ROWS`, `OPENSTACK_CAPACITY_POOL_ROWS`).
const STRUCTURE_ROWS: i64 = 20_000;
const FLAVOR_ROWS: i64 = 5_000;
const POOL_ROWS: i64 = 2_000;
/// The most instance groups one read holds (`OPENSTACK_CAPACITY_INSTANCES_ON_HOSTS_ROWS`): past
/// it, a part of the answer would read as instances missing from hosts.
const INSTANCES_ON_HOSTS_ROWS: i64 = 200_000;

/// Instance statuses on the way to something else (`OPENSTACK_INSTANCE_TRANSITIONAL_STATUSES`).
const INSTANCE_TRANSITIONAL_STATUSES: [&str; 10] = [
    "BUILD",
    "BUILD(spawning)",
    "REBUILD",
    "RESIZE",
    "VERIFY_RESIZE",
    "REVERT_RESIZE",
    "MIGRATING",
    "REBOOT",
    "HARD_REBOOT",
    "PASSWORD",
];

/// The stores a run reads and writes.
#[derive(Clone, Copy)]
pub struct CapacityStores<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The metric store, where history and what hosts use are read; `None` where the process
    /// has none, and then neither is read and both stay as they were.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Where the capacity series are handed to the metrics ingest.
    pub importer: Option<&'a dyn TelemetryImporter>,
    /// Where the rotation keeps its place.
    pub cache: &'a dyn CacheBackend,
}

impl std::fmt::Debug for CapacityStores<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapacityStores")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_importer", &self.importer.is_some())
            .finish_non_exhaustive()
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapacityRun {
    /// The clouds whose snapshot was kept.
    pub refreshed: u64,
    /// The clouds a run started and could not finish, each with why.
    pub failed: Vec<String>,
    /// The clouds reporting.
    pub clouds: usize,
}

impl CapacityRun {
    /// The run's summary.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "Worked out the capacity of {} of {} reporting OpenStack cloud(s).",
            self.refreshed, self.clouds
        );
        if !self.failed.is_empty() {
            summary.push_str(&format!(
                " {} could not be refreshed: {}",
                self.failed.len(),
                self.failed.join("; ")
            ));
        }
        summary
    }
}

/// A cloud that is reporting.
#[derive(Debug, Clone)]
struct ReportingCloud {
    id: Uuid,
    project_id: Option<Uuid>,
    name: Option<String>,
    snapshot: Option<Value>,
}

/// `OpenStack:RefreshCapacity`: every cloud that is reporting, from just after where the last
/// run stopped, until `deadline`.
pub async fn run_openstack_refresh_capacity(
    stores: CapacityStores<'_>,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<CapacityRun, sqlx::Error> {
    let clouds: Vec<ReportingCloud> = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "capacitySnapshot"
           FROM "OpenStackCloud"
           WHERE "otelCollectorStatus" = 'connected' AND "deletedAt" IS NULL"#,
    )
    .fetch_all(stores.pool)
    .await?
    .into_iter()
    .map(|row| -> Result<ReportingCloud, sqlx::Error> {
        Ok(ReportingCloud {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            snapshot: row.try_get("capacitySnapshot")?,
        })
    })
    .collect::<Result<_, _>>()?;

    let mut run = CapacityRun {
        clouds: clouds.len(),
        ..CapacityRun::default()
    };
    let cursor = read_cursor(stores.cache, OPENSTACK_REFRESH_CAPACITY_JOB).await;
    let ordered = order_for_rotation(
        clouds,
        |cloud| Some(cloud.id.to_string()),
        cursor.as_deref(),
    );
    let mut rotation = RotationRun::new(stores.cache, OPENSTACK_REFRESH_CAPACITY_JOB);
    for (key, cloud) in &ordered {
        if !rotation.begin(key, deadline).await {
            break;
        }
        let (Some(project_id), Some(name)) = (
            cloud.project_id,
            cloud.name.as_deref().filter(|name| !name.is_empty()),
        ) else {
            continue;
        };
        match refresh_cloud(
            stores,
            project_id,
            cloud.id,
            name,
            cloud.snapshot.as_ref(),
            now,
        )
        .await
        {
            Ok(()) => run.refreshed += 1,
            Err(error) => {
                tracing::error!(
                    "{OPENSTACK_REFRESH_CAPACITY_JOB}: cloud {}: {error}",
                    cloud.id
                );
                one_failed("OpenStack clouds", &error);
                run.failed.push(format!("cloud {}: {error}", cloud.id));
            }
        }
    }
    rotation.finish(ordered.len());
    Ok(run)
}

/// One cloud: worked out, kept and written.
async fn refresh_cloud(
    stores: CapacityStores<'_>,
    project_id: Uuid,
    cloud_id: Uuid,
    cloud_name: &str,
    previous_snapshot: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let previous = PreviousSnapshot::from_value(previous_snapshot);
    let rows = read_capacity_rows(stores.pool, project_id, cloud_id)
        .await
        .map_err(|error| format!("its inventory could not be read: {error}"))?;

    let instances = if is_due(
        previous.mismatches_checked_at.as_deref(),
        MISMATCH_EVERY_MINUTES,
        now,
    ) {
        match read_instances_on_hosts(stores.pool, project_id, cloud_id).await {
            Ok(instances) => instances,
            Err(error) => {
                tracing::warn!(
                    "OpenStack cloud {cloud_id}: its instances by host could not be read: {error}"
                );
                None
            }
        }
    } else {
        None
    };

    let forecasts_due = is_due(
        previous.forecasts_read_at.as_deref(),
        FORECAST_EVERY_MINUTES,
        now,
    );
    let real_usage = match (forecasts_due, stores.clickhouse) {
        (true, Some(clickhouse)) => {
            match read_real_usage(clickhouse, project_id, cloud_name, now).await {
                Ok(usage) => Some(usage),
                Err(error) => {
                    tracing::warn!(
                        "OpenStack cloud {cloud_name}: what its hosts really use could not be read: {error}"
                    );
                    None
                }
            }
        }
        _ => None,
    };

    let mut snapshot = refresh_snapshot(
        &rows,
        &previous,
        &RefreshReads {
            instances,
            real_usage,
        },
        now,
    );

    if forecasts_due {
        match stores.clickhouse {
            Some(clickhouse) => match read_history(clickhouse, project_id, cloud_name, now).await {
                Ok(points) => {
                    snapshot = with_forecasts(snapshot, &read_capacity_history(&points), now);
                }
                Err(error) => tracing::warn!(
                    "OpenStack cloud {cloud_name}: its capacity history could not be read, so its forecasts stay as they were: {error}"
                ),
            },
            None => tracing::warn!(
                "OpenStack cloud {cloud_name}: this process has no metric store to read its capacity history from, so its forecasts stay as they were"
            ),
        }
    }

    save_snapshot(stores.pool, cloud_id, &snapshot, now)
        .await
        .map_err(|error| format!("its snapshot could not be kept: {error}"))?;

    let resource_metrics = capacity_resource_metrics(cloud_name, now, &snapshot);
    if resource_metrics.is_empty() {
        return Ok(());
    }
    let Some(importer) = stores.importer else {
        return Err(
            "its capacity series were not written: this process hands no telemetry to the metrics ingest"
                .to_string(),
        );
    };
    importer
        .import_metrics(
            project_id,
            &cloud_id.to_string(),
            &json!({ "resourceMetrics": resource_metrics }),
        )
        .await
        .map(|_| ())
        .map_err(|error| format!("its capacity series could not be written: {error}"))
}

/// One row of `OpenStackResource`, with the columns capacity reads.
fn resource_row(row: &sqlx::postgres::PgRow) -> Result<ResourceRow, sqlx::Error> {
    // `toRowWithNumbers`: a bigint column is a number, as `parseFloat` reads its text.
    let whole = |value: Option<i64>| value.map(|value| json!(value));
    Ok(ResourceRow {
        external_id: row.try_get("externalId")?,
        name: row.try_get("name")?,
        region_name: row.try_get("regionName")?,
        availability_zone: row.try_get("availabilityZone")?,
        hypervisor_name: row.try_get("hypervisorName")?,
        status: row.try_get("status")?,
        admin_state: row.try_get("adminState")?,
        instance_count: row
            .try_get::<Option<i32>, _>("instanceCount")?
            .map(f64::from),
        vcpu_capacity: whole(
            row.try_get::<Option<i32>, _>("vcpuCapacity")?
                .map(i64::from),
        ),
        memory_capacity_bytes: whole(row.try_get("memoryCapacityBytes")?),
        disk_capacity_bytes: whole(row.try_get("diskCapacityBytes")?),
        disk_allocated_bytes: whole(row.try_get("diskAllocatedBytes")?),
        facts: row.try_get("facts")?,
    })
}

/// `OpenStackResourceService.getCapacityRows`: hypervisors, flavors, pools and external networks
/// stay few at any size, and one indexed read each brings only the columns a sum needs.
pub async fn read_capacity_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<CapacityRows, sqlx::Error> {
    async fn read(
        pool: &PgPool,
        project_id: Uuid,
        cloud_id: Uuid,
        kind: &str,
        limit: i64,
        external_only: bool,
    ) -> Result<Vec<ResourceRow>, sqlx::Error> {
        sqlx::query(
            r#"SELECT "externalId", "name", "regionName", "availabilityZone", "hypervisorName",
                      "status", "adminState", "instanceCount", "vcpuCapacity", "memoryCapacityBytes",
                      "diskCapacityBytes", "diskAllocatedBytes", "facts"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2
                 AND "kind" = $3 AND "deletedAt" IS NULL
                 AND (NOT $5 OR "facts"->>'isExternal' = 'true')
               ORDER BY "externalId" ASC
               LIMIT $4"#,
        )
            .bind(project_id)
            .bind(cloud_id)
            .bind(kind)
            .bind(limit)
            .bind(external_only)
            .fetch_all(pool)
            .await?
            .iter()
            .map(resource_row)
            .collect()
    }
    Ok(CapacityRows {
        hypervisors: read(
            pool,
            project_id,
            cloud_id,
            "Hypervisor",
            STRUCTURE_ROWS,
            false,
        )
        .await?,
        bare_metal_providers: read(
            pool,
            project_id,
            cloud_id,
            "PlacementProvider",
            STRUCTURE_ROWS,
            false,
        )
        .await?,
        flavors: read(pool, project_id, cloud_id, "Flavor", FLAVOR_ROWS, false).await?,
        storage_pools: read(pool, project_id, cloud_id, "StoragePool", POOL_ROWS, false).await?,
        external_networks: read(pool, project_id, cloud_id, "Network", POOL_ROWS, true).await?,
    })
}

/// `OpenStackResourceService.getInstancesOnHosts`: how many instances of each flavor each host
/// holds, and how many of those are on their way somewhere. `None` when there's more than a
/// read holds.
pub async fn read_instances_on_hosts(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<Option<Vec<InstancesOnHost>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "regionName", "hypervisorName", "facts"->>'flavorId' AS "flavorId",
                  COUNT(*)::text AS "count",
                  COUNT(*) FILTER (WHERE "status" = ANY($3::text[]))::text AS "movingCount"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Instance' AND "deletedAt" IS NULL
             AND "hypervisorName" IS NOT NULL
           GROUP BY "regionName", "hypervisorName", "facts"->>'flavorId'
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(INSTANCE_TRANSITIONAL_STATUSES.map(str::to_string).to_vec())
    .bind(INSTANCES_ON_HOSTS_ROWS)
    .fetch_all(pool)
    .await?;
    if i64::try_from(rows.len()).unwrap_or(i64::MAX) >= INSTANCES_ON_HOSTS_ROWS {
        return Ok(None);
    }
    let count = |text: Option<String>| -> f64 {
        let parsed = ou_openstack::js::parse_int(text.as_deref().unwrap_or(""));
        if parsed.is_nan() {
            0.0
        } else {
            parsed
        }
    };
    rows.iter()
        .map(|row| -> Result<InstancesOnHost, sqlx::Error> {
            Ok(InstancesOnHost {
                region_name: row.try_get("regionName")?,
                hypervisor_name: row
                    .try_get::<Option<String>, _>("hypervisorName")?
                    .unwrap_or_default(),
                flavor_id: row.try_get("flavorId")?,
                count: count(row.try_get("count")?),
                moving_count: count(row.try_get("movingCount")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// One of `readGrouped`'s reads of a cloud's own series.
#[derive(Debug)]
struct GroupedRead<'a> {
    project_id: Uuid,
    cloud_name: &'a str,
    metric_name: &'a str,
    window: (DateTime<Utc>, DateTime<Utc>),
    interval: AggregationInterval,
    limit: u32,
    keys: Vec<String>,
}

/// `readGrouped`: the largest value of a metric over a window from the cloud's own batches,
/// by an interval, grouped by some of its attributes.
async fn read_grouped(
    clickhouse: &ClickHouseClient,
    read: GroupedRead<'_>,
) -> Result<Vec<Value>, String> {
    let GroupedRead {
        project_id,
        cloud_name,
        metric_name,
        window: (start, end),
        interval,
        limit,
        keys,
    } = read;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "time".to_string(),
        json!({ "_type": "InBetween", "startValue": iso(start), "endValue": iso(end) }),
    );
    query.insert("name".to_string(), json!(metric_name));
    query.insert(
        "attributes".to_string(),
        json!({ OPENSTACK_CLOUD_RESOURCE_ATTRIBUTE: cloud_name }),
    );
    let request = AggregateRequest {
        query,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Max,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(interval),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: keys,
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit,
        skip: 0,
    };
    let plan = MetricRollupRouter::new(clickhouse.database())
        .route_aggregate(&request, &MetricRoutingHints::default())
        .map_err(|error| error.to_string())?;
    clickhouse
        .query_readonly_statement_json_values(&plan.compiled.statement, &plan.compiled.settings)
        .await
        .map_err(|error| error.to_string())
}

/// A value the metric store answered, as `Number(point.value)` reads it.
fn value_of(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => ou_kubernetes::js_builtins::string_to_number(text),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// `readRealUsage`: what hypervisors really use, each one's peak over the last day, from what
/// libvirt's or Ceilometer's exporter reports.
async fn read_real_usage(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    cloud_name: &str,
    now: DateTime<Utc>,
) -> Result<std::collections::HashMap<String, ou_openstack::capacity::HostRealUsage>, String> {
    let window = (now - ChronoDuration::hours(REAL_USAGE_WINDOW_HOURS), now);
    let peaks = |rows: Vec<Value>| -> Vec<HostPeak> {
        rows.iter()
            .map(|row| HostPeak {
                host: row["attributes"][HYPERVISOR_ATTRIBUTE]
                    .as_str()
                    .map(str::to_string),
                value: value_of(&row["value"]),
            })
            .collect()
    };
    let read = |metric_name: &'static str| {
        read_grouped(
            clickhouse,
            GroupedRead {
                project_id,
                cloud_name,
                metric_name,
                window,
                interval: AggregationInterval::Total,
                limit: REAL_USAGE_READ_ROW_LIMIT,
                keys: vec![HYPERVISOR_ATTRIBUTE.to_string()],
            },
        )
    };
    let cpu = peaks(read(INSTANCES_CPU_UTILIZATION).await?);
    let memory = peaks(read(INSTANCES_MEMORY_UTILIZATION).await?);
    Ok(real_usage_from_peaks(&cpu, &memory))
}

/// `withForecasts`' read: a week of what was allocated, one point an hour per thing that fills
/// up, grouped by the labels it was written with.
async fn read_history(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    cloud_name: &str,
    now: DateTime<Utc>,
) -> Result<Vec<HistoryPoint>, String> {
    let keys: Vec<String> = std::iter::once(REGION_ATTRIBUTE)
        .chain(SERIES_LABELS)
        .map(str::to_string)
        .collect();
    let rows = read_grouped(
        clickhouse,
        GroupedRead {
            project_id,
            cloud_name,
            metric_name: ALLOCATED_SERIES,
            window: (now - ChronoDuration::hours(FORECAST_WINDOW_HOURS), now),
            interval: AggregationInterval::Hour,
            limit: FORECAST_READ_ROW_LIMIT,
            keys,
        },
    )
    .await?;
    Ok(rows
        .iter()
        .map(|row| HistoryPoint {
            attributes: row["attributes"].as_object().cloned().unwrap_or_default(),
            time: parse_datetime_value(&row["time"])
                .ok()
                .map(|at| at.timestamp_millis() as f64),
            value: value_of(&row["value"]),
        })
        .collect())
}

/// `OpenStackCapacityRefresh.save`: the answer, kept on the cloud.
async fn save_snapshot(
    pool: &PgPool,
    cloud_id: Uuid,
    snapshot: &CapacitySnapshot,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let snapshot = serde_json::to_value(snapshot).map_err(|error| error.to_string())?;
    sqlx::query(
        r#"UPDATE "OpenStackCloud" SET "capacitySnapshot" = $2, "updatedAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(cloud_id)
    .bind(snapshot)
    .bind(now)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    #[tokio::test]
    async fn capacity_stores_debug_summary_and_closed_pool_save_snapshot(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let cache = ou_cache::LocalCacheBackend::new(16);
        let stores = CapacityStores {
            pool: &closed,
            clickhouse: None,
            importer: None,
            cache: &cache,
        };
        assert!(format!("{stores:?}").contains("CapacityStores"));

        let run_ok = CapacityRun {
            refreshed: 2,
            failed: Vec::new(),
            clouds: 2,
        };
        assert!(run_ok.summary().contains("2 of 2"));
        let run_fail = CapacityRun {
            refreshed: 1,
            failed: vec!["CloudA: timeout".to_string()],
            clouds: 2,
        };
        assert!(run_fail.summary().contains("1 could not be refreshed"));

        assert!(refresh_cloud(
            stores,
            Uuid::new_v4(),
            Uuid::new_v4(),
            "CloudA",
            None,
            Utc::now()
        )
        .await
        .is_err());
        Ok(())
    }
}
