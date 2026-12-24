//! `TelemetryUsage:PublishTelemetryUsageMetrics`, every five minutes: the
//! telemetry each resource of a project sent, as the
//! `oneuptime.telemetry.usage.bytes` metric (Node's `TelemetryUsageMetrics`),
//! so usage can be charted and alerted on within minutes, for every project
//! that publishes it (`Project.publishTelemetryUsageMetrics`).
//!
//! The ingest counts each batch's bytes per signal and resource in
//! five-minute buckets ([`ou_telemetry::ingest_attribution::counter`]). The
//! sweep posts every finished bucket still kept - a point per signal and
//! resource, at the time the bucket started, keyed to the resource so whoever
//! may read its telemetry may read its usage - and forgets it. A bucket is
//! kept for an hour, so a sweep that could not run loses nothing.
//!
//! Nothing is posted, never a 0, when the counters cannot be read.

use crate::rum::replay_budget_metrics::monitor_metric_retention_days;
use crate::telemetry_usage::billed::TELEMETRY_USAGE_METRIC_NAMES;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::clients::Client;
use fred::interfaces::ClientLike;
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::ClickHouseClient;
use ou_telemetry::ingest_attribution::counter::{
    delete_usage, list_usage_projects, read_usage, usage_bucket_id, usage_bucket_start, UsageEntry,
    USAGE_BUCKET_MINUTES, USAGE_COUNTER_TTL_SECONDS,
};
use ou_telemetry::ingest_attribution::settings::read_usage_metric_projects;
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use ou_telemetry::{SERVICE_ENTITY_TYPE, UNKNOWN_ENTITY_TYPE};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// The job's name (`PUBLISH_TELEMETRY_USAGE_METRICS_JOB_NAME`).
pub const PUBLISH_TELEMETRY_USAGE_METRICS: &str = "TelemetryUsage:PublishTelemetryUsageMetrics";

/// Projects per page (`TELEMETRY_USAGE_SWEEP_PAGE_SIZE`).
pub const USAGE_SWEEP_PAGE_SIZE: usize = 500;

/// Pages failing in a row that end a sweep: ClickHouse is down for everyone
/// (`TELEMETRY_USAGE_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES`).
pub const USAGE_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES: u32 = 3;

/// How long a sweep may go on: before the next tick (`SWEEP_DEADLINE_SECONDS`).
pub const SWEEP_DEADLINE_SECONDS: i64 = 210;

/// The series (`TelemetryUsageMetricType.UsageBytes`).
pub const USAGE_BYTES: &str = TELEMETRY_USAGE_METRIC_NAMES[0];

/// The series' description, as the metric catalog shows it
/// (`TelemetryUsageMetricTypeUtil.getDescription`).
pub fn metric_description() -> String {
    format!("Telemetry bytes a service or resource sent in {USAGE_BUCKET_MINUTES}\u{a0}minutes, decompressed, counted as they arrived, as ingestion budgets count them. One series per signal and resource: filter on the signal, resourceType and resourceName attributes. Written every {USAGE_BUCKET_MINUTES}\u{a0}minutes while the project publishes its usage as metrics, and only for what sent anything. Not counted as usage, nor billed.")
}

/// The buckets finished by `now` that may still be kept, oldest first
/// (`getFinishedBucketIds`).
pub fn finished_bucket_ids(now: DateTime<Utc>) -> impl Iterator<Item = i64> {
    let current = usage_bucket_id(now);
    let kept = USAGE_COUNTER_TTL_SECONDS / (USAGE_BUCKET_MINUTES * 60);
    current - kept..current
}

