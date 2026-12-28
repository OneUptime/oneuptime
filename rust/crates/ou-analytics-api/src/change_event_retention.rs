//! When a change event made through `POST /api/change-events` stops being kept (Node's
//! `ChangeEventService.getRetentionDateOnCreate`): one naming no resource a year after it is
//! written; one of a resource after as long as that resource keeps its metrics
//! (`TelemetryRowRetention.getRetentionDate`, pillar `metrics`), the charts it marks being
//! metrics. `record_deployment` records its deploy markers through this route (#14465).
//!
//! How long a resource keeps its metrics (`OTelIngestService.getRetentionForCreatedRow`): its own
//! `telemetryRetentionConfig.metrics.default`, else its `retainTelemetryDataForDays`, else the
//! project's `telemetryRetentionConfig.metrics.default`, else the project's
//! `defaultTelemetryRetentionInDays` (15 when it has none), each held to the project's maximum:
//! its own (`0` lifts the server's), else the server's `GlobalConfig.maxTelemetryRetentionInDays`
//! (`applyTelemetryRetentionCap`). The resource is the one the row's `primaryEntityType` names: a
//! service for none or `OpenTelemetry`, else the record that kind keeps its retention on - and
//! only one of the row's own project.
//!
//! Read afresh for each row, where Node keeps what it read for up to five minutes. The resource's
//! and the project's overrides count only while the Enterprise feature `telemetry-retention` is
//! active: without it the row gets the project's default (`applyRetentionOverrideEdition`).

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS;
use ou_telemetry::retention_edition::overrides_count;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::AnalyticsApiError;

/// The change events' table, whose rows this module keeps.
pub const CHANGE_EVENT_TABLE: &str = "ChangeEventV1";

/// The days a project keeps telemetry when it says none (`DEFAULT_RETENTION_IN_DAYS`), and the
/// days a row is kept when nothing gives it more (`HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS`).
const DEFAULT_TELEMETRY_RETENTION_IN_DAYS: f64 = 15.0;

/// Milliseconds in a day (`addRemoveDurationInDays`).
const MS_PER_DAY: f64 = 86_400_000.0;

/// The record each kind of resource keeps its telemetry retention on (`findResourceRetention`), by
/// `primaryEntityType`: an IoT device's is its fleet's, a real user monitor's its RUM
/// application's. Every other kind (a monitor, an incident, ...) keeps none of its own.
const RESOURCE_RETENTION_TABLES: &[(&str, &str)] = &[
    ("Host", "Host"),
    ("DockerHost", "DockerHost"),
    ("PodmanHost", "PodmanHost"),
    ("KubernetesCluster", "KubernetesCluster"),
    ("ProxmoxCluster", "ProxmoxCluster"),
    ("OpenStackCloud", "OpenStackCloud"),
    ("VMwareVCenter", "VMwareVCenter"),
    ("XcpNgPool", "XcpNgPool"),
    ("IoTDevice", "IoTFleet"),
    ("CephCluster", "CephCluster"),
    ("StorageArray", "StorageArray"),
    ("DatabaseServer", "DatabaseServer"),
    ("DockerSwarmCluster", "DockerSwarmCluster"),
    ("ServerlessFunction", "ServerlessFunction"),
    ("CloudResource", "CloudResource"),
    ("RealUserMonitor", "RumApplication"),
];

/// What a project keeps (`ProjectRetentionContext`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRetention {
    /// `defaultTelemetryRetentionInDays`, 15 when it is unset or 0.
    pub days: f64,
    /// `telemetryRetentionConfig`.
    pub config: Option<Value>,
    /// `maxTelemetryRetentionInDays`: a whole number of days, `0` lifting the server's maximum.
    pub max_override_days: Option<i64>,
}

impl Default for ProjectRetention {
    fn default() -> Self {
        Self {
            days: DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
            config: None,
            max_override_days: None,
        }
    }
}

/// What a resource keeps of its own (`ResourceRetention`): nothing, for most.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResourceRetention {
    /// `retainTelemetryDataForDays`.
    pub days: Option<f64>,
    /// `telemetryRetentionConfig`.
    pub config: Option<Value>,
}

