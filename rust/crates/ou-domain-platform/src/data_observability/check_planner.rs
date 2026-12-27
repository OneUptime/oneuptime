//! The checks a store's collection runs (Node's `DataCheckPlanner.ts`, `DataCheckResults.ts`
//! and `DataObservabilitySettingService.getOrCreateForProject`, at `9d77202ce4e`).
//!
//! Checks run with their store's table health - the same claim, the same session, by OneUptime
//! or by the store's Database Agent - when they are due. Each statement is built here, on the
//! server, from the check and its table as the catalog has them; an agent is handed the check as
//! its type and the names it reads, and builds its own. A check whose statement cannot be built
//! (its table is gone, its column dropped) fails here, with the reason, and never reaches the
//! database.

use crate::data_observability::asset_facts::data_table_key;
use crate::data_observability::check_sql::{
    build_data_check_sample_statement, build_data_check_statement, build_freshness_statement,
    DataCheckTarget,
};
use crate::data_observability::failing_rows::MaskedColumns;
use crate::data_observability::js::decimal_column_value;
use crate::data_observability::table_health::{CollectedTable, DataCheckRunResult};
use crate::data_observability::table_reads::table_sensitivity;
use chrono::{DateTime, Timelike, Utc};
use ou_cache::CacheBackend;
use ou_database_agent::check_types::{is_query_check_type, DBT_TEST};
use ou_database_agent::work::{DatabaseAgentCheck, DatabaseAgentFreshnessRead};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most checks one collection runs; the rest wait for the next one.
pub const MAX_CHECKS_PER_COLLECTION: i64 = 50;
/// The most freshness columns one collection reads; the next goes on with the rest.
pub const MAX_FRESHNESS_READS_PER_COLLECTION: usize = 50;
/// How long into an hour a collection still counts as that hour's first.
const FIRST_COLLECTION_OF_THE_HOUR_IN_MINUTES: u32 = 5;
/// A gigabyte, in bytes.
pub const BYTES_IN_A_GIGABYTE: u64 = 1024 * 1024 * 1024;
/// The engines that bill by what a query reads: a check there runs under the project's limit.
const ENGINES_BILLED_BY_BYTES: [&str; 2] = ["bigquery", "athena"];

/// Why a check of a dropped table does not run.
pub const TABLE_GONE_REFUSAL: &str = "The table is no longer in its database.";

/// Optional limits enforced while executing one check aggregate (`DataCheckLimits`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckLimits {
    /// The most bytes the check may scan, where the warehouse bills by bytes scanned.
    pub max_bytes_scanned: Option<u64>,
}

/// One check to run at a collection: its statement, built by the server.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedDataCheck {
    /// The check.
    pub check_id: String,
    /// Its type.
    pub check_type: String,
    /// Whether it reads one row per segment.
    pub is_segmented: bool,
    /// Its statement.
    pub sql: String,
    /// Its parameters.
    pub params: Vec<String>,
    /// The most bytes it may scan, where the warehouse bills by them.
    pub max_bytes_scanned: Option<u64>,
    /// A few of the rows it finds failing, read after it, where the project keeps them.
    pub sample: Option<PlannedSample>,
}

/// The statement that reads a few of the rows a check found failing, and the table's columns to
/// mask in what it reads.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedSample {
    /// Its statement.
    pub sql: String,
    /// Its parameters.
    pub params: Vec<String>,
    /// The columns known to hold sensitive data, and their types (`maskedColumns`).
    pub masked_columns: MaskedColumns,
}

/// Which columns of a table to mask in a sample of its failing rows (`readMaskedColumns`): the
/// ones the scans found, and those whose names say what they hold, each by its type.
async fn masked_columns_of(
    pool: &PgPool,
    project_id: Uuid,
    data_asset_id: Uuid,
) -> Result<MaskedColumns, sqlx::Error> {
    Ok(table_sensitivity(pool, project_id, data_asset_id)
        .await?
        .iter()
        .filter_map(|item| {
            let column = item.get("column").and_then(Value::as_str)?;
            let data_type = item
                .get("dataTypeId")
                .and_then(Value::as_str)
                .filter(|data_type| !data_type.is_empty())?;
            Some((column.to_lowercase(), data_type.to_string()))
        })
        .collect())
}

