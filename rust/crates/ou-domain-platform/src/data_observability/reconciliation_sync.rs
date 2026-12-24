//! A reconciliation's two checks and its monitor, kept in step with it (Node's
//! `DataReconciliationSync.ts` and `Common/Types/Monitor/DataReconciliationMonitorStep.ts`, at
//! `9d77202ce4e`).
//!
//! - Each side is read by a data check of its own on its table: Row Count, Sum, Distinct Count or
//!   Custom SQL, at the reconciliation's interval, with its store's collection. A check is made as
//!   the person who saved the reconciliation, so it is validated against its table's catalog and
//!   their permissions, and then belongs to the reconciliation (`dataReconciliationId`): nobody
//!   changes it but from here. A side moved to another table gets a new check.
//! - The monitor: a Metrics monitor over `oneuptime.data.reconciliation.drifted`, made as the same
//!   person: Offline, with an incident and an alert, as soon as a comparison finds the two tables
//!   drifted beyond the tolerance, and Operational again once no comparison in the window has.
//!
//! Both checks are then run at their stores' next collections, so the two values are read
//! together and compared (`reconciliation_compare`).

use crate::data_observability::check_alerts::{
    data_check_rolling_time, read_project_seed_or, ProjectSeed,
};
use crate::data_observability::check_rules::DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES;
use crate::data_observability::event_monitor::{
    build_event_monitor_steps, created_id, numbers_taken_name, EventMonitorStep,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::read_scope::{db, iso, table};
use crate::data_observability::reconciliation_compare::{
    DRIFTED_METRIC, RECONCILIATION_ID_ATTRIBUTE,
};
use crate::data_observability::record_monitor::{
    left_as_it_is, LiveMonitor, MonitorTexts, RecordSays,
};
use chrono::{DateTime, Utc};
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The longest name kept, in UTF-16 units.
const MAX_NAME_LENGTH: usize = 100;
/// The alias the monitor's query and criteria share.
const METRIC_ALIAS: &str = "drifted";

/// `DataReconciliationRefusal.notFound`.
pub const RECONCILIATION_NOT_FOUND: &str = "Reconciliation not found.";
/// `DataReconciliationRefusal.sourceNeedsTable`.
pub const SOURCE_NEEDS_TABLE: &str = "The reconciliation's source needs a table.";
/// `DataReconciliationRefusal.targetNeedsTable`.
pub const TARGET_NEEDS_TABLE: &str = "The reconciliation's target needs a table.";
/// `DataReconciliationRefusal.missingStatuses`.
pub const MISSING_STATUSES: &str = "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the reconciliation again.";

/// `DataReconciliationMeasure.CustomSql`.
const CUSTOM_SQL: &str = "Custom SQL";

/// One side of a reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The copy compared from.
    Source,
    /// The copy compared with it.
    Target,
}

impl Side {
    fn prefix(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Target => "target",
        }
    }
}

/// `getReconciliationCheckName`: a side's check's name, unique on its table as a check's name
/// must be.
pub fn reconciliation_check_name(reconciliation_name: &str, side: Side) -> String {
    let suffix = match side {
        Side::Source => " - source",
        Side::Target => " - target",
    };
    format!(
        "{}{suffix}",
        clamp_utf16(reconciliation_name, MAX_NAME_LENGTH - suffix.len())
    )
}

/// `getMeasureCheckType`: the data check that reads a side, by its measure.
pub fn measure_check_type(measure: &str) -> &'static str {
    match measure {
        "Sum" => "Sum",
        "Distinct Count" => "Distinct Count",
        CUSTOM_SQL => CUSTOM_SQL,
        _ => "Row Count",
    }
}

/// `doesMeasureNeedColumn`: whether a measure reads one column, which it then needs.
pub fn does_measure_need_column(measure: &str) -> bool {
    measure == "Sum" || measure == "Distinct Count"
}