/// When the change event `row`, written at `written_at`, stops being kept; none when it cannot be
/// told here (a row of no project, or of a resource while the route has no Postgres), and the
/// route keeps its default window.
pub async fn change_event_retention_date(
    pool: Option<&PgPool>,
    row: &Map<String, Value>,
    written_at: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    // A project-wide event, naming no resource, is kept a year (`!changeEvent.primaryEntityId`:
    // an empty one names none either).
    let Some(entity) = row
        .get("primaryEntityId")
        .filter(|id| !id.is_null() && id.as_str() != Some(""))
    else {
        return Ok(Some(
            written_at + Duration::days(DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS),
        ));
    };
    let project = row
        .get("projectId")
        .and_then(Value::as_str)
        .filter(|project| !project.is_empty());
    let (Some(project), Some(pool)) = (project, pool) else {
        return Ok(None);
    };
    let project = Uuid::parse_str(project).ok();
    let entity = entity.as_str().and_then(parse_node_uuid);
    let entity_type = row.get("primaryEntityType").and_then(Value::as_str);

    let project_retention = match project {
        Some(project) => read_project_retention(pool, project).await?,
        None => ProjectRetention::default(),
    };
    let resource = match (project, entity) {
        (Some(project), Some(entity)) => {
            read_resource_retention(pool, project, entity, entity_type).await?
        }
        _ => ResourceRetention::default(),
    };
    let max = effective_max_days(
        project_retention.max_override_days,
        read_server_max_days(pool).await,
    );
    let days = metrics_retention_days(&resource, &project_retention, max);
    Ok(add_days(written_at, days))
}

/// A UUID as Node's `ObjectID.isValidUUID` takes one: hyphenated, any case.
pub(crate) fn parse_node_uuid(text: &str) -> Option<Uuid> {
    let well_formed = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    well_formed.then(|| Uuid::parse_str(text).ok()).flatten()
}

/// The project's retention (`loadProjectRetentionContext`), its defaults when it is gone.
pub(crate) async fn read_project_retention(
    pool: &PgPool,
    project: Uuid,
) -> Result<ProjectRetention, AnalyticsApiError> {
    let row: Option<(Option<i32>, Option<Value>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "defaultTelemetryRetentionInDays", "telemetryRetentionConfig", "maxTelemetryRetentionInDays"
           FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("Project retention lookup failed: {e}")))?;
    let Some((days, config, max_override)) = row else {
        return Ok(ProjectRetention::default());
    };
    Ok(ProjectRetention {
        // `project?.defaultTelemetryRetentionInDays || DEFAULT_RETENTION_IN_DAYS`.
        days: days
            .filter(|&days| days != 0)
            .map_or(DEFAULT_TELEMETRY_RETENTION_IN_DAYS, f64::from),
        config: config.filter(|config| !config.is_null()),
        // `readTelemetryRetentionLimitDays(..., { allowZero: true })`.
        max_override_days: max_override.map(i64::from).filter(|&days| days >= 0),
    })
}

/// The retention `primaryEntityType`'s resource `entity` keeps in `project`
/// (`findResourceRetentionInProject`): none for one of another project, or of a kind that keeps
/// none.
pub(crate) async fn read_resource_retention(
    pool: &PgPool,
    project: Uuid,
    entity: Uuid,
    entity_type: Option<&str>,
) -> Result<ResourceRetention, AnalyticsApiError> {
    let table = match entity_type {
        None | Some("OpenTelemetry") => "Service",
        Some(kind) => match RESOURCE_RETENTION_TABLES
            .iter()
            .find(|(each, _)| *each == kind)
        {
            Some((_, table)) => *table,
            None => return Ok(ResourceRetention::default()),
        },
    };
    // The table is one of the names above, never the caller's.
    let sql = format!(
        r#"SELECT "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "{table}"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
    );
    let row: Option<(Option<i32>, Option<Value>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(entity)
        .bind(project)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            AnalyticsApiError::Internal(format!("{table} retention lookup failed: {e}"))
        })?;
    Ok(
        row.map_or_else(ResourceRetention::default, |(days, config)| {
            ResourceRetention {
                days: days.map(f64::from),
                config: config.filter(|config| !config.is_null()),
            }
        }),
    )
}

