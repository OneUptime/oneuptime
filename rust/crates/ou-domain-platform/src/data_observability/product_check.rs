//! `DataObservability:CheckDataProducts` (Node's `DataProductCheck`), every
//! five minutes: every data product against its SLA.
//!
//! Each product's tables are read as the last collection left them (their
//! `lastChangedAt`) and checked against the product's SLA
//! ([`product_freshness`](crate::data_observability::product_freshness)):
//! which are late, and what the product's data is as of. The product writes
//! `oneuptime.data.product.late_tables` and `oneuptime.data.product.data_age`
//! (its monitor reads the first, so it is Degraded while a table is late),
//! and its row keeps the status for its page and its badge, written only when
//! something changed, or an hour after it was last checked.
//!
//! The products are read 200 at a time, oldest first, up to 20,000 a run. A
//! product that cannot be checked is logged and skipped; the metric rows are
//! written a project at a time once every product was checked, and a write
//! that fails fails the run, as Node's does.

use crate::data_observability::js::{is_falsy, js_string, opt_to_ms};
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricDefinition, MetricRowsWriter, MetricValue,
    RowsByProject, METRIC_ROWS_PER_INSERT,
};
use crate::data_observability::product_freshness::{
    data_product_freshness, read_data_product_sla, DataProductFreshness, DataProductStatus,
    DataProductTable,
};
use crate::data_observability::CheckError;
use chrono::{DateTime, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{write_found, FoundRow};
use ou_runtime::job_failures::one_failed;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// The job this runs.
pub const CHECK_DATA_PRODUCTS: &str = "DataObservability:CheckDataProducts";

/// The products read at a time (`PRODUCTS_PER_PAGE`).
pub const PRODUCTS_PER_PAGE: i64 = 200;

/// The most products checked in one run (`MAX_PRODUCTS_PER_RUN`).
pub const MAX_PRODUCTS_PER_RUN: i64 = 20_000;

/// How often a product's row is written when nothing changed but the time it
/// was checked: an hour (`CHECKED_AT_PRECISION_IN_MS`).
pub const CHECKED_AT_PRECISION_IN_MS: i64 = 60 * 60 * 1000;

/// How many of a product's tables are late (`DataProductMetricName.LateTables`).
pub const LATE_TABLES_METRIC: &str = "oneuptime.data.product.late_tables";

/// How old a product's data is, in seconds (`DataProductMetricName.DataAge`).
pub const DATA_AGE_METRIC: &str = "oneuptime.data.product.data_age";

/// The attribute naming the product (`DataProductAttribute.ProductId`).
pub const PRODUCT_ID_ATTRIBUTE: &str = "oneuptime.data.product.id";

/// The attribute with the product's name (`DataProductAttribute.ProductName`).
pub const PRODUCT_NAME_ATTRIBUTE: &str = "oneuptime.data.product.name";

/// The record kind of a product's rows (`ServiceType.DataProduct`).
pub const DATA_PRODUCT_ENTITY_TYPE: &str = "DataProduct";

/// The metrics a product writes (`DATA_PRODUCT_METRICS`).
pub const DATA_PRODUCT_METRICS: [MetricDefinition; 2] = [
    MetricDefinition {
        name: LATE_TABLES_METRIC,
        description:
            "How many of a data product's tables are late by its SLA: 0 while it is on time.",
        unit: "",
    },
    MetricDefinition {
        name: DATA_AGE_METRIC,
        description: "How old a data product's data is, in seconds: since the oldest last change among its tables.",
        unit: "s",
    },
];

/// A product as the check reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct DataProductRow {
    /// The product.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// The time of day its data lands by (`freshByTimeOfDay`).
    pub fresh_by_time_of_day: Option<String>,
    /// How old its data may be (`maxDataAgeInMinutes`).
    pub max_data_age_in_minutes: Option<i64>,
    /// Its status, as last written.
    pub status: Option<String>,
    /// How many of its tables were late, as last written.
    pub late_table_count: Option<i64>,
    /// Which of its tables were late, as last written (`jsonb`).
    pub late_data_asset_ids: Option<Value>,
    /// What its data was as of, as last written.
    pub data_as_of: Option<DateTime<Utc>>,
    /// When it was last checked.
    pub status_checked_at: Option<DateTime<Utc>>,
    /// Its tables.
    pub tables: Vec<DataProductTable>,
}

/// What a product's row is written with (`planDataProductUpdate`'s answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataProductUpdate {
    /// Its status.
    pub status: DataProductStatus,
    /// How many of its tables are late.
    pub late_table_count: i64,
    /// Which of its tables are late.
    pub late_data_asset_ids: Vec<String>,
    /// What its data is as of.
    pub data_as_of: Option<DateTime<Utc>>,
    /// When it was checked: now.
    pub status_checked_at: DateTime<Utc>,
    /// When its status changed: now, when it did.
    pub status_changed_at: Option<DateTime<Utc>>,
}

