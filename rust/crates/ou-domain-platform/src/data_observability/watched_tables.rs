//! The tables a project may add, and what it pays for them (Node's
//! `Server/Utils/DataObservability/WatchedTableLimit.ts`, the count of
//! `Server/Types/Billing/MeteredPlan/WatchedTableMeteredPlan.ts` and the watched tables' rates of
//! `Types/Billing/PayAsYouGoPricing.ts`, at `9d77202ce4e`).
//!
//! Every table of a database being watched is on the bill, whatever else is decided, so what a
//! price would cost can be read before there is one: a view is free, and so are the tables of a
//! database someone stopped watching. Once watched tables are charged - billing is on and the
//! install named their price (`WATCHED_TABLE_STRIPE_PRICE_ID`) - a project with no way to pay
//! keeps its free ones and adds no more. As with active monitors, nothing already watched is
//! turned off: a project past its free tables keeps them, and a new table is left out, and said
//! so on its database, until there is room or a way to pay.

use super::table_health_ingest::WatchedTableRoom;
use async_trait::async_trait;
use ou_config::{parse_number_env_var, ConfigWarning, EnvSource};
use ou_telemetry::IngestionKeyError;
use serde_json::{json, Number, Value};
use sqlx::{PgExecutor, PgPool};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The rates of Data Observability's watched tables (`WatchedTablePricing`), as the install sets
/// them (`billing.watchedTables` in the Helm chart).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WatchedTablePricing {
    /// Tables every project watches free (`WATCHED_TABLES_INCLUDED_PER_PROJECT`).
    pub included_tables: f64,
    /// What each further table costs a month, in USD (`WATCHED_TABLE_PRICE_IN_USD`).
    pub price_per_table_in_usd: f64,
    /// Past this many tables, each further table costs the volume price
    /// (`WATCHED_TABLE_VOLUME_THRESHOLD`).
    pub volume_threshold_in_tables: f64,
    /// What each table past the threshold costs a month (`WATCHED_TABLE_VOLUME_PRICE_IN_USD`).
    pub volume_price_per_table_in_usd: f64,
}

impl Default for WatchedTablePricing {
    /// `DEFAULT_WATCHED_TABLE_PRICING`.
    fn default() -> Self {
        Self {
            included_tables: 100.0,
            price_per_table_in_usd: 1.0,
            volume_threshold_in_tables: 1000.0,
            volume_price_per_table_in_usd: 0.25,
        }
    }
}

impl WatchedTablePricing {
    /// `WatchedTablePricingConfig`: each rate a number from 0, else its default, with Node's
    /// warning (`readAmount`).
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let defaults = Self::default();
        let mut amount =
            |name: &str, default: f64| parse_number_env_var(env, name, default, 0.0, warnings);
        Self {
            included_tables: amount(
                "WATCHED_TABLES_INCLUDED_PER_PROJECT",
                defaults.included_tables,
            ),
            price_per_table_in_usd: amount(
                "WATCHED_TABLE_PRICE_IN_USD",
                defaults.price_per_table_in_usd,
            ),
            volume_threshold_in_tables: amount(
                "WATCHED_TABLE_VOLUME_THRESHOLD",
                defaults.volume_threshold_in_tables,
            ),
            volume_price_per_table_in_usd: amount(
                "WATCHED_TABLE_VOLUME_PRICE_IN_USD",
                defaults.volume_price_per_table_in_usd,
            ),
        }
    }

    /// The rates as the API sends them (`WatchedTablePricing`).
    pub fn to_json(&self) -> Value {
        json!({
            "includedTables": number(self.included_tables),
            "pricePerTableInUSD": number(self.price_per_table_in_usd),
            "volumeThresholdInTables": number(self.volume_threshold_in_tables),
            "volumePricePerTableInUSD": number(self.volume_price_per_table_in_usd),
        })
    }
}

