//! What a collection's checks read, kept (Node's `DataCheckIngest.ts` at `9d77202ce4e`).
//!
//! Each value a check read becomes one `oneuptime.data.check.value` row - per segment for a
//! segmented check - tagged with the check, its table and the store, so its monitor can filter
//! on the check and group by segment. The check itself keeps how its last run went and when it
//! runs next. Only checks of the store the results came from are recorded: a collection - or a
//! Database Agent - cannot write another store's checks.
//!
//! The values are written first. Those ClickHouse does not take are noted with the run and written
//! by a job within minutes ([`owed_metrics`](super::owed_metrics)), since the check itself may not
//! run again for a day. Until then it says so, and does not pass.

use crate::data_observability::asset_facts::{attribute, data_table_key};
use crate::data_observability::check_alerts::DATA_CHECK_METRIC_NAME;
use crate::data_observability::check_planner::data_observability_settings;
use crate::data_observability::failing_rows::{mask_failing_rows, MaskedColumns};
use crate::data_observability::js::decimal_column_text;
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricDefinition, MetricRowsWriter, MetricValue,
    METRIC_ROWS_PER_INSERT,
};
use crate::data_observability::owed_metrics::{OwedBy, OwedMetrics, WaitingCheck};
use crate::data_observability::reconciliation_compare::compare_for_reconciliations;
use crate::data_observability::table_health::{DataCheckRunResult, MAX_CHECK_ERROR_LENGTH};
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::{is_js_uuid, utf16_prefix};
use ou_database_agent::rows::storable_text;
use ou_db_pg::data_check_health::refresh_checks;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::PgService;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use uuid::Uuid;

/// The check's attributes on its metric rows.
pub mod check_attribute {
    /// The check's id.
    pub const CHECK_ID: &str = "oneuptime.data.check.id";
    /// The check's name.
    pub const CHECK_NAME: &str = "oneuptime.data.check.name";
    /// The check's type.
    pub const CHECK_TYPE: &str = "oneuptime.data.check.type";
    /// The segment column's value, for a segmented check.
    pub const SEGMENT: &str = "oneuptime.data.check.segment";
}

/// `DATA_CHECK_METRIC_DESCRIPTION`.
pub const DATA_CHECK_METRIC_DESCRIPTION: &str = "The value a data check read: a percentage, a count, a minimum, a maximum or an average, per segment when it has one.";

/// The metric a check writes, as the project's metric catalog lists it.
pub const DATA_CHECK_METRICS: [MetricDefinition; 1] = [MetricDefinition {
    name: DATA_CHECK_METRIC_NAME,
    description: DATA_CHECK_METRIC_DESCRIPTION,
    unit: "",
}];

/// How a check's last run went (`DataCheckRunStatus`).
pub const RUN_STATUS_RAN: &str = "Ran";
/// A run that could not read its value.
pub const RUN_STATUS_FAILED: &str = "Failed";
/// How often a check runs when nothing says.
pub const DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES: i64 = 60;
/// A collection on the five-minute tick starts a moment after it: one interval after is just
/// past the tick it should run on, so a minute's slack keeps it on its tick.
const COLLECTION_TICK_SLACK_IN_MINUTES: i64 = 1;

/// What a check says while its value is not in ClickHouse yet, where its alert reads it.
const VALUE_NOT_STORED: &str = "The check read its value, but OneUptime could not store it yet, so no alert has seen it. OneUptime tries again every few minutes.";

/// `getNextCollectionTime`.
pub fn next_collection_time(after: DateTime<Utc>, interval_in_minutes: i64) -> DateTime<Utc> {
    after + Duration::minutes(interval_in_minutes - COLLECTION_TICK_SLACK_IN_MINUTES)
}

/// The store a collection read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestStore {
    /// The store.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
}

/// `getLastRunMessage`: what a check's run says beside its status - why it could not run, that
/// it ran at its second try, that it read no value; none when it ran with nothing to say.
pub fn last_run_message(result: &DataCheckRunResult) -> Option<String> {
    let kept = |message: &str| storable_text(utf16_prefix(message, MAX_CHECK_ERROR_LENGTH));
    if let Some(error) = &result.error {
        return Some(kept(error));
    }
    let mut notes = Vec::new();
    if let Some(after) = &result.restarted_after {
        notes.push(format!(
            "Ran at its second try, started again after its first failed for a moment: {after}"
        ));
    }
    if result.values.is_empty() {
        notes.push(
            "The check read no value: the table, or the rows it reads, are empty.".to_string(),
        );
    }
    (!notes.is_empty()).then(|| kept(&notes.join(" ")))
}

struct KnownCheck {
    id: Uuid,
    name: String,
    check_type: String,
    data_asset_id: Uuid,
    interval_in_minutes: Option<i32>,
    data_reconciliation_id: Option<Uuid>,
}

