//! How long a project keeps its telemetry, and the longest it may: for ingest, and for what
//! writes telemetry of its own into a project or says how far back it goes.

use ou_db_pg::{one_of_many, StoredJson};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::service_resolution::{
    resolve_telemetry_retention_days, TelemetryPillar,
    HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
};

/// The most days are the project's own exception, where 0 is no limit, else the installation's
/// (`resolveEffectiveTelemetryRetentionMaximum`).
const PROJECT_RETENTION_SQL: &str = r#"SELECT "defaultTelemetryRetentionInDays", "telemetryRetentionConfig",
        CASE WHEN "maxTelemetryRetentionInDays" >= 0 THEN "maxTelemetryRetentionInDays"
             ELSE (SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig"
                   WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL)
        END
   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// How long a project keeps its telemetry.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRetention {
    /// The days of everything without days of its own.
    pub default_days: i64,
    /// The days it gives a type of telemetry (`telemetryRetentionConfig`).
    pub config: Option<Value>,
    /// The most days any of it is kept, unless there is no limit.
    pub max_days: Option<i64>,
}

impl Default for ProjectRetention {
    fn default() -> Self {
        Self {
            default_days: HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
            config: None,
            max_days: None,
        }
    }
}

impl ProjectRetention {
    /// The retention `project` has now: its days of everything alone, where those it gives a type
    /// of telemetry cannot be read.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    pub async fn read(pool: &PgPool, project: Uuid) -> Result<Self, sqlx::Error> {
        let found = sqlx::query(PROJECT_RETENTION_SQL)
            .bind(project)
            .fetch_optional(pool)
            .await?;
        let Some(row) = found else {
            return Ok(Self::default());
        };
        let config = row.try_get::<Option<StoredJson>, _>(1);
        let config = one_of_many("project's telemetry retention", Some(project), config).flatten();
        let positive = |days: Option<i32>| days.map(i64::from).filter(|days| *days > 0);
        Ok(Self {
            default_days: positive(row.try_get(0)?)
                .unwrap_or(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS),
            config: config.map(|StoredJson(config)| config),
            max_days: positive(row.try_get(2)?),
        })
    }

    /// The days a row of `pillar` is kept whose service or resource has `resource_config` and
    /// `resource_days` of its own ([`resolve_telemetry_retention_days`]).
    pub fn days_of(
        &self,
        pillar: TelemetryPillar,
        resource_config: Option<&Value>,
        resource_days: Option<i64>,
    ) -> i64 {
        self.days_in(pillar, None, resource_config, resource_days)
    }

    /// The most days any row of `pillar` is kept whose service or resource has `resource_config`
    /// and `resource_days` of its own: by its severity, by its status or by neither.
    pub fn longest_days_of(
        &self,
        pillar: TelemetryPillar,
        resource_config: Option<&Value>,
        resource_days: Option<i64>,
    ) -> i64 {
        pillar
            .retention_buckets()
            .iter()
            .map(|bucket| self.days_in(pillar, Some(bucket), resource_config, resource_days))
            .fold(
                self.days_of(pillar, resource_config, resource_days),
                i64::max,
            )
    }

    /// The days a row of `pillar` with the severity or status `bucket` is kept.
    fn days_in(
        &self,
        pillar: TelemetryPillar,
        bucket: Option<&str>,
        resource_config: Option<&Value>,
        resource_days: Option<i64>,
    ) -> i64 {
        resolve_telemetry_retention_days(
            pillar,
            bucket,
            resource_config,
            resource_days,
            self.config.as_ref(),
            Some(self.default_days),
            self.max_days,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_resolution::{log_severity_retention_bucket, span_status_retention_bucket};
    use serde_json::json;

    #[derive(Debug)]
    struct Lapsed;

    impl ou_db_pg::enterprise_features::EnterpriseFeatures for Lapsed {
        fn is_feature_active(&self, _feature: &str) -> bool {
            false
        }
    }

    fn retention(config: Option<Value>, max_days: Option<i64>) -> ProjectRetention {
        ProjectRetention {
            default_days: 7,
            config,
            max_days,
        }
    }

    #[test]
    fn without_telemetry_retention_security_events_get_the_projects_default() {
        let service = json!({ "securityEvents": { "default": 3 } });
        let project = json!({ "securityEvents": { "default": 4 } });
        let days = |max_days: Option<i64>| {
            let project = retention(Some(project.clone()), max_days);
            project.days_of(TelemetryPillar::SecurityEvents, Some(&service), Some(5))
        };
        crate::retention_edition::install(Some(std::sync::Arc::new(Lapsed)));
        assert_eq!(days(None), 7);
        assert_eq!(days(Some(6)), 6);
        crate::retention_edition::install(None);
        assert_eq!(days(None), 3);
    }

    #[test]
    fn retention_is_the_narrowest_said_and_held_to_the_projects_most() {
        let service = json!({ "securityEvents": { "default": 9 } });
        let config = Some(json!({ "securityEvents": { "default": 30 } }));
        let pillar = TelemetryPillar::SecurityEvents;
        let project = retention(config.clone(), None);
        assert_eq!(project.days_of(pillar, Some(&service), Some(5)), 9);
        assert_eq!(project.days_of(pillar, None, Some(5)), 5);
        assert_eq!(retention(config, Some(20)).days_of(pillar, None, None), 20);
        assert_eq!(ProjectRetention::default().days_of(pillar, None, None), 15);
    }

    #[test]
    fn more_days_than_telemetry_can_be_kept_are_read_as_the_most_it_can() {
        let pillar = TelemetryPillar::Metrics;
        let config = |days: i64| Some(json!({ "metrics": { "default": days } }));
        for days in [3_651, 1_000_000_000, i64::MAX] {
            let own = config(days);
            for max_days in [None, Some(days)] {
                let project = retention(config(days), max_days);
                let kept_for = [
                    project.days_of(pillar, None, None),
                    project.days_of(pillar, own.as_ref(), None),
                    project.days_of(pillar, None, Some(days)),
                ];
                assert_eq!(kept_for, [3_650; 3], "{days} days, at most {max_days:?}");
            }
        }
        assert_eq!(
            retention(config(3_650), None).days_of(pillar, None, None),
            3_650
        );
    }

    #[test]
    fn the_longest_days_are_the_most_that_any_row_of_the_type_is_kept() {
        let service = json!({ "logs": { "bySeverity": { "Fatal": 120 } } });
        let config = Some(json!({
            "logs": { "default": 14, "bySeverity": { "Error": 90, "Debug": 3 } },
            "traces": { "byStatus": { "1": 3 } },
            "metrics": { "default": 60 },
        }));
        let (logs, traces) = (TelemetryPillar::Logs, TelemetryPillar::Traces);
        let project = retention(config.clone(), None);
        assert_eq!(project.longest_days_of(logs, None, None), 90);
        assert_eq!(project.longest_days_of(traces, None, None), 7);
        assert_eq!(
            project.longest_days_of(TelemetryPillar::Metrics, None, None),
            60
        );
        assert_eq!(
            project.longest_days_of(TelemetryPillar::Profiles, None, None),
            7
        );
        // A service's own days take the place of all its project says.
        assert_eq!(project.longest_days_of(logs, None, Some(20)), 20);
        assert_eq!(project.longest_days_of(logs, Some(&service), Some(20)), 120);
        let held = retention(config, Some(30));
        assert_eq!(held.longest_days_of(logs, Some(&service), None), 30);
    }

    #[test]
    fn every_severity_and_every_status_counts_for_the_longest_days() {
        for number in 0..=24 {
            let severity = log_severity_retention_bucket("", number);
            let config = json!({ "logs": { "bySeverity": { severity: 90 } } });
            let longest =
                retention(Some(config), None).longest_days_of(TelemetryPillar::Logs, None, None);
            assert_eq!(longest, 90, "{severity}");
        }
        for code in 0..=2 {
            let status = span_status_retention_bucket(code);
            let config = json!({ "traces": { "byStatus": { status: 90 } } });
            let longest =
                retention(Some(config), None).longest_days_of(TelemetryPillar::Traces, None, None);
            assert_eq!(longest, 90, "{status}");
        }
    }
}