/// A number as JavaScript writes it: a whole one without a fraction.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// `getWatchedTablesCostInUSD`: what a project watching `table_count` tables pays for a month.
pub fn watched_tables_cost_in_usd(table_count: f64, pricing: &WatchedTablePricing) -> f64 {
    let billed_tables = (table_count - pricing.included_tables).max(0.0);
    let tables_at_volume_price = (table_count
        - pricing
            .volume_threshold_in_tables
            .max(pricing.included_tables))
    .max(0.0);
    (billed_tables - tables_at_volume_price) * pricing.price_per_table_in_usd
        + tables_at_volume_price * pricing.volume_price_per_table_in_usd
}

/// `getWatchedTablesCostInCents`: the same month in cents, which is what reaches the payment
/// provider - its price is one cent a unit, so the rates stay the only copy of what a table
/// costs. `Math.round`: half up.
pub fn watched_tables_cost_in_cents(table_count: f64, pricing: &WatchedTablePricing) -> i64 {
    (watched_tables_cost_in_usd(table_count, pricing) * 100.0 + 0.5).floor() as i64
}

/// `WATCHED_TABLES_STATEMENT`: the project's watched tables - its tables, not its views, that
/// were not dropped, in its databases being watched (table health on, not archived).
pub const WATCHED_TABLES_STATEMENT: &str = r#"SELECT COUNT(*)::bigint AS "count"
  FROM "DataAsset" asset
  JOIN "DataStore" store ON store."_id" = asset."dataStoreId"
 WHERE asset."projectId" = $1
   AND asset."isDropped" = false
   AND asset."assetKind" <> $2
   AND asset."deletedAt" IS NULL
   AND store."projectId" = $1
   AND store."isTableHealthEnabled" = true
   AND store."isArchived" = false
   AND store."deletedAt" IS NULL"#;

/// `PROJECTS_TO_COUNT_STATEMENT`: the projects the daily count visits - each with a watched
/// table now, and each whose last report had some, so that it reports it has none once. Read
/// from the watched tables themselves, so the stores Data Security keeps for every service's
/// telemetry - most rows of `DataStore`, with no tables - are never read (#12370).
pub const PROJECTS_TO_COUNT_STATEMENT: &str = r#"SELECT asset."projectId" AS "projectId"
  FROM "DataAsset" asset
  JOIN "DataStore" store ON store."_id" = asset."dataStoreId"
  JOIN "Project" project ON project."_id" = asset."projectId"
 WHERE asset."isDropped" = false
   AND asset."assetKind" <> $1
   AND asset."deletedAt" IS NULL
   AND store."isTableHealthEnabled" = true
   AND store."isArchived" = false
   AND store."deletedAt" IS NULL
   AND project."deletedAt" IS NULL
UNION
SELECT project."_id" AS "projectId"
  FROM "Project" project
 WHERE project."currentWatchedTablesCount" > 0
   AND project."deletedAt" IS NULL"#;

/// Forgets when OneUptime last read each table of `stores`, and when each is late: a database that
/// is not watched is not read, so nobody knows when its tables change. They are judged again once
/// the database is watched and has read them.
pub(crate) async fn stop_judging_tables(
    executor: impl PgExecutor<'_>,
    stores: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "DataAsset" SET "lastCollectedAt" = NULL, "lateAt" = NULL
           WHERE "dataStoreId" = ANY($1)
             AND ("lastCollectedAt" IS NOT NULL OR "lateAt" IS NOT NULL)"#,
    )
    .bind(stores)
    .execute(executor)
    .await?;
    Ok(())
}

/// Does the same for every database that is not watched now, and counts the tables. An earlier
/// build of this server and the Node release went on judging them.
pub async fn stop_judging_tables_nobody_reads(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let forgotten = sqlx::query(
        r#"UPDATE "DataAsset" asset SET "lastCollectedAt" = NULL, "lateAt" = NULL
           FROM "DataStore" store
           WHERE store."_id" = asset."dataStoreId"
             AND (asset."lastCollectedAt" IS NOT NULL OR asset."lateAt" IS NOT NULL)
             AND (store."isTableHealthEnabled" = false OR store."isArchived" = true)"#,
    )
    .execute(pool)
    .await?;
    Ok(forgotten.rows_affected())
}

/// `DataAssetKind.View`: free.
const VIEW: &str = "View";

