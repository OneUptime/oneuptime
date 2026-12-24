//! What keeps the monitor of a reconciliation or of a data product quiet (#18809). It names the
//! one it watches, whose tables may be in several databases, and one bad value in its window is
//! enough for it. So what was measured during a maintenance event is still there after its end.

use super::{read_in_progress_states, MaintainedResourceKeys};
use crate::telemetry_monitor::step_lookback_seconds;
use chrono::{Duration, Utc};
use ou_workers::monitor_resources::steps::steps_of;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Metric filter attribute of a reconciliation (`DataReconciliationAttribute.ReconciliationId`).
const RECONCILIATION_ID_ATTR: &str = "oneuptime.data.reconciliation.id";

/// Metric filter attribute of a data product (`DataProductAttribute.ProductId`).
const PRODUCT_ID_ATTR: &str = "oneuptime.data.product.id";

/// How late a check may run, in minutes: its window ends when it was due.
const LATE_BY_MINUTES: i64 = 5;

/// The reconciliations and data products that a monitor watches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ComparedData {
    reconciliations: Vec<Uuid>,
    products: Vec<Uuid>,
    /// How far the monitor looks back, in seconds.
    window_seconds: i64,
}

/// The databases whose maintenance keeps a monitor quiet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptQuiet {
    pub(super) data_store_ids: Vec<String>,
    /// Whether that maintenance is over, and what the monitor found was measured during it.
    pub(super) is_over: bool,
}

/// A reconciliation as its last comparison left it, or a data product as its last check did.
#[derive(Debug)]
struct Watched {
    /// Whether it is drifted, or late.
    is_bad: bool,
    /// The databases of its two tables, of the product's late ones, or of all of the product's
    /// when none is late. `None` for a table that is gone.
    data_stores: Vec<Option<Uuid>>,
    /// Whether each of these has to be under maintenance, and not one of them.
    needs_each: bool,
}

impl Watched {
    /// Those of its databases that keep it quiet.
    fn kept_quiet_by(&self, is_maintained: impl Fn(&Uuid) -> bool) -> Vec<Uuid> {
        let known = self.data_stores.iter().flatten().copied();
        let maintained: Vec<Uuid> = known.filter(is_maintained).collect();
        if self.needs_each && maintained.len() < self.data_stores.len() {
            return Vec::new();
        }
        maintained
    }
}

impl ComparedData {
    /// None for a monitor that watches anything else as well: that may be what is wrong.
    pub(super) fn of(monitor_type: &str, monitor_steps: &Value) -> Option<Self> {
        let mut found = Self::default();
        for step in steps_of(Some(monitor_steps)) {
            let queries = step.pointer("/metricMonitor/metricViewConfig/queryConfigs");
            for query in queries.and_then(Value::as_array).into_iter().flatten() {
                let attributes = query.pointer("/metricQueryData/filterData/attributes");
                let named = |attribute: &str| {
                    let id = attributes?.get(attribute)?.as_str()?;
                    Uuid::parse_str(id.trim()).ok()
                };
                if let Some(id) = named(RECONCILIATION_ID_ATTR) {
                    found.reconciliations.push(id);
                } else {
                    found.products.push(named(PRODUCT_ID_ATTR)?);
                }
            }
            if let Some(step) = step.as_object() {
                let window = step_lookback_seconds(monitor_type, step);
                found.window_seconds = found.window_seconds.max(window);
            }
        }
        for ids in [&mut found.reconciliations, &mut found.products] {
            ids.sort_unstable();
            ids.dedup();
        }
        (found.count() > 0).then_some(found)
    }

    fn count(&self) -> usize {
        self.reconciliations.len() + self.products.len()
    }

