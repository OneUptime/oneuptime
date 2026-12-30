//! How a table looks on staging, before a change is merged (Node's
//! `Server/Utils/DataObservability/StagingTableComparison.ts` at `9d77202ce4e`).
//!
//! When a pull request changes a watched table, its copy on staging is where the change can be
//! seen first, if it has already been deployed there. This says how the copy differs from
//! production: its rows, its columns, and what the table's checks read there, run now against
//! the copy with the same statements they run in production.
//!
//! A copy is a table of the same name in a store marked as staging. A store only a probe can
//! reach cannot be read from here: its catalog is compared from its last collection, and its
//! checks are left out and said to be. A check written as a query reads whatever tables its query
//! names, which need not be this one, so it runs too: it is the person's own read, and it is read
//! only, as anywhere. Every part is extra to the review: one that fails leaves only itself out.

use std::sync::Arc;

use ou_ai::production_review::report::{
    ProductionReviewDataStagingCheckJson, ProductionReviewDataStagingJson,
};
use ou_crypto::read_stored_value;
use ou_db_pg::data_check_health::DBT_TEST_CHECK_TYPE;
use ou_db_pg::data_store_kinds::collector_engine_of_kind;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::asset_facts::{
    diff_data_asset_columns, read_data_asset_columns, ColumnChange, ColumnChangeKind,
};
use super::check_planner::PlannedDataCheck;
use super::check_rules::is_query_check_type;
use super::check_sql::{build_data_check_statement, DataCheckTarget};
use super::collection::{database_connection_approval, DatabaseHostGuard};
use super::js::decimal_column_value;
use super::table_health::read_check_values;
use crate::data_security::kinds::environment;
use crate::production_review::data_impact::WatchedTable;

/// The checks a comparison runs on the copy.
const MAX_CHECKS_COMPARED: i64 = 10;
/// The column differences it names.
const MAX_COLUMN_DIFFERENCES: usize = 10;

/// `describeColumnDifference`: how a column differs on staging, in words.
pub fn describe_column_difference(change: &ColumnChange) -> String {
    match change.kind {
        ColumnChangeKind::Added => format!("{} is only on staging", change.column),
        ColumnChangeKind::Removed => format!("{} is only in production", change.column),
        ColumnChangeKind::Renamed => format!(
            "{} is {} on staging",
            change.previous_name.as_deref().unwrap_or_default(),
            change.column
        ),
        ColumnChangeKind::TypeChanged => format!(
            "{} is {} on staging, {} in production",
            change.column,
            change.data_type.as_deref().unwrap_or_default(),
            change.previous_data_type.as_deref().unwrap_or_default()
        ),
        ColumnChangeKind::NullabilityChanged => {
            format!(
                "{} allows empty values differently on staging",
                change.column
            )
        }
    }
}

/// `compareColumns`.
pub fn compare_columns(production: Option<&Value>, staging: Option<&Value>) -> Vec<String> {
    diff_data_asset_columns(
        &read_data_asset_columns(production),
        &read_data_asset_columns(staging),
    )
    .iter()
    .take(MAX_COLUMN_DIFFERENCES)
    .map(describe_column_difference)
    .collect()
}

/// A store a copy may be in.
#[derive(Debug, Clone)]
struct StagingStore {
    id: Uuid,
    name: String,
    kind: String,
    connection_string: Option<String>,
    is_probe_only: bool,
}

/// Compares a watched table with its copy on staging.
#[derive(Clone)]
pub struct StagingTableComparison {
    pool: PgPool,
    guard: Arc<dyn DatabaseHostGuard>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl std::fmt::Debug for StagingTableComparison {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingTableComparison")
            .finish_non_exhaustive()
    }
}