/// One run of a check, as it is about to be noted.
struct CheckRun<'a> {
    check: &'a KnownCheck,
    result: &'a DataCheckRunResult,
    /// Its rows among those of the collection.
    rows: Range<usize>,
}

impl CheckRun<'_> {
    /// Notes the run on its check, and in the same transaction the `owed` rows that ClickHouse
    /// did not take.
    async fn note(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        owed: Vec<Value>,
        keep_failing_rows: bool,
        collected_at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let (check, result) = (self.check, self.result);
        let message = last_run_message(result);
        // A reconciliation compares what its two checks read, stored or not: they ran.
        let waits = !owed.is_empty() && check.data_reconciliation_id.is_none();
        let (status, says) = if result.error.is_some() {
            (RUN_STATUS_FAILED, message.as_deref())
        } else if waits {
            (RUN_STATUS_FAILED, Some(VALUE_NOT_STORED))
        } else {
            (RUN_STATUS_RAN, message.as_deref())
        };
        let interval = check
            .interval_in_minutes
            .map(i64::from)
            .filter(|i| *i != 0)
            .unwrap_or(DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES);
        // A project that keeps no failing rows keeps none of an earlier run either; one that
        // keeps them keeps what a run brings, masked again by what the server knows
        // (`getFailingRowsToWrite`), and a run that brings none leaves the last ones as they were.
        let failing_rows: Option<Option<Value>> = if keep_failing_rows {
            result.failing_rows.as_ref().map(|rows| {
                Some(Value::Array(
                    mask_failing_rows(rows, &MaskedColumns::new())
                        .into_iter()
                        .map(Value::Object)
                        .collect(),
                ))
            })
        } else {
            Some(None)
        };
        let mut tx = pool.begin().await?;
        sqlx::query(
            r#"UPDATE "DataCheck"
               SET "lastRunAt" = $2,
                   "lastRunStatus" = $3,
                   "lastRunMessage" = $4,
                   "lastValue" = $5::numeric,
                   "lastSegmentCount" = $6,
                   "failingRowsSample" = CASE WHEN $7 THEN $8 ELSE "failingRowsSample" END,
                   "nextRunAt" = $9,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(check.id)
        .bind(collected_at)
        .bind(status)
        .bind(says)
        .bind(
            result
                .values
                .first()
                .and_then(|v| decimal_column_text(v.value)),
        )
        .bind(i32::try_from(result.values.len()).unwrap_or(i32::MAX))
        .bind(failing_rows.is_some())
        .bind(failing_rows.flatten())
        .bind(next_collection_time(collected_at, interval))
        .execute(&mut *tx)
        .await?;
        if !owed.is_empty() {
            let owed = OwedMetrics {
                project_id,
                owed_by: OwedBy::Check,
                owed_since: Utc::now(),
                rows: owed,
                check: waits.then_some(WaitingCheck {
                    id: check.id,
                    ran_at: collected_at,
                    message,
                }),
            };
            owed.job().queue_on(&mut tx).await?;
        }
        tx.commit().await
    }
}