    /// What keeps the monitor quiet, when it does so for each of them. A reconciliation is quiet
    /// for either of its databases, as its two tables differ by whichever is worked on, and a data
    /// product when each table that is late is in one. One that is in step or on time again is
    /// also quiet for an event that was in progress within the monitor's window.
    pub(super) async fn kept_quiet(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        maintained: &MaintainedResourceKeys,
    ) -> Result<Option<KeptQuiet>, sqlx::Error> {
        let mut watched = read_reconciliations(pool, project_id, &self.reconciliations).await?;
        watched.extend(read_products(pool, project_id, &self.products).await?);
        if watched.len() < self.count() {
            return Ok(None);
        }

        let is_maintained = |store: &Uuid| {
            maintained
                .data_store_ids
                .contains(store.to_string().as_str())
        };
        let mut kept_quiet_by = BTreeSet::new();
        let mut good_again = Vec::new();
        for one in watched {
            let by = one.kept_quiet_by(is_maintained);
            if by.is_empty() && one.is_bad {
                return Ok(None);
            }
            if by.is_empty() {
                good_again.push(one);
            }
            kept_quiet_by.extend(by);
        }
        let is_over = !good_again.is_empty();
        if is_over {
            let stores = good_again.iter().flat_map(|one| &one.data_stores);
            let stores: Vec<Uuid> = stores.flatten().copied().collect();
            let lately = self.maintained_lately(pool, project_id, &stores).await?;
            for one in good_again {
                let by = one.kept_quiet_by(|store| lately.contains(store));
                if by.is_empty() {
                    return Ok(None);
                }
                kept_quiet_by.extend(by);
            }
        }
        Ok(Some(KeptQuiet {
            data_store_ids: kept_quiet_by.iter().map(Uuid::to_string).collect(),
            is_over,
        }))
    }

    /// Those of `stores` that an event was in progress for within the monitor's window, and is no
    /// more.
    async fn maintained_lately(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        stores: &[Uuid],
    ) -> Result<HashSet<Uuid>, sqlx::Error> {
        let in_progress = read_in_progress_states(pool, project_id).await?;
        if stores.is_empty() || in_progress.is_empty() {
            return Ok(HashSet::new());
        }
        let window = Duration::seconds(self.window_seconds) + Duration::minutes(LATE_BY_MINUTES);
        let maintained: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT store."_id"
               FROM "DataStore" store
               JOIN "ScheduledMaintenance" event
                 ON event."projectId" = store."projectId" AND event."deletedAt" IS NULL
               JOIN "ScheduledMaintenanceStateTimeline" state
                 ON state."scheduledMaintenanceId" = event."_id" AND state."deletedAt" IS NULL
               WHERE store."projectId" = $1 AND store."_id" = ANY($2)
                 AND state."scheduledMaintenanceStateId" = ANY($3) AND state."endsAt" > $4
                 AND (event."dataStoreIds" @> to_jsonb(store."_id"::text)
                      OR EXISTS (SELECT 1 FROM "ScheduledMaintenanceDatabaseServer" server
                                 WHERE server."scheduledMaintenanceId" = event."_id"
                                   AND server."databaseServerId" = store."databaseServerId"))"#,
        )
        .bind(project_id)
        .bind(stores)
        .bind(&in_progress)
        .bind(Utc::now() - window)
        .fetch_all(pool)
        .await?;
        Ok(maintained.into_iter().collect())
    }
}

async fn read_reconciliations(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Watched>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(bool, Vec<Uuid>)> = sqlx::query_as(
        r#"SELECT one."status" IS NOT DISTINCT FROM 'Drifted',
                  ARRAY(SELECT asset."dataStoreId" FROM "DataAsset" asset
                        WHERE asset."_id" IN (one."sourceDataAssetId", one."targetDataAssetId"))
           FROM "DataReconciliation" one
           WHERE one."_id" = ANY($1) AND one."projectId" = $2 AND one."deletedAt" IS NULL"#,
    )
    .bind(ids)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let watched = rows.into_iter().map(|(is_bad, stores)| Watched {
        is_bad,
        data_stores: stores.into_iter().map(Some).collect(),
        needs_each: false,
    });
    Ok(watched.collect())
}

