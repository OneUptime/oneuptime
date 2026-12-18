//! A data check's alert: one Metrics monitor, kept in step with the check (Node's
//! `DataCheckAlerts.ts` and `Common/Types/Monitor/DataCheckMonitorStep.ts` at `9d77202ce4e`).
//!
//! When a check says when it should alert, it has a monitor over its metric; when it stops
//! saying so, the monitor goes. A check turned off keeps its monitor, quiet while no value is
//! written. The monitor is made, changed and removed as the person who saved the check, with
//! their own permissions - so who may not create monitors gets the reason - and is an ordinary
//! monitor from then on.
//!
//! The monitor reads `oneuptime.data.check.value`, filtered on the check's id and grouped by its
//! segment, so a segmented check alerts once per segment. The condition is the check's own:
//! unusually high or low for the hour of the week, or above or below a threshold. The window
//! holds one run: the last value decides, and the alert holds until a run reads a healthy one.

use crate::data_observability::check_rules::DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES;
use crate::data_observability::js::{clamp_utf16, json_number};
use ou_db_pg::data_check_health::refresh_checks;
use ou_db_pg::{find_table, CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The longest monitor name kept, in UTF-16 units.
const MAX_MONITOR_NAME_LENGTH: usize = 100;

/// The alias the monitor's query and criteria share.
const METRIC_ALIAS: &str = "check";

/// The metric a check's values are written to (`DATA_CHECK_METRIC_NAME`).
pub const DATA_CHECK_METRIC_NAME: &str = "oneuptime.data.check.value";

/// `DataCheckAttribute.CheckId` and `.Segment`.
const CHECK_ID_ATTRIBUTE: &str = "oneuptime.data.check.id";
const SEGMENT_ATTRIBUTE: &str = "oneuptime.data.check.segment";

/// `Number.MIN_SAFE_INTEGER`: the learned criteria's recovery holds for any value.
const MIN_SAFE_INTEGER: i64 = -9_007_199_254_740_991;

/// `getNumbersTakenNameData`: the monitor's name is OneUptime's pick, numbered where it is taken.
const NUMBERS_TAKEN_NAME_KEY: &str = "numbersTakenName";

/// Why a check's alert cannot be set up in a project without what a monitor needs.
pub const MISSING_SEED_MESSAGE: &str = "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the check again.";

/// The check is not in the project.
pub const CHECK_NOT_FOUND_MESSAGE: &str = "Data check not found.";

/// What a project's monitors start from (`ProjectSeed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSeed {
    pub online_monitor_status_id: String,
    pub offline_monitor_status_id: String,
    pub incident_severity_id: String,
    pub alert_severity_id: String,
}

/// What a check's monitor step is built from (`DataCheckMonitorStepArgs`).
#[derive(Debug, Clone)]
pub struct DataCheckMonitorStepArgs<'a> {
    pub check_id: &'a str,
    pub check_name: &'a str,
    pub table_key: &'a str,
    pub condition: &'a str,
    pub threshold: Option<f64>,
    pub interval_in_minutes: i64,
    pub seed: &'a ProjectSeed,
    pub monitor_name: &'a str,
}

/// `getDataCheckRollingTime`: a window that holds the check's last run whatever its interval.
pub fn data_check_rolling_time(interval_in_minutes: i64) -> &'static str {
    if interval_in_minutes <= 15 {
        "Past 30 Minutes"
    } else if interval_in_minutes <= 60 {
        "Past 2 Hours"
    } else if interval_in_minutes <= 360 {
        "Past 12 Hours"
    } else {
        "Past 2 Days"
    }
}

const ANOMALOUSLY_HIGH: &str = "Anomalously High";
const ANOMALOUSLY_LOW: &str = "Anomalously Low";
const GREATER_THAN: &str = "Greater Than";
const LESS_THAN: &str = "Less Than";
const GREATER_THAN_OR_EQUAL_TO: &str = "Greater Than Or Equal To";
const LESS_THAN_OR_EQUAL_TO: &str = "Less Than Or Equal To";

fn filter_type_of(condition: &str) -> &'static str {
    match condition {
        "Unusually High" => ANOMALOUSLY_HIGH,
        "Unusually Low" => ANOMALOUSLY_LOW,
        "Below" => LESS_THAN,
        _ => GREATER_THAN,
    }
}

/// `getRecoveryFilterType`, of the two comparisons a threshold check makes.
fn recovery_filter_type(filter_type: &str) -> &'static str {
    match filter_type {
        LESS_THAN => GREATER_THAN_OR_EQUAL_TO,
        _ => LESS_THAN_OR_EQUAL_TO,
    }
}