/// `WatchedTableMeteredPlan.countWatchedTables`: the project's watched tables, in one statement.
pub async fn count_watched_tables(pool: &PgPool, project_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(WATCHED_TABLES_STATEMENT)
        .bind(project_id)
        .bind(VIEW)
        .fetch_one(pool)
        .await
}

/// `WatchedTableMeteredPlan.getProjectIdsToCount`: the projects the daily count visits.
pub async fn project_ids_to_count(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(PROJECTS_TO_COUNT_STATEMENT)
        .bind(VIEW)
        .fetch_all(pool)
        .await
}

/// Whether a project may be charged for what it uses (`PayAsYouGoBillingService
/// .canUsePayAsYouGo`): a paid plan, a reseller's or a marketplace's agreement, or a payment
/// method on file.
#[async_trait]
pub trait PaysAsItGoes: Send + Sync + fmt::Debug {
    /// Whether `project_id` may be charged now; an error when that could not be read.
    async fn can_use_pay_as_you_go(&self, project_id: Uuid) -> Result<bool, String>;

    /// The same for somebody who waits for the answer: a no is never an earlier one, so that a
    /// payment method added a moment ago counts.
    async fn can_use_pay_as_you_go_now(&self, project_id: Uuid) -> Result<bool, String> {
        self.can_use_pay_as_you_go(project_id).await
    }
}

#[async_trait]
impl PaysAsItGoes for ou_telemetry::PgBillingProjectAdmission {
    async fn can_use_pay_as_you_go(&self, project_id: Uuid) -> Result<bool, String> {
        ou_telemetry::PgBillingProjectAdmission::can_use_pay_as_you_go(
            self,
            &project_id.to_string(),
        )
        .await
        .map_err(|error| error.to_string())
    }

    async fn can_use_pay_as_you_go_now(&self, project_id: Uuid) -> Result<bool, String> {
        match self.require_live(&project_id.to_string()).await {
            Ok(()) => Ok(true),
            Err(IngestionKeyError::PaymentRequired(_)) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// What the install charges for watched tables, and how a project's way to pay is read: what
/// [`WatchedTableLimit`] decides by, for a request or a job.
#[derive(Debug, Clone, Default)]
pub struct WatchedTableBilling {
    /// Whether billing is on (`IsBillingEnabled`).
    pub billing_enabled: bool,
    /// Whether the install named the watched tables' price (`WatchedTableMeteredPlan
    /// .hasPriceId`).
    pub has_price: bool,
    /// The rates.
    pub pricing: WatchedTablePricing,
    /// How a project's way to pay is read; none where billing is off.
    pub pays_as_it_goes: Option<Arc<dyn PaysAsItGoes>>,
}

impl WatchedTableBilling {
    /// `WatchedTableLimit.isCharging`: billing is on and the install named a price.
    pub fn is_charging(&self) -> bool {
        self.billing_enabled && self.has_price
    }
}

/// The tables a project may add, and what it pays for them (`WatchedTableLimit`).
#[derive(Debug, Clone, Copy)]
pub struct WatchedTableLimit<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// What the install charges.
    pub billing: &'a WatchedTableBilling,
}

impl WatchedTableLimit<'_> {
    /// `getRoomForNewTables`: how many more tables the project may add - `None` for as many as
    /// it likes: tables are not charged, or the project has a way to pay. A hiccup reading the
    /// payment setup never costs anyone a table.
    pub async fn room_for_new_tables(&self, project_id: Uuid) -> Option<u64> {
        if !self.billing.is_charging() {
            return None;
        }
        let Some(pays) = &self.billing.pays_as_it_goes else {
            return None;
        };
        match pays.can_use_pay_as_you_go(project_id).await {
            Ok(true) => return None,
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not read what project {project_id} may add: {error}"
                );
                return None;
            }
        }
        match count_watched_tables(self.pool, project_id).await {
            Ok(count) => {
                let room = (self.billing.pricing.included_tables - count as f64).max(0.0);
                Some(room.floor() as u64)
            }
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not read what project {project_id} may add: {error}"
                );
                None
            }
        }
    }

    /// `WatchedTableLimit.read`: what the project's watched tables cost, for the Dashboard
    /// (`DataObservabilityWatchedTables`).
    pub async fn read(&self, project_id: Uuid) -> Result<Value, sqlx::Error> {
        let table_count = count_watched_tables(self.pool, project_id).await?;
        let room = self.room_for_new_tables(project_id).await;
        Ok(json!({
            "isBilled": self.billing.billing_enabled,
            "isCharging": self.billing.is_charging(),
            "tableCount": table_count,
            "monthlyCostInUSD": number(watched_tables_cost_in_usd(
                table_count as f64,
                &self.billing.pricing,
            )),
            "pricing": self.billing.pricing.to_json(),
            "canAddTables": room.is_none_or(|room| room > 0),
        }))
    }
}