/// `DataCheckIngest.recordResults`: each result of one of the store's checks recorded on its
/// check and as its metric rows; then how each check stands, and the reconciliations whose
/// sides were read. Returns how many metric rows were written.
pub async fn record_check_results(
    pool: &PgPool,
    service: &PgService,
    writer: &dyn MetricRowsWriter,
    store: &IngestStore,
    results: &[DataCheckRunResult],
    collected_at: DateTime<Utc>,
) -> Result<usize, String> {
    let mut ids: Vec<Uuid> = results
        .iter()
        .filter(|result| is_js_uuid(&result.check_id))
        .filter_map(|result| Uuid::parse_str(&result.check_id).ok())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "checkType", "dataAssetId", "intervalInMinutes", "dataReconciliationId"
           FROM "DataCheck"
           WHERE "_id" = ANY($1) AND "dataStoreId" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .bind(store.id)
    .bind(store.project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut checks: Vec<KnownCheck> = Vec::with_capacity(rows.len());
    for row in &rows {
        checks.push(KnownCheck {
            id: row.try_get("_id").map_err(|e| e.to_string())?,
            name: row.try_get("name").map_err(|e| e.to_string())?,
            check_type: row.try_get("checkType").map_err(|e| e.to_string())?,
            data_asset_id: row.try_get("dataAssetId").map_err(|e| e.to_string())?,
            interval_in_minutes: row
                .try_get("intervalInMinutes")
                .map_err(|e| e.to_string())?,
            data_reconciliation_id: row
                .try_get("dataReconciliationId")
                .map_err(|e| e.to_string())?,
        });
    }
    let check_by_id: HashMap<String, &KnownCheck> = checks
        .iter()
        .map(|check| (check.id.to_string(), check))
        .collect();
    let mut asset_ids: Vec<Uuid> = checks.iter().map(|check| check.data_asset_id).collect();
    asset_ids.sort_unstable();
    asset_ids.dedup();
    let asset_rows = if asset_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT "_id", "schemaName", "name" FROM "DataAsset" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&asset_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?
    };
    let mut asset_keys: HashMap<Uuid, String> = HashMap::new();
    for row in &asset_rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let schema: Option<String> = row.try_get("schemaName").map_err(|e| e.to_string())?;
        let name: Option<String> = row.try_get("name").map_err(|e| e.to_string())?;
        asset_keys.insert(
            id,
            data_table_key(
                schema.as_deref().unwrap_or_default(),
                name.as_deref().unwrap_or_default(),
            ),
        );
    }
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(pool, Utc::now())
        .await;
    let settings = data_observability_settings(pool, service, store.project_id)
        .await
        .map_err(|e| e.to_string())?;
    let mut metric_rows = Vec::new();
    let mut runs: Vec<CheckRun<'_>> = Vec::new();
    for result in results {
        let Some(&check) = check_by_id.get(&result.check_id) else {
            continue;
        };
        let first_row = metric_rows.len();
        if let (Some(table_key), None) = (asset_keys.get(&check.data_asset_id), &result.error) {
            for value in &result.values {
                let mut attributes = BTreeMap::new();
                attributes.insert(attribute::DATA_STORE_ID.to_string(), store.id.to_string());
                attributes.insert(attribute::DATA_STORE_NAME.to_string(), store.name.clone());
                attributes.insert(attribute::DATA_STORE_KIND.to_string(), store.kind.clone());
                attributes.insert(
                    attribute::TABLE_ID.to_string(),
                    check.data_asset_id.to_string(),
                );
                attributes.insert(attribute::TABLE_KEY.to_string(), table_key.clone());
                attributes.insert(check_attribute::CHECK_ID.to_string(), check.id.to_string());
                attributes.insert(check_attribute::CHECK_NAME.to_string(), check.name.clone());
                attributes.insert(
                    check_attribute::CHECK_TYPE.to_string(),
                    check.check_type.clone(),
                );
                if let Some(segment) = &value.segment {
                    attributes.insert(check_attribute::SEGMENT.to_string(), segment.clone());
                }
                metric_rows.push(build_metric_row(&MetricValue {
                    project_id: store.project_id,
                    entity_id: store.id,
                    entity_type: "DataStore",
                    metric_name: DATA_CHECK_METRIC_NAME,
                    attributes,
                    value: value.value,
                    at: collected_at,
                    retention_days,
                }));
            }
        }
        runs.push(CheckRun {
            check,
            result,
            rows: first_row..metric_rows.len(),
        });
    }
    let written = write_metric_rows(
        writer,
        store.project_id,
        &metric_rows,
        &DATA_CHECK_METRICS,
        METRIC_ROWS_PER_INSERT,
    )
    .await;
    if let Err(error) = &written {
        tracing::error!(
            "Data Observability: the values that the checks of store {} read were not taken and are tried again: {error}",
            store.id
        );
    }
    for run in &runs {
        let owed = match &written {
            Ok(()) => Vec::new(),
            Err(_) => metric_rows[run.rows.clone()].to_vec(),
        };
        let noted = run
            .note(
                pool,
                store.project_id,
                owed,
                settings.keep_failing_rows,
                collected_at,
            )
            .await;
        if let Err(error) = noted {
            tracing::error!(
                "Data Observability: could not record the run of check {}: {error}",
                run.check.id
            );
        }
    }
    // How each check stands after its run, kept on it so Checks lists the failing ones first.
    let check_ids: Vec<Uuid> = checks.iter().map(|check| check.id).collect();
    refresh_checks(pool, &check_ids, Some(store.project_id)).await;
    // A reconciliation compares its sides as soon as both have been read together.
    let reconciliation_ids: Vec<Uuid> = checks
        .iter()
        .filter_map(|check| check.data_reconciliation_id)
        .collect();
    if !reconciliation_ids.is_empty() {
        if let Err(error) = compare_for_reconciliations(
            pool,
            writer,
            MonitorMetricRetention::shared(),
            &reconciliation_ids,
            collected_at,
        )
        .await
        {
            tracing::error!(
                "Data Observability: could not compare the reconciliations of store {}: {error}",
                store.id
            );
        }
    }
    Ok(written.map_or(0, |()| metric_rows.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_database_agent::rows::CheckValue;

    #[test]
    fn a_run_says_what_it_did() {
        let mut result = DataCheckRunResult::failed("c", "relation \"x\" does not exist");
        assert_eq!(
            last_run_message(&result).as_deref(),
            Some("relation \"x\" does not exist")
        );
        result.error = None;
        assert_eq!(
            last_run_message(&result).as_deref(),
            Some("The check read no value: the table, or the rows it reads, are empty.")
        );
        result.values = vec![CheckValue {
            segment: None,
            value: 1.0,
        }];
        assert_eq!(last_run_message(&result), None);
    }
}