/// JavaScript's `${threshold}` of a threshold that may be missing.
fn threshold_text(threshold: Option<f64>) -> String {
    threshold.map_or_else(|| "null".to_string(), number_to_js_string)
}

fn describe_condition(condition: &str, threshold: Option<f64>) -> String {
    match condition {
        "Unusually High" => "is unusually high for this hour of the week".to_string(),
        "Unusually Low" => "is unusually low for this hour of the week".to_string(),
        "Below" => format!("is below {}", threshold_text(threshold)),
        _ => format!("is above {}", threshold_text(threshold)),
    }
}

fn object_id(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

/// One comparison of the criteria (`buildFilters`, of the primary comparison only).
fn filter(filter_type: &str, aggregation: &str, value: Value, is_learned: bool) -> Value {
    let mut options = Map::new();
    options.insert("metricAggregationType".into(), json!(aggregation));
    options.insert("metricAlias".into(), json!(METRIC_ALIAS));
    if is_learned {
        options.insert(
            "anomalyDetection".into(),
            json!({ "sensitivity": "Medium" }),
        );
    }
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "metricMonitorOptions": Value::Object(options),
        "value": value,
    })
}

/// `buildDataCheckMonitorStep`, as `MonitorSteps` writes it: the step of the check's monitor,
/// with the ids `new_id` makes.
pub fn build_data_check_monitor_steps(
    args: &DataCheckMonitorStepArgs<'_>,
    mut new_id: impl FnMut() -> String,
) -> Value {
    let step_id = new_id();
    let filter_type = filter_type_of(args.condition);
    let is_learned = filter_type == ANOMALOUSLY_HIGH || filter_type == ANOMALOUSLY_LOW;
    let threshold = if is_learned {
        0.0
    } else {
        args.threshold.filter(|t| !t.is_nan()).unwrap_or(0.0)
    };
    let described = describe_condition(args.condition, args.threshold);
    let description = format!("\"{}\" on {} {described}.", args.check_name, args.table_key);
    let title = format!("[Data] {} - {}", args.check_name, args.table_key);
    let incident_description =
        format!("{description} See the check on the table's Checks tab in Data Observability.");

    let unhealthy_id = new_id();
    let incident_id = new_id();
    let alert_id = new_id();
    let unhealthy = json!({
        "id": unhealthy_id,
        "monitorStatusId": args.seed.offline_monitor_status_id,
        "filterCondition": "Any",
        "filters": [filter(filter_type, "Any Value", json_number(threshold), is_learned)],
        "incidents": [{
            "title": title,
            "description": incident_description,
            "incidentSeverityId": object_id(&args.seed.incident_severity_id),
            "autoResolveIncident": true,
            "id": incident_id,
            "onCallPolicyIds": [],
        }],
        "alerts": [{
            "title": title,
            "description": incident_description,
            "alertSeverityId": object_id(&args.seed.alert_severity_id),
            "autoResolveAlert": true,
            "id": alert_id,
            "onCallPolicyIds": [],
        }],
        "createAlerts": true,
        "changeMonitorStatus": true,
        "createIncidents": true,
        "name": format!("{} {described}", args.check_name),
        "description": format!("Triggers when the check's last value {described}."),
    });
    let (recovery_type, recovery_value) = if is_learned {
        (GREATER_THAN_OR_EQUAL_TO, json!(MIN_SAFE_INTEGER))
    } else {
        (recovery_filter_type(filter_type), json_number(threshold))
    };
    let healthy = json!({
        "id": new_id(),
        "monitorStatusId": args.seed.online_monitor_status_id,
        "filterCondition": "Any",
        "filters": [filter(recovery_type, "All Values", recovery_value, false)],
        "incidents": [],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": false,
        "name": "Healthy",
        "description": "Criteria for healthy state.",
    });
    let mut attributes = Map::new();
    attributes.insert(CHECK_ID_ATTRIBUTE.to_string(), json!(args.check_id));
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
                "rollingTime": data_check_rolling_time(args.interval_in_minutes),
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": {
                            "metricVariable": METRIC_ALIAS,
                            "title": args.check_name,
                            "description": args.check_name,
                            "legend": args.check_name,
                            "legendUnit": "",
                        },
                        "metricQueryData": {
                            "filterData": {
                                "metricName": DATA_CHECK_METRIC_NAME,
                                "attributes": Value::Object(attributes),
                                "aggegationType": "Max",
                                "aggregateBy": {},
                            },
                            // One series, and one alert, per segment.
                            "groupByAttributeKeys": [SEGMENT_ATTRIBUTE],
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
            "defaultMonitorStatusId": args.seed.online_monitor_status_id,
        },
    })
}