/// The ids a product's row keeps as late, as Node reads them
/// (`sameIds`: `(a || []).map(String)`): anything else but a list fails the
/// product's check with the error that `.map` of it throws.
fn kept_late_ids(kept: Option<&Value>) -> Result<Vec<String>, CheckError> {
    match kept {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => Ok(items.iter().map(js_string).collect()),
        Some(value) if is_falsy(value) => Ok(Vec::new()),
        Some(_) => Err(CheckError(
            "TypeError: (a || []).map is not a function".to_string(),
        )),
    }
}

/// What a product's row must be written with, or none when it is as it was
/// and was checked within the hour (`planDataProductUpdate`).
pub fn plan_data_product_update(
    product: &DataProductRow,
    freshness: &DataProductFreshness,
    now: DateTime<Utc>,
) -> Result<Option<DataProductUpdate>, CheckError> {
    let status_changed = product.status.as_deref() != Some(freshness.status.as_str());
    let late_count = freshness.late_data_asset_ids.len() as i64;
    let changed = status_changed
        || product.late_table_count != Some(late_count)
        || kept_late_ids(product.late_data_asset_ids.as_ref())? != freshness.late_data_asset_ids
        || product.data_as_of.map(|at| at.timestamp_millis())
            != freshness.data_as_of.map(|at| at.timestamp_millis());
    let checked_long_ago = product.status_checked_at.is_none_or(|checked_at| {
        now.timestamp_millis() - checked_at.timestamp_millis() >= CHECKED_AT_PRECISION_IN_MS
    });
    if !changed && !checked_long_ago {
        return Ok(None);
    }
    Ok(Some(DataProductUpdate {
        status: freshness.status,
        late_table_count: late_count,
        late_data_asset_ids: freshness.late_data_asset_ids.clone(),
        data_as_of: freshness.data_as_of,
        status_checked_at: now,
        status_changed_at: status_changed.then_some(now),
    }))
}

/// A product's metric row (`buildDataProductMetricRow`).
pub fn data_product_metric_row(
    product: &DataProductRow,
    metric_name: &str,
    value: f64,
    at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    build_metric_row(&MetricValue {
        project_id: product.project_id,
        entity_id: product.id,
        entity_type: DATA_PRODUCT_ENTITY_TYPE,
        metric_name,
        attributes: BTreeMap::from([
            (PRODUCT_ID_ATTRIBUTE.to_string(), product.id.to_string()),
            (PRODUCT_NAME_ATTRIBUTE.to_string(), product.name.clone()),
        ]),
        value,
        at,
        retention_days,
    })
}

/// A product's row as the page reads it, its tables still to come.
fn read_product_row(row: &PgRow) -> Result<DataProductRow, sqlx::Error> {
    Ok(DataProductRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        name: row.try_get("name")?,
        fresh_by_time_of_day: row.try_get("freshByTimeOfDay")?,
        max_data_age_in_minutes: row
            .try_get::<Option<i32>, _>("maxDataAgeInMinutes")?
            .map(i64::from),
        status: row.try_get("status")?,
        late_table_count: row
            .try_get::<Option<i32>, _>("lateTableCount")?
            .map(i64::from),
        late_data_asset_ids: row.try_get("lateDataAssetIds")?,
        data_as_of: opt_to_ms(row.try_get("dataAsOf")?),
        status_checked_at: opt_to_ms(row.try_get("statusCheckedAt")?),
        tables: Vec::new(),
    })
}

/// The products after `skip`, [`PRODUCTS_PER_PAGE`] of them, oldest first,
/// each with its tables that are not deleted, as Node's read joins them. A
/// product's tables come in the order of their ids: Node's join asks for no
/// order.
pub async fn find_products_page(
    pool: &PgPool,
    skip: i64,
) -> Result<Vec<DataProductRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "freshByTimeOfDay", "maxDataAgeInMinutes", "status",
                  "lateTableCount", "lateDataAssetIds", "dataAsOf", "statusCheckedAt"
           FROM "DataProduct"
           WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1 OFFSET $2"#,
    )
    .bind(PRODUCTS_PER_PAGE)
    .bind(skip)
    .fetch_all(pool)
    .await?;
    let mut products = rows
        .iter()
        .map(read_product_row)
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    if products.is_empty() {
        return Ok(products);
    }
    let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    let tables = sqlx::query(
        r#"SELECT link."dataProductId", asset."_id", asset."lastChangedAt",
                  asset."lastCollectedAt" IS NOT NULL AS "isWatched"
           FROM "DataProductDataAsset" link
           JOIN "DataAsset" asset ON asset."_id" = link."dataAssetId" AND asset."deletedAt" IS NULL
           WHERE link."dataProductId" = ANY($1)
           ORDER BY link."dataProductId", asset."_id""#,
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut by_product: HashMap<Uuid, Vec<DataProductTable>> = HashMap::new();
    for row in &tables {
        let product_id: Uuid = row.try_get("dataProductId")?;
        let asset_id: Uuid = row.try_get("_id")?;
        by_product
            .entry(product_id)
            .or_default()
            .push(DataProductTable {
                data_asset_id: asset_id.to_string(),
                last_changed_at: opt_to_ms(row.try_get("lastChangedAt")?),
                is_watched: row.try_get("isWatched")?,
            });
    }
    for product in &mut products {
        product.tables = by_product.remove(&product.id).unwrap_or_default();
    }
    Ok(products)
}