/// A table's freshness column, read at a collection; no statement this time says only that the
/// table's change time comes from the column, and is not known now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFreshnessRead {
    /// `schema.table`.
    pub table_key: String,
    /// Its statement.
    pub sql: Option<String>,
    /// Its parameters.
    pub params: Vec<String>,
}

/// The checks a collection runs, and those that cannot run, with why.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataCheckPlan {
    /// The checks to run.
    pub planned: Vec<PlannedDataCheck>,
    /// Checks that cannot run, recorded as failed runs.
    pub refused: Vec<DataCheckRunResult>,
    /// Tables whose change time comes from a column of their own.
    pub freshness_reads: Vec<PlannedFreshnessRead>,
    /// Leave the checks for the next collection when the database is busy.
    pub wait_when_busy: bool,
    /// The most bytes one freshness read may scan, where the warehouse bills by them.
    pub freshness_max_bytes_scanned: Option<u64>,
}

/// The checks a Database Agent runs: each as its type and the names it reads, never a
/// statement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataCheckAgentPlan {
    /// The checks.
    pub checks: Vec<DatabaseAgentCheck>,
    /// Checks the server's builder refused.
    pub refused: Vec<DataCheckRunResult>,
    /// The freshness columns to read.
    pub freshness_reads: Vec<DatabaseAgentFreshnessRead>,
    /// Leave the checks for the next collection when the database is busy.
    pub wait_when_busy: bool,
}

/// A project's Data Observability settings, as a collection reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataObservabilitySettings {
    /// The most a check may read where the warehouse bills by it, in GB.
    pub max_gigabytes_scanned_per_check: i64,
    /// Leave the checks for the next collection when the database is busy.
    pub wait_when_database_is_busy: bool,
    /// Keep a masked sample of the rows a check finds failing.
    pub keep_failing_rows: bool,
}

impl Default for DataObservabilitySettings {
    fn default() -> Self {
        Self {
            max_gigabytes_scanned_per_check: 10,
            wait_when_database_is_busy: true,
            keep_failing_rows: false,
        }
    }
}

async fn read_settings_row(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<DataObservabilitySettings>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "maxGigabytesScannedPerCheck", "waitWhenDatabaseIsBusy", "keepFailingRows"
           FROM "DataObservabilitySetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(DataObservabilitySettings {
            max_gigabytes_scanned_per_check: i64::from(
                row.try_get::<Option<i32>, _>("maxGigabytesScannedPerCheck")?
                    .unwrap_or(10),
            ),
            wait_when_database_is_busy: row
                .try_get::<Option<bool>, _>("waitWhenDatabaseIsBusy")?
                .unwrap_or(true),
            keep_failing_rows: row
                .try_get::<Option<bool>, _>("keepFailingRows")?
                .unwrap_or(false),
        })
    })
    .transpose()
}

/// `DataObservabilitySettingService.getOrCreateForProject`: the project's settings, made with
/// their defaults the first time anything asks for them, so a planned check reads the same
/// limits whether or not anyone opened Settings.
pub async fn data_observability_settings(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
) -> Result<DataObservabilitySettings, sqlx::Error> {
    if let Some(settings) = read_settings_row(pool, project_id).await? {
        return Ok(settings);
    }
    if let Some(table) = find_table("DataObservabilitySetting") {
        let mut data = serde_json::Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        // Another caller made it first: theirs is read below.
        let _ = service
            .create(table, data, &InteractionProps::root(), Vec::new())
            .await;
    }
    Ok(read_settings_row(pool, project_id)
        .await?
        .unwrap_or_default())
}