/// The check, as its alert reads it.
struct CheckOfAlert {
    name: Option<String>,
    data_asset_id: Option<Uuid>,
    is_enabled: Option<bool>,
    interval_in_minutes: Option<i32>,
    alert_condition: Option<String>,
    alert_threshold: Option<f64>,
    monitor_id: Option<Uuid>,
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

async fn read_check(
    pool: &PgPool,
    project_id: Uuid,
    check_id: Uuid,
) -> Result<Option<CheckOfAlert>, DbError> {
    let row = sqlx::query(
        r#"SELECT "name", "dataAssetId", "isEnabled", "intervalInMinutes", "alertCondition",
                  "alertThreshold"::float8 AS "alertThreshold", "monitorId"
           FROM "DataCheck"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(check_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(CheckOfAlert {
        name: row.try_get("name").map_err(db)?,
        data_asset_id: row.try_get("dataAssetId").map_err(db)?,
        is_enabled: row.try_get("isEnabled").map_err(db)?,
        interval_in_minutes: row.try_get("intervalInMinutes").map_err(db)?,
        alert_condition: row.try_get("alertCondition").map_err(db)?,
        alert_threshold: row.try_get("alertThreshold").map_err(db)?,
        monitor_id: row.try_get("monitorId").map_err(db)?,
    }))
}

/// The check's monitor, unless someone deleted it on the Monitors page.
async fn read_live_monitor_id(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    let Some(monitor_id) = monitor_id else {
        return Ok(None);
    };
    sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

async fn read_table_key(
    pool: &PgPool,
    project_id: Uuid,
    asset_id: Option<Uuid>,
) -> Result<String, DbError> {
    let Some(asset_id) = asset_id else {
        return Ok("table".to_string());
    };
    let row = sqlx::query(
        r#"SELECT "schemaName", "name" FROM "DataAsset"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Ok("table".to_string());
    };
    let schema: Option<String> = row.try_get("schemaName").map_err(db)?;
    let name: Option<String> = row.try_get("name").map_err(db)?;
    let (schema, name) = (schema.unwrap_or_default(), name.unwrap_or_default());
    Ok(if schema.is_empty() {
        name
    } else {
        format!("{schema}.{name}")
    })
}

/// `readSeed`: the project's first operational and offline monitor statuses, and its first
/// incident and alert severities.
pub async fn read_project_seed(pool: &PgPool, project_id: Uuid) -> Result<ProjectSeed, DbError> {
    read_project_seed_or(pool, project_id, MISSING_SEED_MESSAGE).await
}

/// [`read_project_seed`], refused in `missing`'s words when the project lacks one of them.
pub async fn read_project_seed_or(
    pool: &PgPool,
    project_id: Uuid,
    missing: &str,
) -> Result<ProjectSeed, DbError> {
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
    let offline = first(
        r#"SELECT "_id" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "isOfflineState" = true AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1"#,
    )
    .await?;
    let incident_severity = first(
        r#"SELECT "_id" FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .await?;
    let alert_severity = first(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .await?;
    match (online, offline, incident_severity, alert_severity) {
        (Some(online), Some(offline), Some(incident), Some(alert)) => Ok(ProjectSeed {
            online_monitor_status_id: online.to_string(),
            offline_monitor_status_id: offline.to_string(),
            incident_severity_id: incident.to_string(),
            alert_severity_id: alert.to_string(),
        }),
        _ => Err(DbError::BadData(missing.to_string())),
    }
}

/// `saveMonitorId`: the check's monitor, written without hooks, and how the check stands now -
/// with an alert, a check that ran says Passing; without one, No Alert.
async fn save_monitor_id(
    pool: &PgPool,
    check_id: Uuid,
    monitor_id: Option<Uuid>,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "DataCheck" SET "monitorId" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .bind(monitor_id)
    .execute(pool)
    .await
    .map_err(db)?;
    refresh_checks(pool, &[check_id], None).await;
    Ok(())
}

fn numbers_taken_name() -> Map<String, Value> {
    Map::from_iter([(NUMBERS_TAKEN_NAME_KEY.to_string(), Value::Bool(true))])
}

fn monitor_table() -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table("Monitor").ok_or_else(|| DbError::Database("Unknown table: Monitor".to_string()))
}

/// `DataCheckAlerts.sync`: the check's monitor made, changed or removed to match what the check
/// says of its alert, as `props`; the monitor it has after.
pub async fn sync_data_check_alert(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    check_id: Uuid,
    props: &InteractionProps,
) -> Result<Option<Uuid>, DbError> {
    let Some(check) = read_check(pool, project_id, check_id).await? else {
        return Err(DbError::BadData(CHECK_NOT_FOUND_MESSAGE.to_string()));
    };
    let live_monitor_id = read_live_monitor_id(pool, project_id, check.monitor_id).await?;

    // A check turned off keeps its monitor: it writes no value, so the monitor goes quiet, and
    // turning it back on brings its alert back.
    if check.is_enabled == Some(false) {
        return Ok(live_monitor_id);
    }

    let condition = check.alert_condition.as_deref().filter(|c| !c.is_empty());
    let Some(condition) = condition else {
        if let Some(monitor_id) = live_monitor_id {
            let query = Map::from_iter([
                ("_id".to_string(), Value::String(monitor_id.to_string())),
                (
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                ),
            ]);
            let mut delete_by = DeleteBy::new(query, props.clone());
            delete_by.limit = 1;
            service.delete_by(monitor_table()?, delete_by).await?;
        }
        save_monitor_id(pool, check_id, None).await?;
        return Ok(None);
    };

    let table_key = read_table_key(pool, project_id, check.data_asset_id).await?;
    let seed = read_project_seed(pool, project_id).await?;
    let check_name = check
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Data check".to_string());
    let monitor_name = clamp_utf16(
        &format!("{check_name} - {table_key}"),
        MAX_MONITOR_NAME_LENGTH,
    )
    .into_owned();
    let check_id_text = check_id.to_string();
    let steps = build_data_check_monitor_steps(
        &DataCheckMonitorStepArgs {
            check_id: &check_id_text,
            check_name: &check_name,
            table_key: &table_key,
            condition,
            threshold: check.alert_threshold,
            interval_in_minutes: check
                .interval_in_minutes
                .map(i64::from)
                .filter(|minutes| *minutes != 0)
                .unwrap_or(DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES),
            seed: &seed,
            monitor_name: &monitor_name,
        },
        || Uuid::new_v4().to_string(),
    );

    if let Some(monitor_id) = live_monitor_id {
        let data = Map::from_iter([
            ("name".to_string(), Value::String(monitor_name)),
            ("monitorSteps".to_string(), steps),
        ]);
        let mut update_by = UpdateBy::by_id(monitor_id, data, props.clone());
        // A name OneUptime picked: numbered, not refused, if it is taken.
        update_by.misc_data_props = numbers_taken_name();
        service.update_by(monitor_table()?, update_by).await?;
        return Ok(Some(monitor_id));
    }

    let description = format!(
        "Alerts on the data check \"{}\" of {table_key}, from Data Observability.",
        check.name.unwrap_or_default()
    );
    let data = Map::from_iter([
        (
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        ),
        ("name".to_string(), Value::String(monitor_name)),
        ("description".to_string(), Value::String(description)),
        (
            "monitorType".to_string(),
            Value::String("Metrics".to_string()),
        ),
        ("monitorSteps".to_string(), steps),
    ]);
    let mut create_by = CreateBy::new(data, props.clone());
    create_by.misc_data_props = numbers_taken_name();
    let created = service.create_with(monitor_table()?, create_by).await?;
    let monitor_id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DbError::Database("The monitor was created without an id.".to_string()))?;
    save_monitor_id(pool, check_id, Some(monitor_id)).await?;
    Ok(Some(monitor_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> ProjectSeed {
        ProjectSeed {
            online_monitor_status_id: "on".to_string(),
            offline_monitor_status_id: "off".to_string(),
            incident_severity_id: "sev".to_string(),
            alert_severity_id: "asev".to_string(),
        }
    }

    fn steps(condition: &str, threshold: Option<f64>, interval: i64) -> Value {
        let seed = seed();
        let mut next = 0;
        build_data_check_monitor_steps(
            &DataCheckMonitorStepArgs {
                check_id: "c1",
                check_name: "Orders have a total",
                table_key: "public.orders",
                condition,
                threshold,
                interval_in_minutes: interval,
                seed: &seed,
                monitor_name: "Orders have a total - public.orders",
            },
            || {
                next += 1;
                format!("id-{next}")
            },
        )
    }

    #[test]
    fn a_threshold_check_alerts_above_it_and_recovers_at_it() {
        let built = steps("Above", Some(1.5), 60);
        let expected = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": "on",
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "id-1",
                        "requestType": "GET",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": { "monitorCriteriaInstanceArray": [
                                { "_type": "MonitorCriteriaInstance", "value": {
                                    "id": "id-2",
                                    "monitorStatusId": "off",
                                    "filterCondition": "Any",
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Greater Than",
                                        "metricMonitorOptions": { "metricAggregationType": "Any Value", "metricAlias": "check" },
                                        "value": 1.5,
                                    }],
                                    "incidents": [{
                                        "title": "[Data] Orders have a total - public.orders",
                                        "description": "\"Orders have a total\" on public.orders is above 1.5. See the check on the table's Checks tab in Data Observability.",
                                        "incidentSeverityId": { "_type": "ObjectID", "value": "sev" },
                                        "autoResolveIncident": true,
                                        "id": "id-3",
                                        "onCallPolicyIds": [],
                                    }],
                                    "alerts": [{
                                        "title": "[Data] Orders have a total - public.orders",
                                        "description": "\"Orders have a total\" on public.orders is above 1.5. See the check on the table's Checks tab in Data Observability.",
                                        "alertSeverityId": { "_type": "ObjectID", "value": "asev" },
                                        "autoResolveAlert": true,
                                        "id": "id-4",
                                        "onCallPolicyIds": [],
                                    }],
                                    "createAlerts": true,
                                    "changeMonitorStatus": true,
                                    "createIncidents": true,
                                    "name": "Orders have a total is above 1.5",
                                    "description": "Triggers when the check's last value is above 1.5.",
                                }},
                                { "_type": "MonitorCriteriaInstance", "value": {
                                    "id": "id-5",
                                    "monitorStatusId": "on",
                                    "filterCondition": "Any",
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Less Than Or Equal To",
                                        "metricMonitorOptions": { "metricAggregationType": "All Values", "metricAlias": "check" },
                                        "value": 1.5,
                                    }],
                                    "incidents": [],
                                    "alerts": [],
                                    "createAlerts": false,
                                    "changeMonitorStatus": true,
                                    "createIncidents": false,
                                    "name": "Healthy",
                                    "description": "Criteria for healthy state.",
                                }},
                            ]},
                        },
                        "metricMonitor": {
                            "rollingTime": "Past 2 Hours",
                            "metricViewConfig": {
                                "queryConfigs": [{
                                    "metricAliasData": {
                                        "metricVariable": "check",
                                        "title": "Orders have a total",
                                        "description": "Orders have a total",
                                        "legend": "Orders have a total",
                                        "legendUnit": "",
                                    },
                                    "metricQueryData": {
                                        "filterData": {
                                            "metricName": "oneuptime.data.check.value",
                                            "attributes": { "oneuptime.data.check.id": "c1" },
                                            "aggegationType": "Max",
                                            "aggregateBy": {},
                                        },
                                        "groupByAttributeKeys": ["oneuptime.data.check.segment"],
                                    },
                                }],
                                "formulaConfigs": [],
                            },
                        },
                    },
                }],
            },
        });
        assert_eq!(built, expected);
    }

    #[test]
    fn a_learned_check_compares_with_its_baseline_and_recovers_on_any_value() {
        let built = steps("Unusually Low", None, 1440);
        let step = &built["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["metricMonitor"]["rollingTime"], "Past 2 Days");
        let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        let unhealthy = &criteria[0]["value"];
        assert_eq!(unhealthy["filters"][0]["filterType"], "Anomalously Low");
        assert_eq!(unhealthy["filters"][0]["value"], 0);
        assert_eq!(
            unhealthy["filters"][0]["metricMonitorOptions"]["anomalyDetection"],
            json!({ "sensitivity": "Medium" })
        );
        assert_eq!(
            unhealthy["name"],
            "Orders have a total is unusually low for this hour of the week"
        );
        let healthy = &criteria[1]["value"];
        assert_eq!(
            healthy["filters"][0]["filterType"],
            "Greater Than Or Equal To"
        );
        assert_eq!(healthy["filters"][0]["value"], json!(MIN_SAFE_INTEGER));
        let high = steps("Unusually High", None, 15);
        let high_step = &high["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(high_step["metricMonitor"]["rollingTime"], "Past 30 Minutes");
        assert_eq!(
            high_step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
                ["filters"][0]["filterType"],
            "Anomalously High"
        );
        let below = steps("Below", Some(2.0), 360);
        let below_step = &below["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(below_step["metricMonitor"]["rollingTime"], "Past 12 Hours");
        let below_criteria =
            &below_step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        assert_eq!(
            below_criteria[0]["value"]["filters"][0]["filterType"],
            "Less Than"
        );
        assert_eq!(
            below_criteria[1]["value"]["filters"][0]["filterType"],
            "Greater Than Or Equal To"
        );
        assert_eq!(
            below_criteria[0]["value"]["name"],
            "Orders have a total is below 2"
        );
        assert_eq!(describe_condition("Above", None), "is above null");
    }
}