/// What the monitor of a reconciliation says.
fn data_reconciliation_texts(reconciliation_name: &str) -> MonitorTexts {
    MonitorTexts {
        query_title: format!("Drifted - {reconciliation_name}"),
        query_description: format!(
            "Whether the two tables of {reconciliation_name} have drifted beyond its tolerance."
        ),
        legend: reconciliation_name.to_string(),
        incident_title: format!("[Data] {reconciliation_name} has drifted"),
        incident_description: format!(
            "The two tables of the reconciliation {reconciliation_name} no longer agree within its tolerance. Reconciliations in Data Observability shows both values and the difference."
        ),
        criteria_name: format!("{reconciliation_name} has drifted"),
        criteria_description: "Triggers when the latest comparison finds the two tables drifted beyond the tolerance.".to_string(),
    }
}

/// What a reconciliation says of its monitor. Its tolerance is in the comparison already, so a
/// save leaves the monitor's own condition alone.
pub(super) fn reconciliation_says<'a>(
    reconciliation_id: &'a str,
    reconciliation_name: &str,
    interval_in_minutes: i64,
) -> RecordSays<'a> {
    RecordSays {
        metric_name: DRIFTED_METRIC,
        attribute: (RECONCILIATION_ID_ATTRIBUTE, reconciliation_id),
        rolling_time: Some(data_check_rolling_time(interval_in_minutes)),
        condition: None,
        texts: data_reconciliation_texts(reconciliation_name),
        texts_for: Box::new(data_reconciliation_texts),
    }
}

/// `buildDataReconciliationMonitorStep`, as `MonitorSteps` writes it, with the ids `new_id`
/// makes. A comparison is an event: its result decides until the next one; the window is a data
/// check's of the reconciliation's interval, holding the latest comparisons.
pub fn build_data_reconciliation_monitor_steps(
    reconciliation_id: &str,
    reconciliation_name: &str,
    interval_in_minutes: i64,
    seed: &ProjectSeed,
    new_id: impl FnMut() -> String,
) -> Value {
    build_event_monitor_steps(
        &EventMonitorStep {
            metric_alias: METRIC_ALIAS,
            metric_name: DRIFTED_METRIC,
            attribute: (RECONCILIATION_ID_ATTRIBUTE, reconciliation_id),
            rolling_time: data_check_rolling_time(interval_in_minutes),
            unhealthy_status_id: &seed.offline_monitor_status_id,
            online_status_id: &seed.online_monitor_status_id,
            incident_severity_id: &seed.incident_severity_id,
            alert_severity_id: &seed.alert_severity_id,
            texts: data_reconciliation_texts(reconciliation_name),
        },
        new_id,
    )
}

/// One side, as the reconciliation keeps it.
#[derive(Debug, Clone, Default)]
struct SideOf {
    data_asset_id: Option<Uuid>,
    measure: String,
    column_name: Option<String>,
    custom_sql: Option<String>,
    data_check_id: Option<Uuid>,
}

/// The reconciliation, as its sync reads it.
#[derive(Debug, Clone, Default)]
struct Reconciliation {
    name: String,
    interval_in_minutes: Option<i32>,
    source: SideOf,
    target: SideOf,
    monitor_id: Option<Uuid>,
}

impl Reconciliation {
    fn side(&self, side: Side) -> &SideOf {
        match side {
            Side::Source => &self.source,
            Side::Target => &self.target,
        }
    }

    /// Its interval, the checks' default where it names none (or zero).
    fn interval(&self) -> i64 {
        self.interval_in_minutes
            .map(i64::from)
            .filter(|minutes| *minutes != 0)
            .unwrap_or(DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES)
    }
}