/// The points of one project's usage in a bucket (`buildRows`): a resource's
/// keyed to it, and telemetry filed under no resource keyed to the project.
pub fn usage_rows(
    project_id: Uuid,
    entries: &[UsageEntry],
    bucket_start: DateTime<Utc>,
    created_at: DateTime<Utc>,
    retention_date: DateTime<Utc>,
) -> Vec<Value> {
    let date_time = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S").to_string();
    let time = date_time(bucket_start);
    let time_unix_nano = (i128::from(bucket_start.timestamp_millis()) * 1_000_000).to_string();
    entries
        .iter()
        .filter(|entry| entry.bytes > 0)
        .map(|entry| {
            let resource_id = Uuid::parse_str(entry.resource_id.trim())
                .ok()
                .filter(|id| *id != project_id);
            let resource_type = match resource_id {
                Some(_) if !entry.resource_type.is_empty() => entry.resource_type.as_str(),
                _ => UNKNOWN_ENTITY_TYPE,
            };
            let entity_id = resource_id.unwrap_or(project_id).to_string();
            let mut attributes: Map<String, Value> = Map::new();
            for (key, value) in [
                ("projectId", project_id.to_string()),
                ("signal", entry.signal_slug.clone()),
                ("resourceType", resource_type.to_string()),
                ("resourceId", entity_id.clone()),
            ] {
                attributes.insert(key.to_string(), Value::String(value));
            }
            if !entry.resource_name.trim().is_empty() {
                attributes.insert("resourceName".to_string(), json!(entry.resource_name));
            }
            if resource_type == SERVICE_ENTITY_TYPE {
                // What every other row of the service carries.
                attributes.insert("oneuptime.service.id".to_string(), json!(entity_id));
                attributes.insert(
                    "oneuptime.service.name".to_string(),
                    json!(entry.resource_name),
                );
            }
            let attribute_keys: BTreeSet<&String> = attributes.keys().collect();
            json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": date_time(created_at),
                "projectId": project_id.to_string(),
                "primaryEntityId": entity_id,
                "primaryEntityType": resource_type,
                "name": USAGE_BYTES,
                "aggregationTemporality": "Delta",
                "metricPointType": "Sum",
                "time": time,
                "startTime": time,
                "timeUnixNano": time_unix_nano,
                "startTimeUnixNano": time_unix_nano,
                "attributeKeys": attribute_keys,
                "attributes": attributes,
                "isMonotonic": true,
                "count": null,
                "sum": null,
                "min": null,
                "max": null,
                "bucketCounts": [],
                "explicitBounds": [],
                "value": entry.bytes,
                "retentionDate": date_time(retention_date),
            })
        })
        .collect()
}

/// What a sweep did (`TelemetryUsageSweepSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSweepSummary {
    /// Why it stopped (`TelemetryUsageSweepStopReason`).
    pub stop_reason: &'static str,
    /// Buckets that counted anything.
    pub buckets_read: u64,
    /// Projects whose counts were read, once a bucket.
    pub projects_scanned: u64,
    /// Pages that could not be published.
    pub pages_failed: u32,
    /// Points written.
    pub rows_written: u64,
}

/// Where a sweep reads and writes.
struct UsageSweep<'a> {
    deps: &'a ExecutorDeps,
    clickhouse: &'a ClickHouseClient,
    valkey: &'a Client,
    publishing: HashSet<Uuid>,
    now: DateTime<Utc>,
    retention_date: DateTime<Utc>,
    // The projects whose catalog holds the series already.
    registered: HashSet<Uuid>,
}