/// A due check, as the store's collection reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct DueCheck {
    /// The check.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its table.
    pub data_asset_id: Uuid,
    /// Its type.
    pub check_type: String,
    /// The column it reads.
    pub column_name: Option<String>,
    /// The column it reads one value per.
    pub segment_column: Option<String>,
    /// An Invalid Percent check's accepted values.
    pub accepted_values: Option<Vec<String>>,
    /// A Format Mismatch Percent check's pattern.
    pub pattern: Option<String>,
    /// `schema.table` an Orphan Count check refers to.
    pub reference_table_key: Option<String>,
    /// The column it refers to.
    pub reference_column_name: Option<String>,
    /// A query check's query.
    pub custom_sql: Option<String>,
    /// The share of rows it reads.
    pub sample_percent: Option<f64>,
}

/// `readDueChecks`: the store's due checks, as many as one collection runs. dbt runs its own
/// tests: OneUptime only reads their results.
async fn read_due_checks(
    pool: &PgPool,
    data_store_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<DueCheck>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "dataAssetId", "checkType", "columnName", "segmentColumn",
                  "acceptedValues", "pattern", "referenceTableKey", "referenceColumnName",
                  "customSql", "samplePercent"::text AS "samplePercent"
           FROM "DataCheck"
           WHERE "dataStoreId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = true
             AND ("nextRunAt" IS NULL OR "nextRunAt" <= $2)
             AND "checkType" <> $3
           ORDER BY "nextRunAt" ASC NULLS FIRST, "_id" ASC
           LIMIT $4"#,
    )
    .bind(data_store_id)
    .bind(now)
    .bind(DBT_TEST)
    .bind(MAX_CHECKS_PER_COLLECTION)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let accepted: Option<Value> = row.try_get("acceptedValues")?;
            Ok(DueCheck {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                data_asset_id: row.try_get("dataAssetId")?,
                check_type: row.try_get("checkType")?,
                column_name: row.try_get("columnName")?,
                segment_column: row.try_get("segmentColumn")?,
                accepted_values: accepted.and_then(|value| {
                    value.as_array().map(|list| {
                        list.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                }),
                pattern: row.try_get("pattern")?,
                reference_table_key: row.try_get("referenceTableKey")?,
                reference_column_name: row.try_get("referenceColumnName")?,
                custom_sql: row.try_get("customSql")?,
                sample_percent: row
                    .try_get::<Option<String>, _>("samplePercent")?
                    .as_deref()
                    .and_then(decimal_column_value),
            })
        })
        .collect()
}

/// A table whose change time comes from a column of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FreshnessAsset {
    id: Uuid,
    project_id: Uuid,
    schema_name: String,
    name: String,
    freshness_column: String,
}

impl FreshnessAsset {
    fn table_key(&self) -> String {
        data_table_key(&self.schema_name, &self.name)
    }
}

