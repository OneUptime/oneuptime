//! A data product's monitor and SLO, kept in step with it (Node's `DataProductSync.ts` and
//! `Common/Types/Monitor/DataProductMonitorStep.ts`, at `9d77202ce4e`).
//!
//! - The monitor: a Metrics monitor over `oneuptime.data.product.late_tables`, filtered on the
//!   product's id: Degraded as soon as one check finds a table late, and Operational again once
//!   two checks in a row find none. The product is checked every five minutes, so the ten-minute
//!   window holds two checks; a window with no check changes nothing. While late it opens an
//!   incident as well as an alert, both resolving on their own: an incident is what a status
//!   page tells its subscribers, so consumers who subscribed to the product hear that it is late,
//!   and when it is fresh again. It is raised at the project's least severe level: late data is
//!   not an outage.
//! - The SLO: the monitor's uptime against the product's SLA target over 30 days, any status but
//!   Operational counting as down, with the burn-rate alerts every SLO starts with.
//!
//! Both are made and changed as the person who saved the product, with their own permissions - so
//! who may not create monitors or SLOs gets the reason, and both are billed like any other - and
//! are ordinary from then on: owners, on-call, maintenance, status pages. Deleting the product
//! deletes them (its hooks).

use crate::data_observability::js::clamp_utf16;
use crate::data_observability::product_check::{LATE_TABLES_METRIC, PRODUCT_ID_ATTRIBUTE};
use crate::data_observability::read_scope::{db, table};
use crate::security_data_hooks::data_product::DEFAULT_SLA_TARGET_PERCENTAGE;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The longest monitor or SLO name kept, in UTF-16 units.
const MAX_MONITOR_NAME_LENGTH: usize = 100;
/// The SLO's rolling window.
const SLO_WINDOW_IN_DAYS: i64 = 30;
/// The alias the monitor's query and criteria share.
const METRIC_ALIAS: &str = "late_tables";
/// `getNumbersTakenNameData`: a name OneUptime picked, numbered where it is taken.
const NUMBERS_TAKEN_NAME_KEY: &str = "numbersTakenName";

/// What a product that is not the project's answers.
pub const PRODUCT_NOT_FOUND: &str = "Data product not found.";
/// Why a product's monitor cannot be set up in a project without what a monitor needs.
pub const MISSING_SEED_MESSAGE: &str = "This project is missing an operational or degraded monitor status, or an incident or alert severity. Add them in Settings, then save the data product again.";

/// What a product's monitor starts from (`ProjectSeed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductSeed {
    /// The first operational status.
    pub online_monitor_status_id: String,
    /// The least serious status that is neither operational nor offline, else the first offline.
    pub degraded_monitor_status_id: String,
    /// The least severe incident severity.
    pub incident_severity_id: String,
    /// The least severe alert severity.
    pub alert_severity_id: String,
}

/// What the product's monitor and SLO are now (`DataProductSyncResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductSync {
    /// The monitor.
    pub monitor_id: Uuid,
    /// The SLO.
    pub service_level_objective_id: Uuid,
}

impl ProductSync {
    /// As the route answers it.
    pub fn to_json(self) -> Value {
        json!({
            "monitorId": self.monitor_id.to_string(),
            "serviceLevelObjectiveId": self.service_level_objective_id.to_string(),
        })
    }
}

/// `getDataProductMonitorName`.
pub fn data_product_monitor_name(product_name: &str) -> String {
    clamp_utf16(
        &format!("{product_name} - Data Product"),
        MAX_MONITOR_NAME_LENGTH,
    )
    .into_owned()
}

fn object_id(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

/// One comparison of the late-tables count.
fn filter(filter_type: &str, aggregation: &str) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "metricMonitorOptions": {
            "metricAggregationType": aggregation,
            "metricAlias": METRIC_ALIAS,
        },
        "value": 0,
    })
}