async fn read_reconciliation(
    pool: &PgPool,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Reconciliation>, DbError> {
    let row = sqlx::query(
        r#"SELECT "name", "intervalInMinutes", "monitorId",
                  "sourceDataAssetId", "sourceMeasure", "sourceColumnName", "sourceCustomSql",
                  "sourceDataCheckId",
                  "targetDataAssetId", "targetMeasure", "targetColumnName", "targetCustomSql",
                  "targetDataCheckId"
           FROM "DataReconciliation"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let side = |prefix: &str| -> Result<SideOf, DbError> {
        let column = |name: &str| format!("{prefix}{name}");
        Ok(SideOf {
            data_asset_id: row.try_get(column("DataAssetId").as_str()).map_err(db)?,
            measure: row
                .try_get::<Option<String>, _>(column("Measure").as_str())
                .map_err(db)?
                .unwrap_or_default(),
            column_name: row.try_get(column("ColumnName").as_str()).map_err(db)?,
            custom_sql: row.try_get(column("CustomSql").as_str()).map_err(db)?,
            data_check_id: row.try_get(column("DataCheckId").as_str()).map_err(db)?,
        })
    };
    Ok(Some(Reconciliation {
        name: row
            .try_get::<Option<String>, _>("name")
            .map_err(db)?
            .unwrap_or_default(),
        interval_in_minutes: row.try_get("intervalInMinutes").map_err(db)?,
        source: side("source")?,
        target: side("target")?,
        monitor_id: row.try_get("monitorId").map_err(db)?,
    }))
}

/// What the reconciliation's checks and monitor are now (`DataReconciliationSyncResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconciliationSync {
    /// The source side's check.
    pub source_data_check_id: Uuid,
    /// The target side's check.
    pub target_data_check_id: Uuid,
    /// The monitor.
    pub monitor_id: Uuid,
}

impl ReconciliationSync {
    /// As the route answers it.
    pub fn to_json(self) -> Value {
        json!({
            "sourceDataCheckId": self.source_data_check_id.to_string(),
            "targetDataCheckId": self.target_data_check_id.to_string(),
            "monitorId": self.monitor_id.to_string(),
        })
    }
}

/// `DataReconciliationSync.sync`: both sides' checks and the monitor made or brought in step with
/// the reconciliation, as `props`; then both checks run at their stores' next collections.
pub async fn sync_data_reconciliation(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    reconciliation_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<ReconciliationSync, DbError> {
    let Some(reconciliation) = read_reconciliation(pool, project_id, reconciliation_id).await?
    else {
        return Err(DbError::BadData(RECONCILIATION_NOT_FOUND.to_string()));
    };
    let ctx = SyncOf {
        service,
        pool,
        project_id,
        reconciliation_id,
        reconciliation: &reconciliation,
        props,
    };
    let source_data_check_id = ctx.sync_side(Side::Source).await?;
    let target_data_check_id = ctx.sync_side(Side::Target).await?;
    let (monitor_id, is_in_step) = ctx.sync_monitor().await?;
    // Both read at their stores' next collections: together.
    for id in [source_data_check_id, target_data_check_id] {
        let data = Map::from_iter([("nextRunAt".to_string(), json!(iso(now)))]);
        service
            .update_columns_by_id_without_hooks(table("DataCheck")?, id, data)
            .await?;
    }
    if !is_in_step {
        return Err(left_as_it_is("reconciliation"));
    }
    Ok(ReconciliationSync {
        source_data_check_id,
        target_data_check_id,
        monitor_id,
    })
}

/// What one sync works on.
struct SyncOf<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    project_id: Uuid,
    reconciliation_id: Uuid,
    reconciliation: &'a Reconciliation,
    props: &'a InteractionProps,
}

impl SyncOf<'_> {
    /// `syncSide`: the side's check, changed where it reads the same table, made anew where the
    /// side moved to another.
    async fn sync_side(&self, side: Side) -> Result<Uuid, DbError> {
        let of = self.reconciliation.side(side);
        let Some(data_asset_id) = of.data_asset_id else {
            return Err(DbError::BadData(
                match side {
                    Side::Source => SOURCE_NEEDS_TABLE,
                    Side::Target => TARGET_NEEDS_TABLE,
                }
                .to_string(),
            ));
        };
        let text_or_null = |text: &Option<String>| {
            text.as_deref()
                .filter(|text| !text.is_empty())
                .map_or(Value::Null, |text| json!(text))
        };
        let definition = Map::from_iter([
            (
                "name".to_string(),
                json!(reconciliation_check_name(&self.reconciliation.name, side)),
            ),
            (
                "checkType".to_string(),
                json!(measure_check_type(&of.measure)),
            ),
            (
                "columnName".to_string(),
                if does_measure_need_column(&of.measure) {
                    text_or_null(&of.column_name)
                } else {
                    Value::Null
                },
            ),
            (
                "customSql".to_string(),
                if of.measure == CUSTOM_SQL {
                    text_or_null(&of.custom_sql)
                } else {
                    Value::Null
                },
            ),
            (
                "intervalInMinutes".to_string(),
                json!(self.reconciliation.interval()),
            ),
            ("isEnabled".to_string(), json!(true)),
        ]);
        let checks = table("DataCheck")?;
        let live: Option<(Uuid, Option<Uuid>)> = match of.data_check_id {
            Some(id) => sqlx::query_as(
                r#"SELECT "_id", "dataAssetId" FROM "DataCheck"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(self.project_id)
            .fetch_optional(self.pool)
            .await
            .map_err(db)?,
            None => None,
        };
        if let Some((live_id, live_asset)) = live {
            // The same table: the check is changed, validated against it as any change is.
            if live_asset == Some(data_asset_id) {
                self.service
                    .update_by(
                        checks,
                        UpdateBy::by_id(live_id, definition, InteractionProps::root()),
                    )
                    .await?;
                return Ok(live_id);
            }
            // Another table: the old side's check goes, and the new table gets one.
            let query = Map::from_iter([
                ("_id".to_string(), json!(live_id.to_string())),
                ("projectId".to_string(), json!(self.project_id.to_string())),
            ]);
            let mut delete_by = DeleteBy::new(query, InteractionProps::root());
            delete_by.limit = 1;
            self.service.delete_by(checks, delete_by).await?;
        }
        let mut data = definition;
        data.insert("projectId".to_string(), json!(self.project_id.to_string()));
        data.insert("dataAssetId".to_string(), json!(data_asset_id.to_string()));
        let created = self
            .service
            .create_with(checks, CreateBy::new(data, self.props.clone()))
            .await?;
        let check_id = created_id(&created.record, "data check")?;
        self.service
            .update_columns_by_id_without_hooks(
                checks,
                check_id,
                Map::from_iter([(
                    "dataReconciliationId".to_string(),
                    json!(self.reconciliation_id.to_string()),
                )]),
            )
            .await?;
        self.service
            .update_columns_by_id_without_hooks(
                table("DataReconciliation")?,
                self.reconciliation_id,
                Map::from_iter([(
                    format!("{}DataCheckId", side.prefix()),
                    json!(check_id.to_string()),
                )]),
            )
            .await?;
        Ok(check_id)
    }

    /// `syncMonitor`: the monitor over the reconciliation's drift, made or changed as the caller,
    /// and whether it is in step with the reconciliation now.
    async fn sync_monitor(&self) -> Result<(Uuid, bool), DbError> {
        let shown_name = if self.reconciliation.name.is_empty() {
            "Reconciliation"
        } else {
            self.reconciliation.name.as_str()
        };
        let name =
            clamp_utf16(&format!("{shown_name} - Reconciliation"), MAX_NAME_LENGTH).into_owned();
        let id_text = self.reconciliation_id.to_string();
        let live_id = self.reconciliation.monitor_id;
        if let Some(monitor) = LiveMonitor::read(self.pool, self.project_id, live_id).await? {
            let interval = self.reconciliation.interval();
            let says = reconciliation_says(&id_text, shown_name, interval);
            let is_in_step = monitor
                .follow(self.service, &name, &says, self.props)
                .await?;
            return Ok((monitor.id, is_in_step));
        }
        let monitors = table("Monitor")?;
        let seed = read_project_seed_or(self.pool, self.project_id, MISSING_STATUSES).await?;
        let steps = build_data_reconciliation_monitor_steps(
            &id_text,
            shown_name,
            self.reconciliation.interval(),
            &seed,
            || Uuid::new_v4().to_string(),
        );
        let description = format!(
            "Alerts when the two tables of the reconciliation \"{}\" drift beyond its tolerance, from Data Observability.",
            self.reconciliation.name
        );
        let data = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id.to_string())),
            ("name".to_string(), json!(name)),
            ("description".to_string(), json!(description)),
            ("monitorType".to_string(), json!("Metrics")),
            ("monitorSteps".to_string(), steps),
        ]);
        let mut create_by = CreateBy::new(data, self.props.clone());
        create_by.misc_data_props = numbers_taken_name();
        let created = self.service.create_with(monitors, create_by).await?;
        let monitor_id = created_id(&created.record, "monitor")?;
        self.service
            .update_columns_by_id_without_hooks(
                table("DataReconciliation")?,
                self.reconciliation_id,
                Map::from_iter([("monitorId".to_string(), json!(monitor_id.to_string()))]),
            )
            .await?;
        Ok((monitor_id, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sides_check_is_named_for_its_side_within_a_hundred_units() {
        assert_eq!(
            reconciliation_check_name("Orders match", Side::Source),
            "Orders match - source"
        );
        assert_eq!(
            reconciliation_check_name("Orders match", Side::Target),
            "Orders match - target"
        );
        let long = "x".repeat(120);
        let named = reconciliation_check_name(&long, Side::Source);
        assert_eq!(named.len(), 100);
        assert!(named.ends_with(" - source"));
    }

    #[test]
    fn a_measure_is_read_by_its_check() {
        assert_eq!(measure_check_type("Row Count"), "Row Count");
        assert_eq!(measure_check_type("Sum"), "Sum");
        assert_eq!(measure_check_type("Distinct Count"), "Distinct Count");
        assert_eq!(measure_check_type("Custom SQL"), "Custom SQL");
        assert_eq!(measure_check_type("anything"), "Row Count");
        assert!(does_measure_need_column("Sum"));
        assert!(does_measure_need_column("Distinct Count"));
        assert!(!does_measure_need_column("Row Count"));
        assert!(!does_measure_need_column("Custom SQL"));
    }

    #[test]
    fn the_monitor_goes_offline_on_a_drift_and_reads_a_checks_window() {
        let seed = ProjectSeed {
            online_monitor_status_id: "on".to_string(),
            offline_monitor_status_id: "off".to_string(),
            incident_severity_id: "sev".to_string(),
            alert_severity_id: "asev".to_string(),
        };
        let mut next = 0;
        let steps =
            build_data_reconciliation_monitor_steps("r1", "Orders match", 60, &seed, || {
                next += 1;
                format!("id{next}")
            });
        let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["metricMonitor"]["rollingTime"], "Past 2 Hours");
        let filter = &step["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]
            ["metricQueryData"]["filterData"];
        assert_eq!(
            filter["metricName"],
            "oneuptime.data.reconciliation.drifted"
        );
        assert_eq!(
            filter["attributes"],
            json!({ "oneuptime.data.reconciliation.id": "r1" })
        );
        let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        assert_eq!(criteria[0]["value"]["monitorStatusId"], "off");
        assert_eq!(
            criteria[0]["value"]["incidents"][0]["title"],
            "[Data] Orders match has drifted"
        );
        assert_eq!(criteria[1]["value"]["monitorStatusId"], "on");
    }
}