/// The limit, as a collection asks it (`WatchedTableRoom`), on a pool of its own.
#[derive(Debug, Clone)]
pub struct WatchedTableRoomOf {
    /// The database.
    pub pool: PgPool,
    /// What the install charges.
    pub billing: WatchedTableBilling,
}

#[async_trait]
impl WatchedTableRoom for WatchedTableRoomOf {
    async fn room_for_new_tables(&self, project_id: Uuid) -> Option<u64> {
        WatchedTableLimit {
            pool: &self.pool,
            billing: &self.billing,
        }
        .room_for_new_tables(project_id)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_month_costs_the_tables_past_the_free_ones_and_less_past_the_volume_threshold() {
        let pricing = WatchedTablePricing::default();
        assert_eq!(watched_tables_cost_in_usd(0.0, &pricing), 0.0);
        assert_eq!(watched_tables_cost_in_usd(100.0, &pricing), 0.0);
        assert_eq!(watched_tables_cost_in_usd(150.0, &pricing), 50.0);
        assert_eq!(watched_tables_cost_in_usd(1000.0, &pricing), 900.0);
        assert_eq!(watched_tables_cost_in_usd(1200.0, &pricing), 950.0);
        assert_eq!(watched_tables_cost_in_cents(1200.0, &pricing), 95_000);
        // A threshold below the free tables starts the volume price at the free ones.
        let low = WatchedTablePricing {
            volume_threshold_in_tables: 10.0,
            ..pricing
        };
        assert_eq!(watched_tables_cost_in_usd(104.0, &low), 1.0);
        let cents = WatchedTablePricing {
            included_tables: 0.0,
            price_per_table_in_usd: 0.125,
            ..pricing
        };
        assert_eq!(watched_tables_cost_in_cents(1.0, &cents), 13);
    }

    #[test]
    fn the_rates_are_read_as_numbers_from_zero_and_sent_as_the_dashboard_reads_them() {
        let env = EnvSource::from_pairs([
            ("WATCHED_TABLES_INCLUDED_PER_PROJECT", "250"),
            ("WATCHED_TABLE_PRICE_IN_USD", " 0.5 "),
            ("WATCHED_TABLE_VOLUME_THRESHOLD", "-3"),
            ("WATCHED_TABLE_VOLUME_PRICE_IN_USD", "cheap"),
        ]);
        let mut warnings = Vec::new();
        let pricing = WatchedTablePricing::from_env(&env, &mut warnings);
        assert_eq!(
            pricing,
            WatchedTablePricing {
                included_tables: 250.0,
                price_per_table_in_usd: 0.5,
                volume_threshold_in_tables: 1000.0,
                volume_price_per_table_in_usd: 0.25,
            }
        );
        assert_eq!(warnings.len(), 2);
        assert_eq!(
            WatchedTablePricing::default().to_json(),
            json!({
                "includedTables": 100,
                "pricePerTableInUSD": 1,
                "volumeThresholdInTables": 1000,
                "volumePricePerTableInUSD": 0.25,
            })
        );
    }

    #[test]
    fn tables_are_charged_only_with_billing_on_and_a_price_named() {
        let billing = |billing_enabled: bool, has_price: bool| WatchedTableBilling {
            billing_enabled,
            has_price,
            ..WatchedTableBilling::default()
        };
        assert!(billing(true, true).is_charging());
        assert!(!billing(true, false).is_charging());
        assert!(!billing(false, true).is_charging());
    }
}