async fn read_products(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Watched>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, bool, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "status" IS NOT DISTINCT FROM 'Late', "lateDataAssetIds"
           FROM "DataProduct"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ids)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut watched = Vec::with_capacity(rows.len());
    for (id, is_late, late_tables) in rows {
        let data_stores = if is_late {
            stores_of_tables(pool, late_tables.as_ref()).await?
        } else {
            sqlx::query_scalar(
                r#"SELECT DISTINCT asset."dataStoreId"
                   FROM "DataProductDataAsset" part
                   JOIN "DataAsset" asset ON asset."_id" = part."dataAssetId"
                   WHERE part."dataProductId" = $1"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await?
        };
        watched.push(Watched {
            is_bad: is_late,
            data_stores,
            needs_each: is_late,
        });
    }
    Ok(watched)
}

/// The database of each of these tables, a list of their ids.
async fn stores_of_tables(
    pool: &PgPool,
    tables: Option<&Value>,
) -> Result<Vec<Option<Uuid>>, sqlx::Error> {
    let tables = tables.and_then(Value::as_array).into_iter().flatten();
    let tables: Vec<Option<Uuid>> = tables
        .map(|id| Uuid::parse_str(id.as_str()?).ok())
        .collect();
    let known: Vec<Uuid> = tables.iter().flatten().copied().collect();
    let stores: Vec<(Uuid, Uuid)> =
        sqlx::query_as(r#"SELECT "_id", "dataStoreId" FROM "DataAsset" WHERE "_id" = ANY($1)"#)
            .bind(known)
            .fetch_all(pool)
            .await?;
    let stores: HashMap<Uuid, Uuid> = stores.into_iter().collect();
    let store_of = |table: Option<Uuid>| stores.get(&table?).copied();
    Ok(tables.into_iter().map(store_of).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria_types::monitor_type::METRICS;
    use serde_json::json;

    const ONE: Uuid = Uuid::from_u128(1);
    const TWO: Uuid = Uuid::from_u128(2);

    /// The steps of a monitor with a query for each of these filters.
    fn steps(filters: &[Value]) -> Value {
        let queries = filters.iter().map(|filter| {
            json!({ "metricQueryData": { "filterData": { "metricName": "m", "attributes": filter } } })
        });
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "metricMonitor": {
                "rollingTime": "Past 30 Minutes",
                "metricViewConfig": { "queryConfigs": queries.collect::<Vec<Value>>() },
            } },
        }] } })
    }

    #[test]
    fn a_monitor_that_watches_anything_else_as_well_is_none_of_them() {
        let reconciliation = json!({ RECONCILIATION_ID_ATTR: ONE });
        let product = json!({ PRODUCT_ID_ATTR: TWO });
        let of = |filters: &[Value]| ComparedData::of(METRICS, &steps(filters));
        let both = ComparedData {
            reconciliations: vec![ONE],
            products: vec![TWO],
            window_seconds: 30 * 60,
        };
        let queries = [reconciliation.clone(), product.clone(), product.clone()];
        assert_eq!(of(&queries), Some(both));
        for filters in [
            &[][..],
            &[json!({})],
            &[json!({ PRODUCT_ID_ATTR: "orders" })],
            &[reconciliation, json!({ "resource.host.name": "web-1" })],
        ] {
            assert_eq!(of(filters), None, "{filters:?}");
        }
    }

    #[test]
    fn a_late_product_is_quiet_only_when_each_late_table_is_maintained() {
        let watched = |data_stores: &[Option<Uuid>], needs_each| Watched {
            is_bad: true,
            data_stores: data_stores.to_vec(),
            needs_each,
        };
        let is_one = |store: &Uuid| *store == ONE;
        for (data_stores, by_one, by_each) in [
            (&[][..], &[][..], &[][..]),
            (&[Some(ONE)], &[ONE], &[ONE]),
            (&[Some(ONE), Some(TWO)], &[ONE], &[]),
            // Nobody knows where a table is that is gone.
            (&[Some(ONE), None], &[ONE], &[]),
            (&[Some(TWO)], &[], &[]),
        ] {
            let found = [false, true].map(|each| watched(data_stores, each).kept_quiet_by(is_one));
            assert_eq!(found, [by_one, by_each], "{data_stores:?}");
        }
    }
}