/// `buildDataProductMonitorStep`, as `MonitorSteps` writes it: the step of the product's monitor,
/// with the ids `new_id` makes.
pub fn build_data_product_monitor_steps(
    product_id: &str,
    product_name: &str,
    seed: &ProductSeed,
    mut new_id: impl FnMut() -> String,
) -> Value {
    let step_id = new_id();
    let title = format!("[Data] {product_name} is late");
    let description = format!(
        "A table of the data product {product_name} is late by its SLA. Its page in Data Observability lists which, and when each last changed."
    );
    let (unhealthy_id, incident_id, alert_id) = (new_id(), new_id(), new_id());
    // A check is an event: one that finds a table late is enough.
    let unhealthy = json!({
        "id": unhealthy_id,
        "monitorStatusId": seed.degraded_monitor_status_id,
        "filterCondition": "Any",
        "filters": [filter("Greater Than", "Any Value")],
        "incidents": [{
            "title": title,
            "description": description,
            "incidentSeverityId": object_id(&seed.incident_severity_id),
            "autoResolveIncident": true,
            "id": incident_id,
            "onCallPolicyIds": [],
        }],
        "alerts": [{
            "title": title,
            "description": description,
            "alertSeverityId": object_id(&seed.alert_severity_id),
            "autoResolveAlert": true,
            "id": alert_id,
            "onCallPolicyIds": [],
        }],
        "changeMonitorStatus": true,
        "createIncidents": true,
        "createAlerts": true,
        "name": format!("{product_name} is late"),
        "description": "Triggers when a check finds any of the data product's tables late by its SLA.",
    });
    // Fresh again once the whole window - two checks - found no table late.
    let healthy = json!({
        "id": new_id(),
        "monitorStatusId": seed.online_monitor_status_id,
        "filterCondition": "Any",
        "filters": [filter("Less Than Or Equal To", "All Values")],
        "incidents": [],
        "alerts": [],
        "changeMonitorStatus": true,
        "createIncidents": false,
        "createAlerts": false,
        "name": "Healthy",
        "description": "Criteria for healthy state.",
    });
    let mut attributes = Map::new();
    attributes.insert(PRODUCT_ID_ATTRIBUTE.to_string(), json!(product_id));
    let step = json!({
        "_type": "MonitorStep",
        "value": {
            "id": step_id,
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [
                        { "_type": "MonitorCriteriaInstance", "value": unhealthy },
                        { "_type": "MonitorCriteriaInstance", "value": healthy },
                    ],
                },
            },
            "requestType": "GET",
            "metricMonitor": {
                "rollingTime": "Past 10 Minutes",
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": {
                            "metricVariable": METRIC_ALIAS,
                            "title": format!("Late tables - {product_name}"),
                            "description": format!("How many of {product_name}'s tables are late by its SLA."),
                            "legend": product_name,
                            "legendUnit": "",
                        },
                        "metricQueryData": {
                            "filterData": {
                                "metricName": LATE_TABLES_METRIC,
                                "attributes": Value::Object(attributes),
                                "aggegationType": "Max",
                                "aggregateBy": {},
                            },
                        },
                    }],
                    "formulaConfigs": [],
                },
            },
        },
    });
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [step],
            "defaultMonitorStatusId": seed.online_monitor_status_id,
        },
    })
}

/// `readSeed`: the project's first operational status, its least serious degraded one (else its
/// first offline one), and its least severe incident and alert severities.
pub async fn read_product_seed(pool: &PgPool, project_id: Uuid) -> Result<ProductSeed, DbError> {
    let first = |sql: &'static str| async move {
        sqlx::query_scalar::<_, Uuid>(sql)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(db)
    };
    let online = first(
        r#"SELECT "_id" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "isOperationalState" = true AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1"#,
    )
    .await?;
    let degraded = match first(
        r#"SELECT "_id" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "isOperationalState" = false AND "isOfflineState" = false
             AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1"#,
    )
    .await?
    {
        Some(degraded) => Some(degraded),
        None => {
            first(
                r#"SELECT "_id" FROM "MonitorStatus"
                   WHERE "projectId" = $1 AND "isOfflineState" = true AND "deletedAt" IS NULL
                   ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1"#,
            )
            .await?
        }
    };
    let incident_severity = first(
        r#"SELECT "_id" FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" DESC LIMIT 1"#,
    )
    .await?;
    let alert_severity = first(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" DESC LIMIT 1"#,
    )
    .await?;
    match (online, degraded, incident_severity, alert_severity) {
        (Some(online), Some(degraded), Some(incident), Some(alert)) => Ok(ProductSeed {
            online_monitor_status_id: online.to_string(),
            degraded_monitor_status_id: degraded.to_string(),
            incident_severity_id: incident.to_string(),
            alert_severity_id: alert.to_string(),
        }),
        _ => Err(DbError::BadData(MISSING_SEED_MESSAGE.to_string())),
    }
}

/// The product, as its sync reads it.
struct Product {
    name: String,
    sla_target_percentage: Option<f64>,
    monitor_id: Option<Uuid>,
    service_level_objective_id: Option<Uuid>,
}

