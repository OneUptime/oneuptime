//! `DataObservability:CompareReconciliations` (Node's
//! `DataReconciliationCompare.compareAll`), every fifteen minutes: every
//! reconciliation's two sides, reconciled
//! ([`reconcile_sides`](crate::data_observability::reconciliation::reconcile_sides)).
//!
//! A failed side fails it, a side not read yet or read too far from the other
//! makes it wait, and two values read together are compared, once per pair,
//! written as the reconciliation metrics its monitor reads. After each
//! comparison, and whenever the two were read too far apart, both checks are
//! set to run at the same time, so their next values are read together.
//!
//! The reconciliations are read 200 at a time, oldest first, up to 20,000 a
//! run. Each page's metric rows are written before its comparisons are noted,
//! since a pair is compared once. Those ClickHouse does not take are noted
//! with the comparison and written by a job
//! ([`owed_metrics`](crate::data_observability::owed_metrics)).

use crate::data_observability::js::{
    clamp_utf16, decimal_column_text, decimal_column_value, opt_to_ms,
};
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricDefinition, MetricRowsWriter, MetricValue,
    RowsByProject,
};
use crate::data_observability::owed_metrics::{OwedBy, OwedMetrics};
use crate::data_observability::reconciliation::{
    reconcile_sides, ReconciliationOutcome, ReconciliationSide, ToleranceType,
};
use crate::data_observability::CheckError;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{FoundOut, FoundRow};
use ou_runtime::job_failures::one_failed;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The job this runs.
pub const COMPARE_RECONCILIATIONS: &str = "DataObservability:CompareReconciliations";

/// The reconciliations read at a time (`RECONCILIATIONS_PER_PAGE`).
pub const RECONCILIATIONS_PER_PAGE: i64 = 200;

/// The most reconciliations compared in one run (`MAX_RECONCILIATIONS_PER_RUN`).
pub const MAX_RECONCILIATIONS_PER_RUN: i64 = 20_000;

/// How often a check runs when its reconciliation says nothing
/// (`DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES`).
pub const DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES: i64 = 60;

/// The longest `statusMessage` its column keeps (`varchar(500)`), to which a
/// hook-free write cuts it.
pub const STATUS_MESSAGE_MAX_LENGTH: usize = 500;

/// What a side whose check was deleted says.
pub const DELETED_CHECK_MESSAGE: &str =
    "its check was deleted. Save the reconciliation to make it again.";

/// 1 when the two have drifted (`DataReconciliationMetricName.Drifted`).
pub const DRIFTED_METRIC: &str = "oneuptime.data.reconciliation.drifted";
/// The target's value less the source's (`DataReconciliationMetricName.Difference`).
pub const DIFFERENCE_METRIC: &str = "oneuptime.data.reconciliation.difference";
/// The difference as a percentage of the source's value
/// (`DataReconciliationMetricName.DifferencePercent`).
pub const DIFFERENCE_PERCENT_METRIC: &str = "oneuptime.data.reconciliation.difference_percent";

/// The attribute naming the reconciliation (`DataReconciliationAttribute.ReconciliationId`).
pub const RECONCILIATION_ID_ATTRIBUTE: &str = "oneuptime.data.reconciliation.id";
/// The attribute with its name (`DataReconciliationAttribute.ReconciliationName`).
pub const RECONCILIATION_NAME_ATTRIBUTE: &str = "oneuptime.data.reconciliation.name";

/// The record kind of a reconciliation's rows (`ServiceType.DataReconciliation`).
pub const DATA_RECONCILIATION_ENTITY_TYPE: &str = "DataReconciliation";

/// The metrics a reconciliation writes (`DATA_RECONCILIATION_METRICS`).
pub const DATA_RECONCILIATION_METRICS: [MetricDefinition; 3] = [
    MetricDefinition {
        name: DRIFTED_METRIC,
        description: "1 when a reconciliation's two tables have drifted beyond its tolerance, 0 when they agree.",
        unit: "",
    },
    MetricDefinition {
        name: DIFFERENCE_METRIC,
        description: "A reconciliation's target value less its source value, at its latest comparison.",
        unit: "",
    },
    MetricDefinition {
        name: DIFFERENCE_PERCENT_METRIC,
        description: "A reconciliation's difference as a percentage of its source value: 0 when both are 0.",
        unit: "%",
    },
];

