//! When a row created through `POST /api/<table>` stops being kept (Node's
//! `AnalyticsDatabaseService.setRetentionDateOnCreate` and each table's service's
//! `getRetentionDateOnCreate`), as ingest stamps the same rows:
//!
//! - logs, metrics, spans, exceptions, profiles, profile samples and security events
//!   (`TelemetryRowRetention`): from the moment the row is written, the retention the resource it
//!   names keeps its kind of telemetry for (a log's by its severity, a span's and an exception's
//!   by the span's status), then its project's, held to the project's maximum;
//! - a Kubernetes cost allocation (`KubernetesCostAllocationService`): from the start of the
//!   window it covers, its cluster's retention, else its project's;
//! - a monitor log (`MonitorLogService`): from the moment it is written, the installation's
//!   monitor log retention;
//! - a change event: [`crate::change_event_retention`].
//!
//! A resource's and a project's overrides count only while the Enterprise feature
//! `telemetry-retention` is active (`applyRetentionOverrideEdition`). Every other table's
//! service gives none, and a create must send one, as only the server may.

use chrono::{DateTime, Utc};
use ou_db_ch::statement::parse_datetime_value;
use ou_telemetry::retention_edition::overrides_count;
use ou_telemetry::{resolve_telemetry_retention_days, TelemetryPillar};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::change_event_retention::{
    add_days, change_event_retention_date, effective_max_days, parse_node_uuid,
    read_project_retention, read_resource_retention, read_server_max_days, ProjectRetention,
    ResourceRetention, CHANGE_EVENT_TABLE,
};
use crate::AnalyticsApiError;

/// The installation's monitor log retention where it says none (`DEFAULT_RETENTION_DAYS`).
const DEFAULT_MONITOR_LOG_RETENTION_IN_DAYS: i64 = 1;

/// What a table's service makes of a row's retention on create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetentionOnCreate {
    /// `TelemetryRowRetention`, for a kind of telemetry, by the bucket the row's column names.
    Telemetry(TelemetryPillar, Option<&'static str>),
    /// `KubernetesCostAllocationService`.
    KubernetesCost,
    /// `MonitorLogService`.
    MonitorLog,
    /// `ChangeEventService`.
    ChangeEvent,
}

fn retention_on_create(table: &str) -> Option<RetentionOnCreate> {
    use RetentionOnCreate::{ChangeEvent, KubernetesCost, MonitorLog, Telemetry};
    Some(match table {
        "LogItemV3" => Telemetry(TelemetryPillar::Logs, Some("severityText")),
        "MetricItemV3" => Telemetry(TelemetryPillar::Metrics, None),
        "SpanItemV3" => Telemetry(TelemetryPillar::Traces, Some("statusCode")),
        "ExceptionItemV3" => Telemetry(TelemetryPillar::Traces, Some("spanStatusCode")),
        "ProfileItemV3" | "ProfileSampleItemV3" => Telemetry(TelemetryPillar::Profiles, None),
        "SecurityEventItemV1" => Telemetry(TelemetryPillar::SecurityEvents, None),
        "KubernetesCostAllocationV1" => KubernetesCost,
        "MonitorLogV4" => MonitorLog,
        CHANGE_EVENT_TABLE => ChangeEvent,
        _ => return None,
    })
}

/// When `row` of `table`, written at `written_at`, stops being kept; none when its service gives
/// none (another table), or when the row lacks what it is worked out from (its project, the
/// resource it names, its window's start).
///
/// # Errors
///
/// When PostgreSQL cannot be read: the create fails rather than stamp the row with a retention
/// it may not have, as Node's did.
pub async fn retention_date_on_create(
    pool: &PgPool,
    table: &str,
    row: &Map<String, Value>,
    written_at: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    match retention_on_create(table) {
        None => Ok(None),
        Some(RetentionOnCreate::ChangeEvent) => {
            change_event_retention_date(Some(pool), row, written_at).await
        }
        Some(RetentionOnCreate::Telemetry(pillar, bucket_column)) => {
            let bucket = bucket_column.and_then(|column| bucket_key(row.get(column)));
            telemetry_row_retention(pool, row, written_at, pillar, bucket.as_deref()).await
        }
        Some(RetentionOnCreate::KubernetesCost) => kubernetes_cost_retention(pool, row).await,
        Some(RetentionOnCreate::MonitorLog) => Ok(add_days(
            written_at,
            monitor_log_retention_days(pool).await as f64,
        )),
    }
}

/// The bucket a row's column names (`bucketKey`): a log's severity as written, a span's status
/// code as Node's `SpanStatus` number, as the retention form keys them.
fn bucket_key(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// The text of `row`'s column, when it holds some.
fn text_of<'a>(row: &'a Map<String, Value>, column: &str) -> Option<&'a str> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// The project a row is of, its retention and maximum.
async fn project_of(
    pool: &PgPool,
    row: &Map<String, Value>,
) -> Result<Option<(Uuid, ProjectRetention, Option<f64>)>, AnalyticsApiError> {
    let Some(project) = text_of(row, "projectId").and_then(|text| Uuid::parse_str(text).ok())
    else {
        return Ok(None);
    };
    let retention = read_project_retention(pool, project).await?;
    let max = effective_max_days(
        retention.max_override_days,
        read_server_max_days(pool).await,
    );
    Ok(Some((project, retention, max)))
}

