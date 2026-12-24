//! The incident or alert a fix is for, as its verification asks about it and ends it: whether
//! somebody resolved it, whether its monitors are operational again, and resolving it once they
//! are (the subject half of Node's `RemediationVerifier`).

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PostgresErrorTranslator};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::suggestion::Subject;
use super::{iso_time, RemediationServices};
use crate::ai_rules::RuleEntity;
use crate::hooks::table;

/// The tables and columns that say where a record stands.
struct Tables {
    record: &'static str,
    state: &'static str,
    current_state: &'static str,
    timeline: &'static str,
    timeline_record: &'static str,
    timeline_state: &'static str,
}

const INCIDENT: Tables = Tables {
    record: "Incident",
    state: "IncidentState",
    current_state: "currentIncidentStateId",
    timeline: "IncidentStateTimeline",
    timeline_record: "incidentId",
    timeline_state: "incidentStateId",
};

const ALERT: Tables = Tables {
    record: "Alert",
    state: "AlertState",
    current_state: "currentAlertStateId",
    timeline: "AlertStateTimeline",
    timeline_record: "alertId",
    timeline_state: "alertStateId",
};

impl Tables {
    /// Whether `record`, a row of [`Self::record`], is resolved, as a condition in SQL: its state
    /// is flagged so, or sits at or below the project's first state that is
    /// (`ResolvedStateUtil.isResolved`). One in no state of its project is not: nothing says it
    /// is over.
    fn is_resolved(&self) -> String {
        let Self {
            state,
            current_state,
            ..
        } = self;
        format!(
            r#"EXISTS (
                   SELECT 1 FROM "{state}" state
                   WHERE state."_id" = record."{current_state}"
                     AND state."projectId" = record."projectId" AND state."deletedAt" IS NULL
                     AND (state."isResolvedState" = TRUE
                          OR state."order" >= (
                              SELECT resolved."order" FROM "{state}" resolved
                              WHERE resolved."projectId" = record."projectId"
                                AND resolved."isResolvedState" = TRUE
                                AND resolved."deletedAt" IS NULL
                              ORDER BY resolved."order" ASC NULLS LAST, resolved."createdAt" ASC
                              LIMIT 1)))"#
        )
    }
}

/// Whether `record`, a row of the table of incidents or of alerts, is resolved, as a condition in
/// SQL: what [`Subject::is_resolved`] asks about one.
pub(crate) fn resolved_in_sql(entity: RuleEntity) -> String {
    let tables = match entity {
        RuleEntity::Incident => &INCIDENT,
        RuleEntity::Alert => &ALERT,
    };
    tables.is_resolved()
}

impl Subject {
    /// What it is called in a sentence: "incident" or "alert".
    pub fn noun(self) -> &'static str {
        match self {
            Self::Incident(_) => "incident",
            Self::Alert(_) => "alert",
        }
    }

    fn id(self) -> Uuid {
        match self {
            Self::Incident(id) | Self::Alert(id) => id,
        }
    }

    fn tables(self) -> &'static Tables {
        match self {
            Self::Incident(_) => &INCIDENT,
            Self::Alert(_) => &ALERT,
        }
    }

    /// Whether it is resolved: its state is flagged so, or sits at or below the project's first
    /// state that is (`ResolvedStateUtil.isResolved`). One that is gone, or in no state of its
    /// project, is not: nothing says it is over.
    pub async fn is_resolved(self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        let tables = self.tables();
        let (record, is_resolved) = (tables.record, tables.is_resolved());
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "{record}" record
                   WHERE record."_id" = $1 AND record."deletedAt" IS NULL AND {is_resolved})"#
        )))
        .bind(self.id())
        .fetch_one(pool)
        .await
    }

    /// Whether every monitor it is about is operational
    /// (`RemediationVerifier.areSubjectMonitorsOperational`): none when it is about none. A
    /// monitor whose status nobody knows has not recovered.
    pub async fn are_monitors_operational(
        self,
        pool: &PgPool,
    ) -> Result<Option<bool>, sqlx::Error> {
        // An incident's monitors are a list, an alert's one column.
        let monitors = match self {
            Self::Incident(_) => {
                r#"SELECT monitor."currentMonitorStatusId"
                   FROM "Incident" record
                   INNER JOIN "IncidentMonitor" link ON link."incidentId" = record."_id"
                   INNER JOIN "Monitor" monitor
                     ON monitor."_id" = link."monitorId" AND monitor."deletedAt" IS NULL
                   WHERE record."_id" = $1 AND record."deletedAt" IS NULL"#
            }
            Self::Alert(_) => {
                r#"SELECT monitor."currentMonitorStatusId"
                   FROM "Alert" record
                   LEFT JOIN "Monitor" monitor
                     ON monitor."_id" = record."monitorId" AND monitor."deletedAt" IS NULL
                   WHERE record."_id" = $1 AND record."deletedAt" IS NULL
                     AND record."monitorId" IS NOT NULL"#
            }
        };
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT bool_and(COALESCE(status."isOperationalState", FALSE))
               FROM ({monitors}) monitors
               LEFT JOIN "MonitorStatus" status
                 ON status."_id" = monitors."currentMonitorStatusId"
                AND status."deletedAt" IS NULL"#
        )))
        .bind(self.id())
        .fetch_one(pool)
        .await
    }

    /// Resolves it as OneUptime, saying `root_cause`, as a monitor's criteria do: with no
    /// person on it (`systemResolveSubject`). Whoever resolved it first keeps it.
    pub async fn resolve(
        self,
        services: &RemediationServices,
        project_id: Uuid,
        root_cause: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DbError> {
        let Tables {
            state,
            timeline,
            timeline_record,
            timeline_state,
            ..
        } = self.tables();
        // Resolve moves a record to the project's first resolved state.
        let resolved: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{state}"
               WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#
        )))
        .bind(project_id)
        .fetch_optional(&services.pool)
        .await
        .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(state)))?;
        let Some(resolved) = resolved else {
            return Err(DbError::BadData(
                "No resolved state found for the project".to_string(),
            ));
        };
        let row: Map<String, Value> = [
            ("projectId", json!(project_id)),
            (timeline_record, json!(self.id())),
            (timeline_state, json!(resolved)),
            ("startsAt", json!(iso_time(now))),
            ("rootCause", json!(root_cause)),
        ]
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect();
        let written = services
            .db
            .create(table(timeline)?, row, &InteractionProps::root(), Vec::new())
            .await;
        match written {
            Ok(_) => Ok(()),
            // Somebody resolved it meanwhile: what was wanted.
            Err(DbError::BadData(refusal)) if is_already_there(&refusal) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Whether a state change was refused because the record is already in that state.
fn is_already_there(refusal: &str) -> bool {
    [
        "Incident state cannot be same as previous state.",
        "Alert state cannot be same as previous state.",
    ]
    .contains(&refusal)
}

#[cfg(test)]
mod tests {
    use super::is_already_there;

    #[test]
    fn is_already_there_matches_incident_and_alert_duplicate_state_refusals() {
        assert!(is_already_there(
            "Incident state cannot be same as previous state."
        ));
        assert!(is_already_there(
            "Alert state cannot be same as previous state."
        ));
        assert!(!is_already_there("Permission denied"));
    }
}
