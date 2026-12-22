//! A Power BI tool's alerts on failed refreshes: one monitor, kept in step (Node's
//! `Bi/DataBiRefreshAlerts.ts` and `Types/Monitor/DataBiRefreshMonitorStep.ts`, at `9d77202ce4e`).
//!
//! When a Power BI tool says to alert on failed refreshes, it has one Metrics monitor over its
//! datasets' `oneuptime.data.bi.refresh_failed`: one alert per dataset whose refresh failed,
//! resolved once a later refresh completes. When it stops saying so, the monitor goes. The
//! monitor is made and removed as the person who saved the tool, with their own permissions, and
//! is an ordinary monitor from then on; saving the tool again renames it with the tool and changes
//! nothing else.

use crate::data_observability::bi_refresh_check::{
    CONNECTION_ID_ATTRIBUTE, DATASET_NAME_ATTRIBUTE, POWER_BI, REFRESH_FAILED_METRIC,
    WORKSPACE_ATTRIBUTE,
};
use crate::data_observability::check_alerts::{read_project_seed_or, ProjectSeed};
use crate::data_observability::event_monitor::{created_id, numbers_taken_name};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::read_scope::{db, table};
use ou_db_pg::{CreateBy, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The longest monitor name made.
const MAX_MONITOR_NAME_LENGTH: usize = 100;
/// The alias the query and the criteria share.
const METRIC_ALIAS: &str = "refresh_failed";
/// What a refresh alert asks of a project that lacks one of its monitor's records.
const MISSING_SEED: &str = "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the BI tool again.";

/// `getDataBiRefreshMonitorName`: the tool's name, and what the monitor watches.
pub fn bi_refresh_monitor_name(tool_name: &str) -> String {
    let tool = if tool_name.is_empty() {
        "Power BI"
    } else {
        tool_name
    };
    clamp_utf16(
        &format!("{tool} - Failed Refreshes"),
        MAX_MONITOR_NAME_LENGTH,
    )
    .into_owned()
}

fn object_id(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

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

/// `buildDataBiRefreshMonitorStep`, as `MonitorSteps` writes it, with the ids `new_id` makes: a
/// Metrics monitor over the tool's datasets, grouped by dataset and workspace, so one monitor
/// watches every dataset - one published next week too - and opens one alert per dataset whose
/// refresh failed. Each is checked every five minutes, so the ten-minute window holds two checks.
pub fn build_bi_refresh_monitor_steps(
    connection_id: &str,
    tool_name: &str,
    seed: &ProjectSeed,
    mut new_id: impl FnMut() -> String,
) -> Value {
    let step_id = new_id();
    let (unhealthy_id, incident_id, alert_id) = (new_id(), new_id(), new_id());
    let title = format!("[Data] Power BI Refresh Failed - {tool_name}");
    let description = format!(
        "The last refresh of a dataset of {tool_name} failed or was cancelled, so the reports and dashboards built on it show the data of its last completed refresh. BI Dashboards in Data Observability shows the refresh's error. This resolves once a later refresh completes."
    );
    // A check is an event: one that finds the dataset failing is enough. An alert, not an
    // incident: it tells the team without publishing to a status page, the incident one switch
    // away on the monitor.
    let unhealthy = json!({
        "id": unhealthy_id,
        "monitorStatusId": seed.offline_monitor_status_id,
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
        "createIncidents": false,
        "createAlerts": true,
        "name": "A dataset's refresh failed",
        "description": "Triggers when a check finds a dataset whose last refresh failed or was cancelled.",
    });
    // Healthy once every check of the window finds it completed.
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
    attributes.insert(CONNECTION_ID_ATTRIBUTE.to_string(), json!(connection_id));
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
                            "title": format!("Failed refreshes - {tool_name}"),
                            "description": format!("The datasets of {tool_name} whose last refresh failed."),
                            "legend": tool_name,
                            "legendUnit": "",
                        },
                        "metricQueryData": {
                            "filterData": {
                                "metricName": REFRESH_FAILED_METRIC,
                                "attributes": Value::Object(attributes),
                                "aggegationType": "Max",
                                "aggregateBy": {},
                            },
                            "groupByAttributeKeys": [DATASET_NAME_ATTRIBUTE, WORKSPACE_ATTRIBUTE],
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

/// The BI tool, as its refresh alert reads it.
struct Connection {
    name: String,
    tool: Option<String>,
    alerts_on_failed_refreshes: bool,
    refresh_monitor_id: Option<Uuid>,
}

async fn keep_monitor_id(
    service: &PgService,
    connection_id: Uuid,
    monitor_id: Option<Uuid>,
) -> Result<(), DbError> {
    let data = Map::from_iter([(
        "refreshMonitorId".to_string(),
        monitor_id.map_or(Value::Null, |id| json!(id.to_string())),
    )]);
    service
        .update_columns_by_id_without_hooks(table("DataBiConnection")?, connection_id, data)
        .await?;
    Ok(())
}

/// `DataBiRefreshAlerts.sync`: the tool's monitor made, renamed or removed as the tool says, as
/// the caller, who needs their own permission for each. Answers the monitor kept, if any.
pub async fn sync_bi_refresh_alert(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    props: &InteractionProps,
) -> Result<Option<Uuid>, DbError> {
    type Columns = (Option<String>, Option<String>, Option<bool>, Option<Uuid>);
    let found: Option<Columns> = sqlx::query_as(
        r#"SELECT "name", "tool", "alertOnFailedRefreshes", "refreshMonitorId" FROM "DataBiConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some((name, tool, alerts, monitor)) = found else {
        return Err(DbError::BadData(
            "No such BI tool in this project.".to_string(),
        ));
    };
    let connection = Connection {
        name: name.unwrap_or_default(),
        tool,
        alerts_on_failed_refreshes: alerts == Some(true),
        refresh_monitor_id: monitor,
    };
    // The tool's monitor, unless someone deleted it on the Monitors page.
    let live: Option<(Uuid, Option<String>)> = match connection.refresh_monitor_id {
        Some(id) => sqlx::query_as(
            r#"SELECT "_id", "name" FROM "Monitor"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(db)?,
        None => None,
    };
    let monitors = table("Monitor")?;
    if connection.tool.as_deref() != Some(POWER_BI) || !connection.alerts_on_failed_refreshes {
        if let Some((monitor_id, _)) = live {
            let query = Map::from_iter([
                ("_id".to_string(), json!(monitor_id.to_string())),
                ("projectId".to_string(), json!(project_id.to_string())),
            ]);
            let mut delete_by = DeleteBy::new(query, props.clone());
            delete_by.limit = 1;
            service.delete_by(monitors, delete_by).await?;
        }
        if connection.refresh_monitor_id.is_some() {
            keep_monitor_id(service, connection_id, None).await?;
        }
        return Ok(None);
    }
    let monitor_name = bi_refresh_monitor_name(&connection.name);
    if let Some((monitor_id, live_name)) = live {
        if live_name.as_deref() != Some(monitor_name.as_str()) {
            let data = Map::from_iter([("name".to_string(), json!(monitor_name))]);
            let mut update_by = UpdateBy::by_id(monitor_id, data, props.clone());
            // A name OneUptime picked: numbered, not refused, if it is taken.
            update_by.misc_data_props = numbers_taken_name();
            service.update_by(monitors, update_by).await?;
        }
        return Ok(Some(monitor_id));
    }
    let seed = read_project_seed_or(pool, project_id, MISSING_SEED).await?;
    let tool_name = if connection.name.is_empty() {
        "Power BI"
    } else {
        connection.name.as_str()
    };
    let steps =
        build_bi_refresh_monitor_steps(&connection_id.to_string(), tool_name, &seed, || {
            Uuid::new_v4().to_string()
        });
    let description = format!(
        "Opens an alert for each dataset of the Power BI tool \"{}\" whose last refresh failed or was cancelled, and resolves it once a later refresh completes. From Data Observability.",
        connection.name
    );
    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("name".to_string(), json!(monitor_name)),
        ("description".to_string(), json!(description)),
        ("monitorType".to_string(), json!("Metrics")),
        ("monitorSteps".to_string(), steps),
    ]);
    let mut create_by = CreateBy::new(data, props.clone());
    create_by.misc_data_props = numbers_taken_name();
    let created = service.create_with(monitors, create_by).await?;
    let monitor_id = created_id(&created.record, "monitor")?;
    keep_monitor_id(service, connection_id, Some(monitor_id)).await?;
    Ok(Some(monitor_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_monitor_is_named_for_its_tool_within_what_a_name_holds() {
        assert_eq!(
            bi_refresh_monitor_name("Finance"),
            "Finance - Failed Refreshes"
        );
        assert_eq!(bi_refresh_monitor_name(""), "Power BI - Failed Refreshes");
        assert_eq!(bi_refresh_monitor_name(&"x".repeat(200)).len(), 100);
    }

    #[test]
    fn the_step_watches_every_dataset_of_the_tool_one_alert_each() {
        let seed = ProjectSeed {
            online_monitor_status_id: "online".to_string(),
            offline_monitor_status_id: "offline".to_string(),
            incident_severity_id: "incident".to_string(),
            alert_severity_id: "alert".to_string(),
        };
        let mut ids = 0;
        let steps = build_bi_refresh_monitor_steps("tool", "Finance", &seed, || {
            ids += 1;
            format!("id-{ids}")
        });
        let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["metricMonitor"]["rollingTime"], "Past 10 Minutes");
        let query =
            &step["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]["metricQueryData"];
        assert_eq!(query["filterData"]["metricName"], REFRESH_FAILED_METRIC);
        assert_eq!(
            query["filterData"]["attributes"][CONNECTION_ID_ATTRIBUTE],
            "tool"
        );
        assert_eq!(
            query["groupByAttributeKeys"],
            json!([DATASET_NAME_ATTRIBUTE, WORKSPACE_ATTRIBUTE])
        );
        let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        assert_eq!(criteria[0]["value"]["createIncidents"], false);
        assert_eq!(criteria[0]["value"]["createAlerts"], true);
        assert_eq!(
            criteria[0]["value"]["alerts"][0]["title"],
            "[Data] Power BI Refresh Failed - Finance"
        );
        assert_eq!(criteria[1]["value"]["monitorStatusId"], "online");
        assert_eq!(steps["value"]["defaultMonitorStatusId"], "online");
    }
}