/// `TelemetryRowRetention.getRetentionDate`: the row's written time plus the retention of the
/// resource it names (`primaryEntityId`, of `primaryEntityType`: a service for none) for its kind
/// of telemetry and bucket, then its project's, held to the project's maximum. A resource of
/// another project, or an id that names none, gives the project's retention alone.
async fn telemetry_row_retention(
    pool: &PgPool,
    row: &Map<String, Value>,
    written_at: DateTime<Utc>,
    pillar: TelemetryPillar,
    bucket: Option<&str>,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(entity) = text_of(row, "primaryEntityId") else {
        return Ok(None);
    };
    let Some((project, project_retention, max)) = project_of(pool, row).await? else {
        return Ok(None);
    };
    let resource = match parse_node_uuid(entity) {
        Some(entity) => {
            read_resource_retention(pool, project, entity, text_of(row, "primaryEntityType"))
                .await?
        }
        None => ResourceRetention::default(),
    };
    let whole = |days: f64| days as i64;
    let days = resolve_telemetry_retention_days(
        pillar,
        bucket,
        resource.config.as_ref(),
        resource.days.map(whole),
        project_retention.config.as_ref(),
        Some(whole(project_retention.days)),
        max.map(whole),
    );
    Ok(add_days(written_at, days as f64))
}

/// `KubernetesCostAllocationService.getRetentionDateOnCreate`: from the start of the window the
/// allocation covers, its cluster's `retainTelemetryDataForDays` (counted while
/// `telemetry-retention` is active), else its project's, held to the project's maximum.
async fn kubernetes_cost_retention(
    pool: &PgPool,
    row: &Map<String, Value>,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let window_start = row
        .get("windowStart")
        .filter(|value| !value.is_null())
        .and_then(|value| parse_datetime_value(value).ok());
    let (Some(cluster), Some(window_start)) = (text_of(row, "kubernetesClusterId"), window_start)
    else {
        return Ok(None);
    };
    let Some((project, project_retention, max)) = project_of(pool, row).await? else {
        return Ok(None);
    };
    // An id that names no cluster gives the project's retention (`findResourceRetentionInProject`).
    let resource = match parse_node_uuid(cluster) {
        Some(cluster) => {
            read_resource_retention(pool, project, cluster, Some("KubernetesCluster")).await?
        }
        None => ResourceRetention::default(),
    };
    // `retainTelemetryDataForDays || projectRetentionInDays`, the project's alone without the
    // feature, then `clampTelemetryRetentionDays`.
    let days = match resource.days.filter(|days| *days != 0.0) {
        Some(days) if overrides_count() => days,
        _ => project_retention.days,
    };
    let days = max
        .filter(|max| *max > 0.0)
        .map_or(days, |max| days.min(max));
    Ok(add_days(window_start, days))
}

/// The installation's monitor log retention (`MonitorLogUtil.getRetentionDays`):
/// `GlobalConfig.monitorLogRetentionInDays` when above 0, else a day, also when it cannot be read.
async fn monitor_log_retention_days(pool: &PgPool) -> i64 {
    let read: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "monitorLogRetentionInDays" FROM "GlobalConfig"
           WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await;
    match read {
        Ok(days) => days
            .flatten()
            .map(i64::from)
            .filter(|days| *days > 0)
            .unwrap_or(DEFAULT_MONITOR_LOG_RETENTION_IN_DAYS),
        Err(error) => {
            tracing::error!(%error, "Error fetching monitor log retention config, using default");
            DEFAULT_MONITOR_LOG_RETENTION_IN_DAYS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Whether `table`'s service gives a row created without a `retentionDate` one of its own.
    fn gives_retention_on_create(table: &str) -> bool {
        retention_on_create(table).is_some()
    }

    #[test]
    fn each_table_with_a_service_of_its_own_gives_a_retention() {
        for table in [
            "LogItemV3",
            "MetricItemV3",
            "SpanItemV3",
            "ExceptionItemV3",
            "ProfileItemV3",
            "ProfileSampleItemV3",
            "SecurityEventItemV1",
            "KubernetesCostAllocationV1",
            "MonitorLogV4",
            "ChangeEventV1",
        ] {
            assert!(gives_retention_on_create(table), "{table}");
        }
        for table in ["AuditLogV2", "ThreatIntelIndicatorItemV1", "CloudCostV1"] {
            assert!(!gives_retention_on_create(table), "{table}");
        }
    }

    #[test]
    fn a_bucket_is_a_severity_as_written_or_a_status_code() {
        assert_eq!(bucket_key(Some(&json!("Error"))).as_deref(), Some("Error"));
        assert_eq!(bucket_key(Some(&json!(2))).as_deref(), Some("2"));
        assert_eq!(bucket_key(Some(&json!(""))), None);
        assert_eq!(bucket_key(Some(&Value::Null)), None);
        assert_eq!(bucket_key(None), None);
    }
}