async fn read_product(
    pool: &PgPool,
    project_id: Uuid,
    product_id: Uuid,
) -> Result<Option<Product>, DbError> {
    type Row = (Option<String>, Option<f64>, Option<Uuid>, Option<Uuid>);
    let row: Option<Row> = sqlx::query_as(
        r#"SELECT "name", "slaTargetPercentage"::float8, "monitorId", "serviceLevelObjectiveId"
           FROM "DataProduct"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(product_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    Ok(row.map(|(name, target, monitor_id, slo_id)| Product {
        name: name.unwrap_or_default(),
        sla_target_percentage: target,
        monitor_id,
        service_level_objective_id: slo_id,
    }))
}

/// The record of `table_name` that `id` names in the project, unless someone deleted it on its
/// own page.
async fn live(
    pool: &PgPool,
    table_name: &'static str,
    project_id: Uuid,
    id: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    let Some(id) = id else {
        return Ok(None);
    };
    let sql = format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(db)
}

fn numbers_taken_name() -> Map<String, Value> {
    Map::from_iter([(NUMBERS_TAKEN_NAME_KEY.to_string(), Value::Bool(true))])
}

/// The id of a record a create made.
fn created_id(record: &Map<String, Value>, what: &str) -> Result<Uuid, DbError> {
    record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DbError::Database(format!("The {what} was created without an id.")))
}

/// Writes `column` of the product round its hooks: OneUptime's own record of what it made.
async fn keep_on_product(
    service: &PgService,
    product_id: Uuid,
    column: &str,
    id: Uuid,
) -> Result<(), DbError> {
    let data = Map::from_iter([(column.to_string(), json!(id.to_string()))]);
    service
        .update_columns_by_id_without_hooks(table("DataProduct")?, product_id, data)
        .await?;
    Ok(())
}

/// `DataProductSync.sync`: the product's monitor and SLO made or brought in step with it, as
/// `props`.
pub async fn sync_data_product(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    product_id: Uuid,
    props: &InteractionProps,
) -> Result<ProductSync, DbError> {
    let Some(product) = read_product(pool, project_id, product_id).await? else {
        return Err(DbError::BadData(PRODUCT_NOT_FOUND.to_string()));
    };
    let monitor_id = sync_monitor(service, pool, project_id, product_id, &product, props).await?;
    let service_level_objective_id = sync_slo(
        service, pool, project_id, product_id, &product, monitor_id, props,
    )
    .await?;
    Ok(ProductSync {
        monitor_id,
        service_level_objective_id,
    })
}

async fn sync_monitor(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    product_id: Uuid,
    product: &Product,
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    let seed = read_product_seed(pool, project_id).await?;
    let name = data_product_monitor_name(&product.name);
    let shown_name = if product.name.is_empty() {
        "Data product"
    } else {
        product.name.as_str()
    };
    let steps =
        build_data_product_monitor_steps(&product_id.to_string(), shown_name, &seed, || {
            Uuid::new_v4().to_string()
        });
    let monitors = table("Monitor")?;
    if let Some(monitor_id) = live(pool, "Monitor", project_id, product.monitor_id).await? {
        let data = Map::from_iter([
            ("name".to_string(), json!(name)),
            ("monitorSteps".to_string(), steps),
        ]);
        let mut update_by = UpdateBy::by_id(monitor_id, data, props.clone());
        update_by.misc_data_props = numbers_taken_name();
        service.update_by(monitors, update_by).await?;
        return Ok(monitor_id);
    }
    let description = format!(
        "Degraded while a table of the data product \"{}\" is late by its SLA, from Data Observability. Put it on a status page for the product's consumers to subscribe to.",
        product.name
    );
    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("name".to_string(), json!(name)),
        ("description".to_string(), json!(description)),
        ("monitorType".to_string(), json!("Metrics")),
        ("monitorSteps".to_string(), steps),
    ]);
    let mut create_by = CreateBy::new(data, props.clone());
    create_by.misc_data_props = numbers_taken_name();
    let created = service.create_with(monitors, create_by).await?;
    let monitor_id = created_id(&created.record, "monitor")?;
    keep_on_product(service, product_id, "monitorId", monitor_id).await?;
    Ok(monitor_id)
}