/// A reconciliation as the comparison reads it (`RECONCILIATION_SELECT`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciliationRow {
    /// The reconciliation.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// How often its checks run, in minutes.
    pub interval_in_minutes: Option<i64>,
    /// `Absolute` or `Percent`.
    pub tolerance_type: String,
    /// Its tolerance, as Node's decimal column reads it: none when the column
    /// holds no finite number.
    pub tolerance: Option<f64>,
    /// The check reading its source.
    pub source_data_check_id: Option<Uuid>,
    /// The check reading its target.
    pub target_data_check_id: Option<Uuid>,
    /// Its status, as last written.
    pub status: Option<String>,
    /// Why, as last written.
    pub status_message: Option<String>,
    /// When the pair last compared was read.
    pub compared_at: Option<DateTime<Utc>>,
}

/// A side's check, as the comparison reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct SideCheckRow {
    /// The check.
    pub id: Uuid,
    /// Its last value, as Node's decimal column reads it.
    pub last_value: Option<f64>,
    /// When it last ran.
    pub last_run_at: Option<DateTime<Utc>>,
    /// `Ran` or `Failed`.
    pub last_run_status: Option<String>,
    /// Why its last run failed.
    pub last_run_message: Option<String>,
    /// When it runs next.
    pub next_run_at: Option<DateTime<Utc>>,
}

/// A side as its check says it (`readSide`): a deleted check fails it.
pub fn read_side(check: Option<&SideCheckRow>) -> ReconciliationSide {
    let Some(check) = check else {
        return ReconciliationSide {
            value: None,
            read_at: None,
            failed: true,
            message: Some(DELETED_CHECK_MESSAGE.to_string()),
        };
    };
    ReconciliationSide {
        value: check.last_value,
        read_at: check.last_run_at,
        failed: check.last_run_status.as_deref() == Some("Failed"),
        message: check
            .last_run_message
            .clone()
            .filter(|message| !message.is_empty()),
    }
}

/// A reconciliation's metric row (`buildReconciliationMetricRow`).
pub fn reconciliation_metric_row(
    reconciliation: &ReconciliationRow,
    metric_name: &str,
    value: f64,
    at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    build_metric_row(&MetricValue {
        project_id: reconciliation.project_id,
        entity_id: reconciliation.id,
        entity_type: DATA_RECONCILIATION_ENTITY_TYPE,
        metric_name,
        attributes: BTreeMap::from([
            (
                RECONCILIATION_ID_ATTRIBUTE.to_string(),
                reconciliation.id.to_string(),
            ),
            (
                RECONCILIATION_NAME_ATTRIBUTE.to_string(),
                reconciliation.name.clone(),
            ),
        ]),
        value,
        at,
        retention_days,
    })
}

/// The reconciliations after `skip`, [`RECONCILIATIONS_PER_PAGE`] of them,
/// oldest first.
pub async fn find_reconciliations_page(
    pool: &PgPool,
    skip: i64,
) -> Result<Vec<ReconciliationRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "intervalInMinutes", "toleranceType",
                  "tolerance"::text AS "tolerance", "sourceDataCheckId", "targetDataCheckId",
                  "status", "statusMessage", "comparedAt"
           FROM "DataReconciliation"
           WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1 OFFSET $2"#,
    )
    .bind(RECONCILIATIONS_PER_PAGE)
    .bind(skip)
    .fetch_all(pool)
    .await?;
    rows.iter().map(reconciliation_row).collect()
}