/// Writes a product's row as `update` says, without its hooks
/// (`updateColumnsByIdWithoutHooks`): `updatedAt` refreshed, no version bump,
/// `statusChangedAt` only when the status changed. The workflows that wait for what that changes
/// are told: how old its data is and when it was checked, only those that watch it.
async fn write_product_update(
    pool: &PgPool,
    product: &DataProductRow,
    update: &DataProductUpdate,
) -> Result<(), sqlx::Error> {
    let row = FoundRow {
        table_name: "DataProduct",
        id: product.id,
        project_id: product.project_id,
        news: &[
            "status",
            "statusChangedAt",
            "lateTableCount",
            "lateDataAssetIds",
        ],
        moves_with_every_pass: &["dataAsOf", "statusCheckedAt"],
    };
    let statement = sqlx::query(
        r#"UPDATE "DataProduct"
           SET "status" = $2, "lateTableCount" = $3, "lateDataAssetIds" = $4,
               "dataAsOf" = $5, "statusCheckedAt" = $6,
               "statusChangedAt" = CASE WHEN $7 THEN $6 ELSE "statusChangedAt" END,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1"#,
    )
    .bind(product.id)
    .bind(update.status.as_str())
    .bind(update.late_table_count as i32)
    .bind(Value::from(update.late_data_asset_ids.clone()))
    .bind(update.data_as_of)
    .bind(update.status_checked_at)
    .bind(update.status_changed_at.is_some());
    write_found(pool, row, statement).await?;
    Ok(())
}

/// One product: its row, when it changed, and the metric rows it writes
/// (`checkProduct`): its late tables always, and its data age once something
/// is known of it.
pub async fn check_product(
    pool: &PgPool,
    product: &DataProductRow,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Result<Vec<Value>, CheckError> {
    let sla = read_data_product_sla(
        product.fresh_by_time_of_day.as_deref(),
        product.max_data_age_in_minutes,
    );
    let freshness = data_product_freshness(&product.tables, now, &sla);
    if let Some(update) = plan_data_product_update(product, &freshness, now)? {
        write_product_update(pool, product, &update).await?;
    }
    // Unknown counts no table late: a product no table of which was seen
    // changing is never Degraded for it.
    let mut rows = vec![data_product_metric_row(
        product,
        LATE_TABLES_METRIC,
        freshness.late_data_asset_ids.len() as f64,
        now,
        retention_days,
    )];
    // A table seen changing makes the product On Time or Late, never Unknown.
    let data_as_of = freshness
        .data_as_of
        .filter(|_| freshness.status != DataProductStatus::Unknown);
    if let Some(data_as_of) = data_as_of {
        let age_ms = now.timestamp_millis() - data_as_of.timestamp_millis();
        rows.push(data_product_metric_row(
            product,
            DATA_AGE_METRIC,
            age_ms.div_euclid(1000).max(0) as f64,
            now,
            retention_days,
        ));
    }
    Ok(rows)
}

/// Every product against its SLA (`DataProductCheck.checkAll`): their rows,
/// then their metric rows, a project at a time. Returns how many products
/// were checked.
pub async fn check_all_products(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    let retention_days = retention.retention_days(pool, Utc::now()).await;
    let mut rows_by_project = RowsByProject::default();
    let mut checked = 0;
    let mut skip = 0;
    while skip < MAX_PRODUCTS_PER_RUN {
        let products = find_products_page(pool, skip).await?;
        for product in &products {
            match check_product(pool, product, now, retention_days).await {
                Ok(rows) => {
                    rows_by_project.add(product.project_id, rows);
                    checked += 1;
                }
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not check data product {}",
                        product.id
                    );
                    tracing::error!("{error}");
                    one_failed("data products", &error);
                }
            }
        }
        if (products.len() as i64) < PRODUCTS_PER_PAGE {
            break;
        }
        skip += PRODUCTS_PER_PAGE;
    }
    for (project_id, rows) in rows_by_project.into_projects() {
        write_metric_rows(
            writer,
            project_id,
            &rows,
            &DATA_PRODUCT_METRICS,
            METRIC_ROWS_PER_INSERT,
        )
        .await?;
    }
    Ok(checked)
}