impl UsageSweep<'_> {
    /// Posts what a page's projects counted in a bucket, then forgets it: the
    /// points written, or none when the counters cannot be read
    /// (`publishPage`). A project that no longer publishes its usage has its
    /// counts forgotten unposted.
    async fn publish_page(
        &mut self,
        bucket_id: i64,
        project_ids: &[String],
    ) -> Result<Option<u64>, String> {
        let usage = match read_usage(self.valkey, bucket_id, project_ids).await {
            Ok(usage) => usage,
            Err(error) => {
                tracing::warn!(%error, "TelemetryIngestAttributionCounter: could not read {} project(s)' usage in bucket {bucket_id}", project_ids.len());
                return Ok(None);
            }
        };
        let bucket_start = usage_bucket_start(bucket_id);
        let mut body: Vec<u8> = Vec::new();
        let mut rows_written = 0;
        let mut services: Vec<(Uuid, Vec<String>)> = Vec::new();
        for (project_id, entries) in project_ids.iter().zip(&usage) {
            let Some(project_id) = Uuid::parse_str(project_id)
                .ok()
                .filter(|project_id| self.publishing.contains(project_id))
            else {
                continue;
            };
            let rows = usage_rows(
                project_id,
                entries,
                bucket_start,
                self.now,
                self.retention_date,
            );
            if rows.is_empty() {
                continue;
            }
            for row in &rows {
                serde_json::to_writer(&mut body, row).map_err(|error| error.to_string())?;
                body.push(b'\n');
            }
            rows_written += u64::try_from(rows.len()).unwrap_or(u64::MAX);
            let service_ids: BTreeSet<String> = rows
                .iter()
                .filter(|row| row["primaryEntityType"] == SERVICE_ENTITY_TYPE)
                .filter_map(|row| row["primaryEntityId"].as_str().map(str::to_string))
                .collect();
            services.push((project_id, service_ids.into_iter().collect()));
        }
        if !body.is_empty() {
            // The bucket is forgotten once it is published, and read again until then.
            let written = self
                .clickhouse
                .insert_json_each_row_bytes("MetricItemV3", &body);
            of_kept_rows(written)
                .await
                .map_err(|error| error.to_string())?;
            self.register_metric_name(services).await;
        }
        if let Err(error) = delete_usage(self.valkey, bucket_id, project_ids).await {
            tracing::warn!(%error, "TelemetryIngestAttributionCounter: could not forget bucket {bucket_id}'s published usage");
        }
        Ok(Some(rows_written))
    }

    /// Puts the series in each project's metric catalog, with its unit and
    /// its services, once a project a sweep (`registerMetricNames`).
    async fn register_metric_name(&mut self, services: Vec<(Uuid, Vec<String>)>) {
        for (project_id, service_ids) in services {
            if !self.registered.insert(project_id) {
                continue;
            }
            index_metric_name_service_name_map(
                &self.deps.pool,
                &self.deps.service,
                self.deps.valkey.as_deref(),
                &project_id.to_string(),
                &[MetricTypeEntry {
                    name: USAGE_BYTES.to_string(),
                    description: Some(metric_description()),
                    unit: Some("By".to_string()),
                    service_ids,
                    ..MetricTypeEntry::default()
                }],
            )
            .await;
        }
    }
}

/// Posts every finished bucket still kept, oldest first, a page of projects
/// at a time, until `should_continue` says no or the sweep's deadline passes
/// (`publishAll`).
pub async fn publish_all(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    now: DateTime<Utc>,
    should_continue: &(dyn Fn() -> bool + Send + Sync),
) -> Result<UsageSweepSummary, sqlx::Error> {
    let mut summary = UsageSweepSummary {
        stop_reason: "done",
        buckets_read: 0,
        projects_scanned: 0,
        pages_failed: 0,
        rows_written: 0,
    };
    let Some(valkey) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| client.is_connected())
    else {
        summary.stop_reason = "counters-unavailable";
        return Ok(summary);
    };
    let mut sweep = UsageSweep {
        deps,
        clickhouse,
        valkey,
        // Read now, and its failure the run's: a project taken for one that
        // publishes nothing would have its counts forgotten.
        publishing: read_usage_metric_projects(&deps.pool).await?,
        now,
        retention_date: now + ChronoDuration::days(monitor_metric_retention_days(&deps.pool).await),
        registered: HashSet::new(),
    };
    let stop_at = now + ChronoDuration::seconds(SWEEP_DEADLINE_SECONDS);
    let mut consecutive_failed = 0;
    for bucket_id in finished_bucket_ids(now) {
        let projects = match list_usage_projects(valkey, bucket_id).await {
            Ok(projects) => projects,
            Err(error) => {
                tracing::warn!(%error, "TelemetryIngestAttributionCounter: could not list the projects that counted usage in bucket {bucket_id}");
                summary.stop_reason = "counters-unavailable";
                return Ok(summary);
            }
        };
        if projects.is_empty() {
            continue;
        }
        summary.buckets_read += 1;
        for page in projects.chunks(USAGE_SWEEP_PAGE_SIZE) {
            if !should_continue() || Utc::now() >= stop_at {
                summary.stop_reason = "deadline";
                return Ok(summary);
            }
            summary.projects_scanned += u64::try_from(page.len()).unwrap_or(u64::MAX);
            match sweep.publish_page(bucket_id, page).await {
                Ok(Some(rows)) => {
                    summary.rows_written += rows;
                    consecutive_failed = 0;
                }
                Ok(None) => {
                    summary.stop_reason = "counters-unavailable";
                    return Ok(summary);
                }
                Err(error) => {
                    summary.pages_failed += 1;
                    consecutive_failed += 1;
                    tracing::error!("TelemetryUsageMetrics: could not publish {} project(s)' usage of bucket {bucket_id}; the next sweep tries again: {error}", page.len());
                    if consecutive_failed >= USAGE_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES {
                        summary.stop_reason = "too-many-failed-pages";
                        return Ok(summary);
                    }
                }
            }
        }
    }
    Ok(summary)
}