/// The server's maximum (`TelemetryRetentionLimits.getServerLimits`): a whole number of days, 1
/// or more; none when it is unset or cannot be read, which Node logs and holds no cap for.
pub(crate) async fn read_server_max_days(pool: &PgPool) -> Option<i64> {
    let read: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig"
           WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await;
    match read {
        Ok(days) => days.flatten().map(i64::from).filter(|&days| days >= 1),
        Err(error) => {
            tracing::warn!(%error, "Failed to load server telemetry retention limits; falling back to no server cap");
            None
        }
    }
}

/// The project's maximum (`resolveEffectiveTelemetryRetentionMaximum`): its own override when it
/// has one (`0` lifting the server's), else the server's.
pub fn effective_max_days(project_override: Option<i64>, server_max: Option<i64>) -> Option<f64> {
    match project_override {
        Some(0) => None,
        Some(days) => Some(days as f64),
        None => server_max.map(|days| days as f64),
    }
}

/// The days a row of the metrics pillar is kept (`resolveTelemetryRetentionInDays` on what
/// `applyTelemetryRetentionCap` left): the first that is more than zero of the resource's
/// `metrics.default`, its days, the project's `metrics.default` and its days, each held to `max`;
/// 15 when none is.
pub fn metrics_retention_days(
    resource: &ResourceRetention,
    project: &ProjectRetention,
    max: Option<f64>,
) -> f64 {
    metrics_retention_days_where(resource, project, max, overrides_count())
}

/// [`metrics_retention_days`] where the overrides count (`overrides_count`) or not: without
/// them, the project's default alone.
pub fn metrics_retention_days_where(
    resource: &ResourceRetention,
    project: &ProjectRetention,
    max: Option<f64>,
    overrides_count: bool,
) -> f64 {
    let held = |days: f64| max.map_or(days, |max| days.min(max));
    let (resource_config, resource_days, project_config) = if overrides_count {
        (
            resource.config.as_ref(),
            resource.days,
            project.config.as_ref(),
        )
    } else {
        (None, None, None)
    };
    [
        metrics_default(resource_config),
        resource_days,
        metrics_default(project_config),
        Some(project.days),
    ]
    .into_iter()
    .flatten()
    .filter(|&days| days > 0.0)
    .map(held)
    .next()
    .unwrap_or(DEFAULT_TELEMETRY_RETENTION_IN_DAYS)
}

/// A retention config's `metrics.default`, when it is a number (`getPillarDefault`).
fn metrics_default(config: Option<&Value>) -> Option<f64> {
    config?.get("metrics")?.get("default")?.as_f64()
}