impl StagingTableComparison {
    pub fn new(
        pool: PgPool,
        guard: Arc<dyn DatabaseHostGuard>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            pool,
            guard,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret,
        }
    }

    /// `compare`: how the table's copy on staging differs, or none - no copy, or it could not be
    /// read.
    pub async fn compare(
        &self,
        project_id: Uuid,
        asset: &WatchedTable,
    ) -> Option<ProductionReviewDataStagingJson> {
        match self.read(project_id, asset).await {
            Ok(staging) => staging,
            Err(error) => {
                tracing::debug!(
                    "Production review: the staging copy of a table could not be compared: {error}"
                );
                None
            }
        }
    }

    async fn read(
        &self,
        project_id: Uuid,
        asset: &WatchedTable,
    ) -> Result<Option<ProductionReviewDataStagingJson>, String> {
        if asset.asset_key.is_empty() {
            return Ok(None);
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "kind", "connectionString", "scanProbeId" FROM "DataStore"
               WHERE "projectId" = $1 AND "isArchived" = false AND "environment" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(environment::STAGING)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let stores: Vec<StagingStore> = rows
            .iter()
            .filter_map(|row| {
                Some(StagingStore {
                    id: row.try_get("_id").ok()?,
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    kind: row
                        .try_get::<Option<String>, _>("kind")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    connection_string: row
                        .try_get::<Option<String>, _>("connectionString")
                        .ok()
                        .flatten()
                        .filter(|stored| !stored.trim().is_empty()),
                    is_probe_only: row
                        .try_get::<Option<Uuid>, _>("scanProbeId")
                        .ok()
                        .flatten()
                        .is_some(),
                })
            })
            .collect();
        if stores.is_empty() {
            return Ok(None);
        }
        let store_ids: Vec<Uuid> = stores.iter().map(|store| store.id).collect();
        let copy = sqlx::query(
            r#"SELECT "_id", "dataStoreId", "rowCount", "columns" FROM "DataAsset"
               WHERE "projectId" = $1 AND "assetKey" = $2 AND "isDropped" = false
                 AND "dataStoreId" = ANY($3) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&asset.asset_key)
        .bind(&store_ids)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let Some(copy) = copy else {
            return Ok(None);
        };
        let Some(store) = copy
            .try_get::<Option<Uuid>, _>("dataStoreId")
            .ok()
            .flatten()
            .and_then(|id| stores.iter().find(|store| store.id == id))
        else {
            return Ok(None);
        };
        let production = sqlx::query(
            r#"SELECT "rowCount", "columns" FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(asset.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let rows_of = |row: &sqlx::postgres::PgRow| -> Option<f64> {
            row.try_get::<Option<i64>, _>("rowCount")
                .ok()
                .flatten()
                .map(|count| count as f64)
        };
        let columns_of =
            |row: &sqlx::postgres::PgRow| row.try_get::<Option<Value>, _>("columns").ok().flatten();
        let connection_string = store
            .connection_string
            .as_deref()
            .and_then(|stored| {
                read_stored_value(
                    stored,
                    &self.encryption_secret,
                    self.previous_encryption_secret.as_deref(),
                )
            })
            .filter(|s| !s.trim().is_empty());
        let can_run_checks = connection_string.is_some() && !store.is_probe_only;
        let checks = match connection_string.as_deref().filter(|_| can_run_checks) {
            Some(connection_string) => {
                self.run_checks(project_id, asset, store, connection_string)
                    .await?
            }
            None => Vec::new(),
        };
        Ok(Some(ProductionReviewDataStagingJson {
            store_name: store.name.clone(),
            production_rows: production.as_ref().and_then(rows_of),
            staging_rows: rows_of(&copy),
            column_differences: compare_columns(
                production.as_ref().and_then(columns_of).as_ref(),
                columns_of(&copy).as_ref(),
            ),
            are_checks_run: can_run_checks,
            checks,
        }))
    }

    /// `runChecks`: the table's checks, run on its copy with the statements they run in
    /// production - each one's production value beside what it reads on staging.
    async fn run_checks(
        &self,
        project_id: Uuid,
        asset: &WatchedTable,
        store: &StagingStore,
        connection_string: &str,
    ) -> Result<Vec<ProductionReviewDataStagingCheckJson>, String> {
        let Some(engine) = collector_engine_of_kind(Some(&store.kind)) else {
            return Ok(Vec::new());
        };
        // dbt runs its own tests, and a check of a reconciliation reads its own two sides.
        let checks = sqlx::query(
            r#"SELECT "_id", "name", "checkType", "columnName", "acceptedValues", "pattern",
                      "referenceTableKey", "referenceColumnName", "customSql",
                      "lastValue"::text AS "lastValue"
               FROM "DataCheck"
               WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "isEnabled" = true
                 AND "checkType" <> $3 AND "dataReconciliationId" IS NULL AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(asset.id)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(MAX_CHECKS_COMPARED)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        if checks.is_empty() {
            return Ok(Vec::new());
        }
        // The session dials the addresses the guard approved, never the host names again.
        let approved =
            database_connection_approval(self.guard.as_ref(), engine, connection_string).await?;
        let mut planned: Vec<PlannedDataCheck> = Vec::new();
        let mut answers: Vec<(String, ProductionReviewDataStagingCheckJson)> = Vec::new();
        for check in &checks {
            let Ok(id) = check.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let text = |column: &str| check.try_get::<Option<String>, _>(column).ok().flatten();
            let mut answer = ProductionReviewDataStagingCheckJson {
                name: text("name").unwrap_or_default(),
                // A decimal column, read as its text.
                production: text("lastValue").and_then(|value| decimal_column_value(&value)),
                staging: None,
                error: None,
            };
            let check_type = text("checkType").unwrap_or_default();
            let reference = text("referenceTableKey").unwrap_or_default();
            let (reference_schema, reference_table) = match reference.find('.') {
                Some(dot) if dot > 0 => (
                    reference[..dot].to_string(),
                    reference[dot + 1..].to_string(),
                ),
                _ => (String::new(), reference.clone()),
            };
            let accepted_values = match check
                .try_get::<Option<Value>, _>("acceptedValues")
                .ok()
                .flatten()
            {
                Some(Value::Array(values)) => Some(
                    values
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_string))
                        .collect(),
                ),
                _ => None,
            };
            // Segments are left out: the comparison is of one number per check.
            let target = DataCheckTarget {
                check_type: check_type.clone(),
                schema_name: asset.schema_name.clone(),
                table_name: asset.name.clone(),
                column_name: text("columnName"),
                segment_column: None,
                accepted_values,
                pattern: text("pattern"),
                reference_schema_name: Some(reference_schema),
                reference_table_name: (!reference.is_empty()).then_some(reference_table),
                reference_column_name: text("referenceColumnName"),
                custom_sql: if is_query_check_type(&check_type) {
                    text("customSql")
                } else {
                    None
                },
                sample_percent: None,
            };
            match build_data_check_statement(engine, &target) {
                Ok(statement) => planned.push(PlannedDataCheck {
                    check_id: id.to_string(),
                    check_type,
                    is_segmented: false,
                    sql: statement.sql,
                    params: statement.params,
                    max_bytes_scanned: None,
                    sample: None,
                }),
                Err(error) => {
                    answer.error = Some(if error.is_empty() {
                        "It could not be built.".to_string()
                    } else {
                        error
                    });
                }
            }
            answers.push((id.to_string(), answer));
        }
        for result in read_check_values(engine, connection_string, &approved, &planned).await? {
            if let Some((_, answer)) = answers.iter_mut().find(|(id, _)| *id == result.check_id) {
                answer.staging = result.values.first().map(|value| value.value);
                if result.error.is_some() {
                    answer.error = result.error;
                }
            }
        }
        Ok(answers.into_iter().map(|(_, answer)| answer).collect())
    }
}