/// Runs [`PUBLISH_TELEMETRY_USAGE_METRICS`] as the worker runs it.
#[derive(Debug)]
pub struct PublishTelemetryUsageMetrics {
    deps: ExecutorDeps,
}

impl PublishTelemetryUsageMetrics {
    /// The job, reading and writing through `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for PublishTelemetryUsageMetrics {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(clickhouse) = self.deps.clickhouse.as_ref() else {
            return Err(HandlerError::Failed(format!(
                "{PUBLISH_TELEMETRY_USAGE_METRICS} needs ClickHouse, where the series is written, and this server has none."
            )));
        };
        let deadline = ctx.deadline.clone();
        let summary = publish_all(&self.deps, clickhouse, Utc::now(), &move || {
            !deadline.has_passed()
        })
        .await
        .map_err(failed)?;
        let words = format!(
            "{PUBLISH_TELEMETRY_USAGE_METRICS}: {}, {} row(s) for {} project(s) in {} bucket(s).",
            summary.stop_reason,
            summary.rows_written,
            summary.projects_scanned,
            summary.buckets_read
        );
        tracing::debug!("{words}");
        Ok(JobExecutionResult {
            records_processed: summary.rows_written,
            summary: words,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, hour, minute, 30)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn the_last_hours_finished_buckets_are_posted_oldest_first() {
        let starts: Vec<String> = finished_bucket_ids(at(10, 7))
            .map(|bucket| usage_bucket_start(bucket).format("%H:%M").to_string())
            .collect();
        assert_eq!(starts.len(), 12);
        assert_eq!(starts.first().map(String::as_str), Some("09:05"));
        // Not the one still counting, which started at 10:05.
        assert_eq!(starts.last().map(String::as_str), Some("10:00"));
    }

    #[test]
    fn a_point_is_keyed_to_its_resource_and_carries_whose_it_is() {
        let project = Uuid::from_u128(1);
        let service = Uuid::from_u128(2);
        let entry =
            |resource_type: &str, resource_id: String, resource_name: &str, bytes| UsageEntry {
                signal_slug: "traces".to_string(),
                resource_type: resource_type.to_string(),
                resource_id,
                resource_name: resource_name.to_string(),
                bytes,
            };
        let rows = usage_rows(
            project,
            &[
                entry("OpenTelemetry", service.to_string(), "checkout", 4_096),
                entry("Host", Uuid::from_u128(3).to_string(), "host/web-1", 12),
                entry("Unknown", project.to_string(), "Unknown Service", 7),
                entry("Host", Uuid::from_u128(4).to_string(), "host/idle", 0),
            ],
            usage_bucket_start(usage_bucket_id(at(10, 7))),
            at(10, 11),
            at(11, 0),
        );
        assert_eq!(rows.len(), 3, "{rows:?}");
        let checkout = &rows[0];
        assert_eq!(checkout["name"], "oneuptime.telemetry.usage.bytes");
        assert_eq!(checkout["value"], 4_096);
        assert_eq!(checkout["metricPointType"], "Sum");
        assert_eq!(checkout["aggregationTemporality"], "Delta");
        assert_eq!(checkout["primaryEntityId"], service.to_string());
        assert_eq!(checkout["primaryEntityType"], "OpenTelemetry");
        assert_eq!(checkout["time"], "2026-12-14 10:05:00");
        assert_eq!(checkout["timeUnixNano"], "1797242700000000000");
        assert_eq!(
            checkout["attributes"],
            json!({
                "projectId": project.to_string(),
                "signal": "traces",
                "resourceType": "OpenTelemetry",
                "resourceId": service.to_string(),
                "resourceName": "checkout",
                "oneuptime.service.id": service.to_string(),
                "oneuptime.service.name": "checkout",
            })
        );
        assert_eq!(rows[1]["attributes"]["resourceName"], "host/web-1");
        assert!(rows[1]["attributes"].get("oneuptime.service.id").is_none());
        // What no resource sent is the project's own.
        assert_eq!(rows[2]["primaryEntityId"], project.to_string());
        assert_eq!(rows[2]["primaryEntityType"], "Unknown");
    }
}