async fn sync_slo(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    product_id: Uuid,
    product: &Product,
    monitor_id: Uuid,
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    let shown_name = if product.name.is_empty() {
        "Data product"
    } else {
        product.name.as_str()
    };
    let name =
        clamp_utf16(&format!("{shown_name} freshness"), MAX_MONITOR_NAME_LENGTH).into_owned();
    let target = product
        .sla_target_percentage
        .map_or(json!(DEFAULT_SLA_TARGET_PERCENTAGE), |target| json!(target));
    let slos = table("ServiceLevelObjective")?;
    if let Some(slo_id) = live(
        pool,
        "ServiceLevelObjective",
        project_id,
        product.service_level_objective_id,
    )
    .await?
    {
        let data = Map::from_iter([
            ("name".to_string(), json!(name)),
            ("targetPercentage".to_string(), target),
        ]);
        let mut update_by = UpdateBy::by_id(slo_id, data, props.clone());
        update_by.misc_data_props = numbers_taken_name();
        service.update_by(slos, update_by).await?;
        return Ok(slo_id);
    }
    let description = format!(
        "How much of the time the data product \"{}\" is fresh by its SLA: its monitor's uptime, any status but Operational counting as late. From Data Observability.",
        product.name
    );
    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("name".to_string(), json!(name)),
        ("description".to_string(), json!(description)),
        ("sliType".to_string(), json!("Monitor Uptime")),
        ("monitors".to_string(), json!([monitor_id.to_string()])),
        ("targetPercentage".to_string(), target),
        ("windowType".to_string(), json!("Rolling")),
        ("windowDays".to_string(), json!(SLO_WINDOW_IN_DAYS)),
    ]);
    let mut create_by = CreateBy::new(data, props.clone());
    create_by.misc_data_props = numbers_taken_name();
    let created = service.create_with(slos, create_by).await?;
    let slo_id = created_id(&created.record, "SLO")?;
    keep_on_product(service, product_id, "serviceLevelObjectiveId", slo_id).await?;
    Ok(slo_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> ProductSeed {
        ProductSeed {
            online_monitor_status_id: "on".to_string(),
            degraded_monitor_status_id: "degraded".to_string(),
            incident_severity_id: "minor".to_string(),
            alert_severity_id: "low".to_string(),
        }
    }

    #[test]
    fn the_monitor_is_degraded_while_a_check_finds_a_table_late_and_fresh_after_two_that_do_not() {
        let mut next = 0;
        let steps = build_data_product_monitor_steps("p1", "Revenue", &seed(), || {
            next += 1;
            format!("id{next}")
        });
        let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(steps["value"]["defaultMonitorStatusId"], "on");
        assert_eq!(step["id"], "id1");
        assert_eq!(step["metricMonitor"]["rollingTime"], "Past 10 Minutes");
        let query = &step["metricMonitor"]["metricViewConfig"]["queryConfigs"][0];
        assert_eq!(
            query["metricQueryData"]["filterData"],
            json!({ "metricName": "oneuptime.data.product.late_tables",
                    "attributes": { "oneuptime.data.product.id": "p1" },
                    "aggegationType": "Max", "aggregateBy": {} })
        );
        assert_eq!(query["metricAliasData"]["title"], "Late tables - Revenue");
        let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        let unhealthy = &criteria[0]["value"];
        assert_eq!(unhealthy["monitorStatusId"], "degraded");
        assert_eq!(
            unhealthy["filters"][0],
            json!({ "checkOn": "Metric Value", "filterType": "Greater Than",
                    "metricMonitorOptions": { "metricAggregationType": "Any Value", "metricAlias": "late_tables" },
                    "value": 0 })
        );
        assert_eq!(unhealthy["incidents"][0]["title"], "[Data] Revenue is late");
        assert_eq!(
            unhealthy["incidents"][0]["incidentSeverityId"],
            json!({ "_type": "ObjectID", "value": "minor" })
        );
        assert_eq!(
            unhealthy["alerts"][0]["alertSeverityId"],
            json!({ "_type": "ObjectID", "value": "low" })
        );
        assert_eq!(
            (
                &unhealthy["id"],
                &unhealthy["incidents"][0]["id"],
                &unhealthy["alerts"][0]["id"]
            ),
            (&json!("id2"), &json!("id3"), &json!("id4"))
        );
        let healthy = &criteria[1]["value"];
        assert_eq!(healthy["id"], "id5");
        assert_eq!(healthy["monitorStatusId"], "on");
        assert_eq!(healthy["filters"][0]["filterType"], "Less Than Or Equal To");
        assert_eq!(
            healthy["filters"][0]["metricMonitorOptions"]["metricAggregationType"],
            "All Values"
        );
        assert_eq!(healthy["createIncidents"], false);
    }

    #[test]
    fn a_monitor_name_is_cut_to_a_hundred_units() {
        assert_eq!(
            data_product_monitor_name("Revenue"),
            "Revenue - Data Product"
        );
        let long = "x".repeat(120);
        assert_eq!(data_product_monitor_name(&long).len(), 100);
    }
}