async fn read_freshness_assets(
    pool: &PgPool,
    data_store_id: Uuid,
) -> Result<Vec<FreshnessAsset>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "schemaName", "name", "freshnessColumn"
           FROM "DataAsset"
           WHERE "dataStoreId" = $1
             AND "deletedAt" IS NULL
             AND "isDropped" = false
             AND "freshnessColumn" IS NOT NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(data_store_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(FreshnessAsset {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                schema_name: row
                    .try_get::<Option<String>, _>("schemaName")?
                    .unwrap_or_default(),
                name: row.try_get("name")?,
                freshness_column: row.try_get("freshnessColumn")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map(|assets| {
            assets
                .into_iter()
                .filter(|asset| !asset.name.is_empty() && !asset.freshness_column.is_empty())
                .collect()
        })
}

/// The tables whose freshness columns this collection reads, and those it leaves to the next:
/// it goes on after the one the store's last collection ended with.
async fn share_of_this_collection(
    cache: &dyn CacheBackend,
    data_store_id: Uuid,
    assets: Vec<FreshnessAsset>,
) -> (Vec<FreshnessAsset>, Vec<FreshnessAsset>) {
    if assets.len() <= MAX_FRESHNESS_READS_PER_COLLECTION {
        return (assets, Vec::new());
    }
    let job = format!("DataObservability:FreshnessColumns:{data_store_id}");
    let last = read_cursor(cache, &job).await;
    let mut read: Vec<FreshnessAsset> =
        order_for_rotation(assets, |asset| Some(asset.id.to_string()), last.as_deref())
            .into_iter()
            .map(|(_, asset)| asset)
            .collect();
    let left = read.split_off(MAX_FRESHNESS_READS_PER_COLLECTION);
    if let Some(last) = read.last() {
        RotationRun::new(cache, &job)
            .begin(&last.id.to_string(), &JobDeadline::none())
            .await;
    }
    tracing::info!(
        "{job}: {} of {} are left for the next collection of their database",
        left.len(),
        read.len() + left.len()
    );
    (read, left)
}

/// For what a Database Agent or a probe reports of a database with more freshness columns than one
/// collection reads: the change times of the tables it was not asked about are not known this
/// time, so the last ones stand.
pub async fn keep_change_times_not_read(
    pool: &PgPool,
    data_store_id: Uuid,
    tables: &mut [CollectedTable],
) -> Result<(), sqlx::Error> {
    let assets = read_freshness_assets(pool, data_store_id).await?;
    if assets.len() <= MAX_FRESHNESS_READS_PER_COLLECTION {
        return Ok(());
    }
    let keys: HashSet<String> = assets.iter().map(FreshnessAsset::table_key).collect();
    for table in tables {
        if !table.is_change_time_from_data
            && keys.contains(&data_table_key(&table.schema, &table.name))
        {
            table.is_change_time_from_data = true;
            table.seconds_since_change = None;
        }
    }
    Ok(())
}

/// A check's table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckAsset {
    schema_name: String,
    name: String,
    is_dropped: bool,
}

async fn read_assets_of(
    pool: &PgPool,
    checks: &[DueCheck],
) -> Result<HashMap<Uuid, CheckAsset>, sqlx::Error> {
    let mut ids: Vec<Uuid> = checks.iter().map(|check| check.data_asset_id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "schemaName", "name", "isDropped"
           FROM "DataAsset"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("_id")?,
                CheckAsset {
                    schema_name: row
                        .try_get::<Option<String>, _>("schemaName")?
                        .unwrap_or_default(),
                    name: row
                        .try_get::<Option<String>, _>("name")?
                        .unwrap_or_default(),
                    is_dropped: row
                        .try_get::<Option<bool>, _>("isDropped")?
                        .unwrap_or(false),
                },
            ))
        })
        .collect()
}

/// `splitTableKey`.
fn split_table_key(key: &str) -> (String, String) {
    match key.find('.') {
        Some(dot) if dot > 0 => (key[..dot].to_string(), key[dot + 1..].to_string()),
        _ => (String::new(), key.to_string()),
    }
}

/// `targetOf`: a check as a target of the server's builder.
fn target_of(check: &DueCheck, asset: &CheckAsset) -> DataCheckTarget {
    let reference = check
        .reference_table_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .map(split_table_key);
    DataCheckTarget {
        check_type: check.check_type.clone(),
        schema_name: asset.schema_name.clone(),
        table_name: asset.name.clone(),
        column_name: check.column_name.clone(),
        segment_column: check.segment_column.clone(),
        accepted_values: check.accepted_values.clone(),
        pattern: check.pattern.clone(),
        reference_schema_name: reference.as_ref().map(|(schema, _)| schema.clone()),
        reference_table_name: reference.map(|(_, table)| table),
        reference_column_name: check.reference_column_name.clone(),
        custom_sql: check.custom_sql.clone(),
        sample_percent: check.sample_percent,
    }
}