/// `written_at` and `days` more (`addRemoveDurationInDays`), to the millisecond; none past the
/// last moment a date can name.
pub(crate) fn add_days(written_at: DateTime<Utc>, days: f64) -> Option<DateTime<Utc>> {
    let ms = (days * MS_PER_DAY).trunc();
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    written_at.checked_add_signed(Duration::milliseconds(ms as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn project(
        days: f64,
        config: Option<Value>,
        max_override_days: Option<i64>,
    ) -> ProjectRetention {
        ProjectRetention {
            days,
            config,
            max_override_days,
        }
    }

    #[test]
    fn the_narrowest_retention_that_is_set_wins() {
        let service = ResourceRetention {
            days: Some(30.0),
            config: Some(json!({ "metrics": { "default": 7 }, "logs": { "default": 90 } })),
        };
        let project_settings = project(20.0, Some(json!({ "metrics": { "default": 40 } })), None);
        assert_eq!(
            metrics_retention_days(&service, &project_settings, None),
            7.0
        );
        let days_only = ResourceRetention {
            days: Some(30.0),
            config: None,
        };
        assert_eq!(
            metrics_retention_days(&days_only, &project_settings, None),
            30.0
        );
        assert_eq!(
            metrics_retention_days(&ResourceRetention::default(), &project_settings, None),
            40.0
        );
        assert_eq!(
            metrics_retention_days(
                &ResourceRetention::default(),
                &project(20.0, None, None),
                None
            ),
            20.0
        );
        // Zero, negative and non-numeric settings say nothing.
        let unset = ResourceRetention {
            days: Some(0.0),
            config: Some(json!({ "metrics": { "default": "30" } })),
        };
        assert_eq!(
            metrics_retention_days(&unset, &project(-3.0, Some(json!([1])), None), None),
            15.0
        );
    }

    #[test]
    fn without_the_feature_only_the_projects_default_counts() {
        let service = ResourceRetention {
            days: Some(30.0),
            config: Some(json!({ "metrics": { "default": 7 } })),
        };
        let project_settings = project(20.0, Some(json!({ "metrics": { "default": 40 } })), None);
        assert_eq!(
            metrics_retention_days_where(&service, &project_settings, None, true),
            7.0
        );
        assert_eq!(
            metrics_retention_days_where(&service, &project_settings, None, false),
            20.0
        );
        // Still held to the project's maximum.
        assert_eq!(
            metrics_retention_days_where(&service, &project_settings, Some(10.0), false),
            10.0
        );
    }

    #[test]
    fn the_maximum_holds_each_setting_but_not_the_last_resort() {
        let service = ResourceRetention {
            days: Some(30.0),
            config: None,
        };
        assert_eq!(
            metrics_retention_days(&service, &project(20.0, None, None), Some(10.0)),
            10.0
        );
        assert_eq!(
            metrics_retention_days(&service, &project(20.0, None, None), Some(45.0)),
            30.0
        );
        // Node calls the last resort after the cap, unheld.
        assert_eq!(
            metrics_retention_days(
                &ResourceRetention::default(),
                &project(-1.0, None, None),
                Some(5.0)
            ),
            15.0
        );
    }

    #[test]
    fn a_project_override_wins_and_zero_lifts_the_servers_maximum() {
        assert_eq!(effective_max_days(None, Some(30)), Some(30.0));
        assert_eq!(effective_max_days(Some(60), Some(30)), Some(60.0));
        assert_eq!(effective_max_days(Some(0), Some(30)), None);
        assert_eq!(effective_max_days(None, None), None);
    }

    #[test]
    fn days_are_added_to_the_millisecond() -> Result<(), Box<dyn std::error::Error>> {
        let written = DateTime::parse_from_rfc3339("2026-12-16T10:20:30.123Z")?.with_timezone(&Utc);
        assert_eq!(
            add_days(written, 30.0).map(|d| d.to_rfc3339()),
            Some("2027-01-15T10:20:30.123+00:00".to_string())
        );
        assert_eq!(
            add_days(written, 0.5).map(|d| d.to_rfc3339()),
            Some("2026-12-16T22:20:30.123+00:00".to_string())
        );
        assert_eq!(add_days(written, 1e12), None);
        Ok(())
    }

    #[test]
    fn a_node_uuid_is_hyphenated() {
        let defaults = ProjectRetention::default();
        assert_eq!(defaults.days, DEFAULT_TELEMETRY_RETENTION_IN_DAYS);
        assert!(defaults.config.is_none());
        assert!(defaults.max_override_days.is_none());

        assert!(parse_node_uuid("550E8400-e29b-41d4-a716-446655440000").is_some());
        assert!(parse_node_uuid("550e8400e29b41d4a716446655440000").is_none());
        assert!(parse_node_uuid("{550e8400-e29b-41d4-a716-446655440000}").is_none());
        assert!(parse_node_uuid("service-1").is_none());
    }

    #[test]
    fn every_kind_of_resource_names_a_table_once() {
        let mut kinds: Vec<&str> = RESOURCE_RETENTION_TABLES.iter().map(|(k, _)| *k).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), RESOURCE_RETENTION_TABLES.len());
        let mut tables: Vec<&str> = RESOURCE_RETENTION_TABLES
            .iter()
            .map(|(_, table)| *table)
            .collect();
        // `read_resource_retention` handles `None | Some("OpenTelemetry") => "Service"` directly.
        tables.push("Service");
        for &table in &tables {
            let found = ou_schema_ir::find_pg_table(table)
                .ok_or_else(|| format!("{table} is no Postgres model"));
            assert!(
                found.is_ok_and(|t| t.find_column("retainTelemetryDataForDays").is_some()
                    && t.find_column("telemetryRetentionConfig").is_some()),
                "{table}"
            );
        }
        tables.sort_unstable();
        let mut canonical = ou_schema_ir::TELEMETRY_RETENTION_RESOURCE_TABLES.to_vec();
        canonical.sort_unstable();
        assert_eq!(
            tables, canonical,
            "read_resource_retention (Service + RESOURCE_RETENTION_TABLES) must cover every table in ou_schema_ir::TELEMETRY_RETENTION_RESOURCE_TABLES"
        );
    }
}