/// The reconciliations of `ids` that are not deleted.
pub async fn find_reconciliations_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<Vec<ReconciliationRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "intervalInMinutes", "toleranceType",
                  "tolerance"::text AS "tolerance", "sourceDataCheckId", "targetDataCheckId",
                  "status", "statusMessage", "comparedAt"
           FROM "DataReconciliation"
           WHERE "deletedAt" IS NULL AND "_id" = ANY($1)
           LIMIT $2"#,
    )
    .bind(ids)
    .bind(i64::try_from(ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    rows.iter().map(reconciliation_row).collect()
}

fn reconciliation_row(row: &sqlx::postgres::PgRow) -> Result<ReconciliationRow, sqlx::Error> {
    let tolerance: String = row.try_get("tolerance")?;
    Ok(ReconciliationRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        name: row.try_get("name")?,
        interval_in_minutes: row
            .try_get::<Option<i32>, _>("intervalInMinutes")?
            .map(i64::from),
        tolerance_type: row.try_get("toleranceType")?,
        tolerance: decimal_column_value(&tolerance),
        source_data_check_id: row.try_get("sourceDataCheckId")?,
        target_data_check_id: row.try_get("targetDataCheckId")?,
        status: row.try_get("status")?,
        status_message: row.try_get("statusMessage")?,
        compared_at: opt_to_ms(row.try_get("comparedAt")?),
    })
}

/// `compareForReconciliations`: the reconciliations whose sides a collection just read,
/// compared at once.
pub async fn compare_for_reconciliations(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let reconciliations = find_reconciliations_by_ids(pool, ids).await?;
    compare_many(pool, writer, retention, &reconciliations, now).await
}

/// The checks of `ids` that are not deleted.
pub async fn find_side_checks(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<Vec<SideCheckRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "lastValue"::text AS "lastValue", "lastRunAt", "lastRunStatus",
                  "lastRunMessage", "nextRunAt"
           FROM "DataCheck"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(SideCheckRow {
                id: row.try_get("_id")?,
                last_value: row
                    .try_get::<Option<String>, _>("lastValue")?
                    .and_then(|text| decimal_column_value(&text)),
                last_run_at: opt_to_ms(row.try_get("lastRunAt")?),
                last_run_status: row.try_get("lastRunStatus")?,
                last_run_message: row.try_get("lastRunMessage")?,
                next_run_at: opt_to_ms(row.try_get("nextRunAt")?),
            })
        })
        .collect()
}

/// Sets both checks to run at `at` (`runBothAt`), without their hooks: none
/// when the reconciliation is missing either.
async fn run_both_at(
    conn: &mut PgConnection,
    check_ids: impl IntoIterator<Item = Uuid>,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    for id in check_ids {
        sqlx::query(
            r#"UPDATE "DataCheck" SET "nextRunAt" = $2, "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// What a look at one reconciliation's two sides came to, as it is about to be
/// noted.
struct Look<'a> {
    reconciliation: &'a ReconciliationRow,
    /// Its two checks, when both are there.
    checks: Option<(&'a SideCheckRow, &'a SideCheckRow)>,
    source: ReconciliationSide,
    target: ReconciliationSide,
    outcome: ReconciliationOutcome,
    /// The metric rows of a new comparison.
    rows: Vec<Value>,
}

/// Looks at one reconciliation (`compareOne`). None when there is nothing to
/// note: its first save makes its checks, and a pair is compared once.
fn look_at<'a>(
    reconciliation: &'a ReconciliationRow,
    source: Option<&'a SideCheckRow>,
    target: Option<&'a SideCheckRow>,
    retention_days: i64,
) -> Option<Look<'a>> {
    if reconciliation.source_data_check_id.is_none()
        && reconciliation.target_data_check_id.is_none()
    {
        return None;
    }
    // `Number(tolerance) || 0`: a column holding no number is 0.
    let tolerance = reconciliation.tolerance.unwrap_or(0.0);
    let source_side = read_side(source);
    let target_side = read_side(target);
    let outcome = reconcile_sides(
        &source_side,
        &target_side,
        ToleranceType::read(&reconciliation.tolerance_type),
        tolerance,
    );
    let mut rows = Vec::new();
    if let ReconciliationOutcome::Compared {
        comparison,
        compared_at,
        ..
    } = &outcome
    {
        if reconciliation
            .compared_at
            .is_some_and(|kept| kept.timestamp_millis() >= compared_at.timestamp_millis())
        {
            return None;
        }
        let drifted = if comparison.is_drifted { 1.0 } else { 0.0 };
        for (metric_name, value) in [
            (DRIFTED_METRIC, drifted),
            (DIFFERENCE_METRIC, comparison.difference),
            (DIFFERENCE_PERCENT_METRIC, comparison.difference_percent),
        ] {
            rows.push(reconciliation_metric_row(
                reconciliation,
                metric_name,
                value,
                *compared_at,
                retention_days,
            ));
        }
    }
    Some(Look {
        reconciliation,
        checks: source.zip(target),
        source: source_side,
        target: target_side,
        outcome,
        rows,
    })
}