fn check_limits(settings: &DataObservabilitySettings, engine: &str) -> Option<u64> {
    ENGINES_BILLED_BY_BYTES.contains(&engine).then(|| {
        u64::try_from(settings.max_gigabytes_scanned_per_check.max(1))
            .unwrap_or(10)
            .saturating_mul(BYTES_IN_A_GIGABYTE)
    })
}

/// `planDueChecks`: the store's due checks and freshness reads, their statements built for
/// `engine`.
pub async fn plan_due_checks(
    pool: &PgPool,
    service: &PgService,
    cache: &dyn CacheBackend,
    data_store_id: Uuid,
    engine: &str,
    now: DateTime<Utc>,
) -> Result<DataCheckPlan, sqlx::Error> {
    let mut plan = DataCheckPlan::default();
    let checks = read_due_checks(pool, data_store_id, now).await?;
    let freshness_assets = read_freshness_assets(pool, data_store_id).await?;
    let Some(project_id) = checks
        .first()
        .map(|check| check.project_id)
        .or_else(|| freshness_assets.first().map(|asset| asset.project_id))
    else {
        return Ok(plan);
    };
    let settings = data_observability_settings(pool, service, project_id).await?;
    let limits = check_limits(&settings, engine);
    plan.freshness_max_bytes_scanned = limits;
    plan.wait_when_busy = settings.wait_when_database_is_busy;
    // Read at every collection, unless reading it costs money by what it scans: there, in the
    // first collection of each hour.
    let is_read = !ENGINES_BILLED_BY_BYTES.contains(&engine)
        || now.minute() < FIRST_COLLECTION_OF_THE_HOUR_IN_MINUTES;
    let (read, left) = if is_read {
        share_of_this_collection(cache, data_store_id, freshness_assets).await
    } else {
        (Vec::new(), freshness_assets)
    };
    let planned = |asset: &FreshnessAsset, sql: Option<String>| PlannedFreshnessRead {
        table_key: asset.table_key(),
        sql,
        params: Vec::new(),
    };
    for asset in &read {
        let sql = build_freshness_statement(
            engine,
            &asset.schema_name,
            &asset.name,
            &asset.freshness_column,
        );
        plan.freshness_reads.push(planned(asset, sql.ok()));
    }
    plan.freshness_reads
        .extend(left.iter().map(|asset| planned(asset, None)));
    if checks.is_empty() {
        return Ok(plan);
    }
    let assets = read_assets_of(pool, &checks).await?;
    for check in &checks {
        let check_id = check.id.to_string();
        let Some(asset) = assets
            .get(&check.data_asset_id)
            .filter(|asset| !asset.is_dropped && !asset.name.is_empty())
        else {
            plan.refused
                .push(DataCheckRunResult::failed(check_id, TABLE_GONE_REFUSAL));
            continue;
        };
        let target = target_of(check, asset);
        // A sample's statement the builder refuses refuses its check, as Node's did.
        let built = build_data_check_statement(engine, &target).and_then(|statement| {
            let sample = if settings.keep_failing_rows {
                build_data_check_sample_statement(engine, &target)?
            } else {
                None
            };
            Ok((statement, sample))
        });
        match built {
            Ok((statement, sample)) => {
                let sample = match sample {
                    Some((sql, params)) => Some(PlannedSample {
                        sql,
                        params,
                        masked_columns: masked_columns_of(
                            pool,
                            check.project_id,
                            check.data_asset_id,
                        )
                        .await?,
                    }),
                    None => None,
                };
                plan.planned.push(PlannedDataCheck {
                    check_id,
                    check_type: check.check_type.clone(),
                    is_segmented: statement.is_segmented,
                    sql: statement.sql,
                    params: statement.params,
                    max_bytes_scanned: limits,
                    sample,
                });
            }
            Err(error) => plan
                .refused
                .push(DataCheckRunResult::failed(check_id, error)),
        }
    }
    Ok(plan)
}

