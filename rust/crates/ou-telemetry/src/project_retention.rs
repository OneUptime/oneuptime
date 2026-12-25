//! How long a project keeps its telemetry, and the longest it may: for ingest, and for what
//! writes telemetry of its own into a project or says how far back it goes.

use serde_json::Value;
use sqlx::PgPool;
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
    /// The retention `project` has now.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    pub async fn read(pool: &PgPool, project: Uuid) -> Result<Self, sqlx::Error> {
        let found: Option<(Option<i32>, Option<Value>, Option<i32>)> =
            sqlx::query_as(PROJECT_RETENTION_SQL)
                .bind(project)
                .fetch_optional(pool)
                .await?;
        let Some((days, config, max_days)) = found else {
            return Ok(Self::default());
        };
        let positive = |days: Option<i32>| days.map(i64::from).filter(|days| *days > 0);
        Ok(Self {
            default_days: positive(days).unwrap_or(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS),
            config,
            max_days: positive(max_days),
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
        resolve_telemetry_retention_days(
            pillar,
            None,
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
}