impl Look<'_> {
    /// Notes it on the reconciliation, with its checks' next runs, and in the
    /// same transaction its rows when they are `owed`. The workflows that wait
    /// for its status are told: for the values compared, only those that watch
    /// them.
    async fn note(
        self,
        pool: &PgPool,
        now: DateTime<Utc>,
        is_owed: bool,
    ) -> Result<(), sqlx::Error> {
        let mut found = FoundOut::about(FoundRow {
            table_name: "DataReconciliation",
            id: self.reconciliation.id,
            project_id: self.reconciliation.project_id,
            news: &["status", "statusChangedAt"],
            moves_with_every_pass: &[
                "statusMessage",
                "sourceValue",
                "targetValue",
                "difference",
                "differencePercent",
                "comparedAt",
            ],
        })
        .await;
        let mut tx = pool.begin().await?;
        found.read_before(&mut tx).await?;
        self.write(&mut tx, now).await?;
        found.read_after(&mut tx).await?;
        if is_owed && !self.rows.is_empty() {
            let owed = OwedMetrics {
                project_id: self.reconciliation.project_id,
                owed_by: OwedBy::Reconciliation,
                owed_since: Utc::now(),
                rows: self.rows,
                check: None,
            };
            owed.job().queue_on(&mut tx).await?;
        }
        tx.commit().await?;
        found.tell().await;
        Ok(())
    }

    async fn write(&self, conn: &mut PgConnection, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
        let reconciliation = self.reconciliation;
        let status_changed =
            reconciliation.status.as_deref() != Some(self.outcome.status().as_str());
        match &self.outcome {
            ReconciliationOutcome::NotCompared { status, message } => {
                if status_changed
                    || reconciliation.status_message.as_deref() != Some(message.as_str())
                {
                    sqlx::query(
                        r#"UPDATE "DataReconciliation"
                           SET "status" = $2, "statusMessage" = $3,
                               "statusChangedAt" = CASE WHEN $4 THEN $5 ELSE "statusChangedAt" END,
                               "updatedAt" = CURRENT_TIMESTAMP
                           WHERE "_id" = $1"#,
                    )
                    .bind(reconciliation.id)
                    .bind(status.as_str())
                    .bind(clamp_utf16(message, STATUS_MESSAGE_MAX_LENGTH).as_ref())
                    .bind(status_changed)
                    .bind(now)
                    .execute(&mut *conn)
                    .await?;
                }
                // Read too far apart: both run at the later of their next runs,
                // together, when both checks have one and they differ.
                let later = self.checks.and_then(|(source, target)| {
                    let next_runs: Vec<i64> = [source, target]
                        .iter()
                        .map(|check| check.next_run_at.map_or(0, |at| at.timestamp_millis()))
                        .filter(|time| *time > 0)
                        .collect();
                    match next_runs[..] {
                        [first, second] if first != second => {
                            DateTime::<Utc>::from_timestamp_millis(first.max(second))
                                .map(|at| ([source.id, target.id], at))
                        }
                        _ => None,
                    }
                });
                if let Some((check_ids, at)) = later {
                    run_both_at(conn, check_ids, at).await?;
                }
                Ok(())
            }
            ReconciliationOutcome::Compared {
                status,
                comparison,
                compared_at,
            } => {
                let numeric = |value: Option<f64>| value.and_then(decimal_column_text);
                sqlx::query(
                    r#"UPDATE "DataReconciliation"
                       SET "status" = $2, "statusMessage" = NULL,
                           "sourceValue" = $3::numeric, "targetValue" = $4::numeric,
                           "difference" = $5::numeric, "differencePercent" = $6::numeric,
                           "comparedAt" = $7,
                           "statusChangedAt" = CASE WHEN $8 THEN $9 ELSE "statusChangedAt" END,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1"#,
                )
                .bind(reconciliation.id)
                .bind(status.as_str())
                .bind(numeric(self.source.value))
                .bind(numeric(self.target.value))
                .bind(decimal_column_text(comparison.difference))
                .bind(decimal_column_text(comparison.difference_percent))
                .bind(compared_at)
                .bind(status_changed)
                .bind(now)
                .execute(&mut *conn)
                .await?;
                let interval_in_minutes = reconciliation
                    .interval_in_minutes
                    .filter(|minutes| *minutes != 0)
                    .unwrap_or(DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES);
                // A comparison needs both sides read, so both checks are there.
                let check_ids = self.checks.map(|(source, target)| [source.id, target.id]);
                run_both_at(
                    conn,
                    check_ids.into_iter().flatten(),
                    *compared_at + Duration::minutes(interval_in_minutes),
                )
                .await
            }
        }
    }
}