/// `planDueChecksForAgent`: the due checks of a store a Database Agent reads, as the agent is
/// handed them - typed, never a statement. A check the server's builder refuses is refused here
/// as for a worker, with the same reason, and built again, and judged, on the agent.
pub async fn plan_due_checks_for_agent(
    pool: &PgPool,
    service: &PgService,
    cache: &dyn CacheBackend,
    data_store_id: Uuid,
    engine: &str,
    now: DateTime<Utc>,
) -> Result<DataCheckAgentPlan, sqlx::Error> {
    let mut plan = DataCheckAgentPlan::default();
    let checks = read_due_checks(pool, data_store_id, now).await?;
    let freshness_assets = read_freshness_assets(pool, data_store_id).await?;
    let Some(project_id) = checks
        .first()
        .map(|check| check.project_id)
        .or_else(|| freshness_assets.first().map(|asset| asset.project_id))
    else {
        return Ok(plan);
    };
    let settings = data_observability_settings(pool, service, project_id).await?;
    plan.wait_when_busy = settings.wait_when_database_is_busy;
    let (read, _) = share_of_this_collection(cache, data_store_id, freshness_assets).await;
    plan.freshness_reads = read
        .iter()
        .map(|asset| DatabaseAgentFreshnessRead {
            table_key: asset.table_key(),
            schema_name: asset.schema_name.clone(),
            table_name: asset.name.clone(),
            column_name: asset.freshness_column.clone(),
        })
        .collect();
    let assets = read_assets_of(pool, &checks).await?;
    for check in &checks {
        let check_id = check.id.to_string();
        let Some(asset) = assets
            .get(&check.data_asset_id)
            .filter(|asset| !asset.is_dropped && !asset.name.is_empty())
        else {
            plan.refused
                .push(DataCheckRunResult::failed(check_id, TABLE_GONE_REFUSAL));
            continue;
        };
        let target = target_of(check, asset);
        if let Err(error) = build_data_check_statement(engine, &target) {
            plan.refused
                .push(DataCheckRunResult::failed(check_id, error));
            continue;
        }
        let has_reference = target
            .reference_table_name
            .as_deref()
            .is_some_and(|table| !table.is_empty());
        let non_empty = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        plan.checks.push(DatabaseAgentCheck {
            check_id,
            check_type: target.check_type.clone(),
            schema_name: target.schema_name.clone(),
            table_name: target.table_name.clone(),
            column_name: non_empty(&target.column_name),
            segment_column: non_empty(&target.segment_column),
            accepted_values: target.accepted_values.clone(),
            pattern: non_empty(&target.pattern),
            reference_schema_name: has_reference
                .then(|| target.reference_schema_name.clone().unwrap_or_default()),
            reference_table_name: non_empty(&target.reference_table_name),
            reference_column_name: non_empty(&target.reference_column_name),
            custom_sql: if is_query_check_type(&target.check_type) {
                non_empty(&target.custom_sql)
            } else {
                None
            },
            sample_percent: target.sample_percent.filter(|p| *p != 0.0),
        });
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_table_key_and_settings_default_match_expected_values() {
        assert_eq!(
            split_table_key("public.orders"),
            ("public".to_string(), "orders".to_string())
        );
        assert_eq!(
            split_table_key("a.b.c"),
            ("a".to_string(), "b.c".to_string())
        );
        assert_eq!(
            split_table_key("orders"),
            (String::new(), "orders".to_string())
        );
        assert_eq!(
            split_table_key(".leading"),
            (String::new(), ".leading".to_string())
        );
        let defaults = DataObservabilitySettings::default();
        assert_eq!(defaults.max_gigabytes_scanned_per_check, 10);
        assert!(defaults.wait_when_database_is_busy);
        assert!(!defaults.keep_failing_rows);
    }
}