/// One page of reconciliations (`compareMany`): their checks read in one
/// statement, the retention read, each compared, the page's metric rows
/// written a project at a time, then each noted. Returns how many were
/// compared.
pub async fn compare_many(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    reconciliations: &[ReconciliationRow],
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    if reconciliations.is_empty() {
        return Ok(0);
    }
    let check_ids: Vec<Uuid> = reconciliations
        .iter()
        .flat_map(|reconciliation| {
            [
                reconciliation.source_data_check_id,
                reconciliation.target_data_check_id,
            ]
        })
        .flatten()
        .collect();
    let checks = if check_ids.is_empty() {
        Vec::new()
    } else {
        find_side_checks(pool, &check_ids).await?
    };
    let check_by_id: HashMap<Uuid, &SideCheckRow> =
        checks.iter().map(|check| (check.id, check)).collect();
    let side = |id: Option<Uuid>| id.and_then(|id| check_by_id.get(&id).copied());
    let retention_days = retention.retention_days(pool, Utc::now()).await;
    let looks: Vec<Look<'_>> = reconciliations
        .iter()
        .filter_map(|reconciliation| {
            look_at(
                reconciliation,
                side(reconciliation.source_data_check_id),
                side(reconciliation.target_data_check_id),
                retention_days,
            )
        })
        .collect();
    let mut rows_by_project = RowsByProject::default();
    for look in &looks {
        rows_by_project.add(look.reconciliation.project_id, look.rows.clone());
    }
    let mut refused: HashSet<Uuid> = HashSet::new();
    for (project_id, rows) in rows_by_project.into_projects() {
        let written = write_metric_rows(
            writer,
            project_id,
            &rows,
            &DATA_RECONCILIATION_METRICS,
            usize::MAX,
        )
        .await;
        if let Err(error) = written {
            tracing::error!(
                "Data Observability: what the reconciliations of project {project_id} compared was not taken and is tried again: {error}"
            );
            one_failed("projects", &error);
            refused.insert(project_id);
        }
    }
    // Those with nothing to note are done.
    let mut compared = (reconciliations.len() - looks.len()) as u64;
    for look in looks {
        let reconciliation = look.reconciliation;
        let is_owed = refused.contains(&reconciliation.project_id);
        match look.note(pool, now, is_owed).await {
            Ok(()) => compared += 1,
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not compare reconciliation {}",
                    reconciliation.id
                );
                tracing::error!("{error}");
                one_failed("reconciliations", &error);
            }
        }
    }
    Ok(compared)
}

/// Every reconciliation: the sweep that notices a side that stopped being
/// read (`compareAll`). Returns how many were compared.
pub async fn compare_all_reconciliations(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    let mut compared = 0;
    let mut skip = 0;
    while skip < MAX_RECONCILIATIONS_PER_RUN {
        let reconciliations = find_reconciliations_page(pool, skip).await?;
        compared += compare_many(pool, writer, retention, &reconciliations, now).await?;
        if (reconciliations.len() as i64) < RECONCILIATIONS_PER_PAGE {
            break;
        }
        skip += RECONCILIATIONS_PER_PAGE;
    }
    Ok(compared)
}
