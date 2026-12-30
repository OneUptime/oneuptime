//! A Power BI tool's alerts on failed refreshes: one monitor, kept in step (Node's
//! `Bi/DataBiRefreshAlerts.ts` and `Types/Monitor/DataBiRefreshMonitorStep.ts`, at `9d77202ce4e`).
//!
//! When a Power BI tool says to alert on failed refreshes, it has one Metrics monitor over its
//! datasets' `oneuptime.data.bi.refresh_failed`: one alert per dataset whose refresh failed,
//! resolved once a later refresh completes. When it stops saying so, the monitor goes. The
//! monitor is made, changed and removed as the person who saved the tool, with their own
//! permissions, and is an ordinary monitor from then on: saving the tool again brings the
//! monitor's name, and the texts nobody has changed, in step with the tool's name.

use crate::data_observability::bi_refresh_check::{
    CONNECTION_ID_ATTRIBUTE, DATASET_NAME_ATTRIBUTE, POWER_BI, REFRESH_FAILED_METRIC,
    WORKSPACE_ATTRIBUTE,
};
use crate::data_observability::check_alerts::{read_project_seed_or, ProjectSeed};
use crate::data_observability::event_monitor::{build_event_monitor_steps, EventMonitorStep};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::read_scope::{db, table};
use crate::data_observability::record_monitor::{
    left_as_it_is, make_monitor, LiveMonitor, MonitorTexts, NewMonitor, RecordSays,
};
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The longest monitor name made.
const MAX_MONITOR_NAME_LENGTH: usize = 100;
/// The alias the query and the criteria share.
const METRIC_ALIAS: &str = "refresh_failed";
/// What a tool that is not the project's answers.
pub const BI_TOOL_NOT_FOUND: &str = "No such BI tool in this project.";
/// What a refresh alert asks of a project that lacks one of its monitor's records.
pub const MISSING_SEED_MESSAGE: &str = "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the BI tool again.";

/// `getDataBiRefreshMonitorName`: the tool's name, and what the monitor watches.
pub fn bi_refresh_monitor_name(tool_name: &str) -> String {
    let tool = if tool_name.is_empty() {
        POWER_BI
    } else {
        tool_name
    };
    clamp_utf16(
        &format!("{tool} - Failed Refreshes"),
        MAX_MONITOR_NAME_LENGTH,
    )
    .into_owned()
}

/// What the monitor of a tool says.
fn bi_refresh_texts(tool_name: &str) -> MonitorTexts {
    MonitorTexts {
        query_title: format!("Failed refreshes - {tool_name}"),
        query_description: format!("The datasets of {tool_name} whose last refresh failed."),
        legend: tool_name.to_string(),
        incident_title: format!("[Data] Power BI Refresh Failed - {tool_name}"),
        incident_description: format!(
            "The last refresh of a dataset of {tool_name} failed or was cancelled, so the reports and dashboards built on it show the data of its last completed refresh. BI Dashboards in Data Observability shows the refresh's error. This resolves once a later refresh completes."
        ),
        criteria_name: "A dataset's refresh failed".to_string(),
        criteria_description:
            "Triggers when a check finds a dataset whose last refresh failed or was cancelled."
                .to_string(),
    }
}

/// What a tool says of its monitor. It decides neither how far back the monitor reads nor how
/// many failed refreshes are too many, so a save leaves both alone.
pub(in crate::data_observability) fn bi_refresh_says<'a>(
    connection_id: &'a str,
    tool_name: &str,
) -> RecordSays<'a> {
    RecordSays {
        metric_name: REFRESH_FAILED_METRIC,
        attribute: (CONNECTION_ID_ATTRIBUTE, connection_id),
        rolling_time: None,
        condition: None,
        texts: bi_refresh_texts(tool_name),
        texts_for: Box::new(bi_refresh_texts),
    }
}

/// `buildDataBiRefreshMonitorStep`, as `MonitorSteps` writes it, with the ids `new_id` makes: a
/// Metrics monitor over the tool's datasets, grouped by dataset and workspace, so one monitor
/// watches every dataset - one published next week too - and opens one alert per dataset whose
/// refresh failed. An alert, not an incident: it tells the team without publishing to a status
/// page, the incident one switch away on the monitor. Each dataset is checked every five minutes,
/// so the ten-minute window holds two checks.
pub fn build_bi_refresh_monitor_steps(
    connection_id: &str,
    tool_name: &str,
    seed: &ProjectSeed,
    new_id: impl FnMut() -> String,
) -> Value {
    build_event_monitor_steps(
        &EventMonitorStep {
            metric_alias: METRIC_ALIAS,
            metric_name: REFRESH_FAILED_METRIC,
            attribute: (CONNECTION_ID_ATTRIBUTE, connection_id),
            one_alert_per: &[DATASET_NAME_ATTRIBUTE, WORKSPACE_ATTRIBUTE],
            rolling_time: "Past 10 Minutes",
            unhealthy_status_id: &seed.offline_monitor_status_id,
            online_status_id: &seed.online_monitor_status_id,
            incident_severity_id: &seed.incident_severity_id,
            alert_severity_id: &seed.alert_severity_id,
            opens_incident: false,
            texts: bi_refresh_texts(tool_name),
        },
        new_id,
    )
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

/// `DataBiRefreshAlerts.sync`: the tool's monitor made, brought in step or removed as the tool
/// says, as the caller, who needs their own permission for each. Answers the monitor kept, if any.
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
    let Some((name, tool, alerts, kept)) = found else {
        return Err(DbError::BadData(BI_TOOL_NOT_FOUND.to_string()));
    };
    let live = LiveMonitor::read(pool, project_id, kept).await?;
    if tool.as_deref() != Some(POWER_BI) || alerts != Some(true) {
        if let Some(monitor) = live {
            monitor.remove(service, props).await?;
        }
        if kept.is_some() {
            keep_monitor_id(service, connection_id, None).await?;
        }
        return Ok(None);
    }
    let name = name
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| POWER_BI.to_string());
    let monitor_name = bi_refresh_monitor_name(&name);
    let id_text = connection_id.to_string();
    if let Some(monitor) = live {
        let says = bi_refresh_says(&id_text, &name);
        if !monitor.follow(service, &monitor_name, &says, props).await? {
            return Err(left_as_it_is("BI tool"));
        }
        return Ok(Some(monitor.id));
    }
    let seed = read_project_seed_or(pool, project_id, MISSING_SEED_MESSAGE).await?;
    let monitor = NewMonitor {
        name: monitor_name,
        description: format!(
            "Opens an alert for each dataset of the Power BI tool \"{name}\" whose last refresh failed or was cancelled, and resolves it once a later refresh completes. From Data Observability."
        ),
        steps: build_bi_refresh_monitor_steps(&id_text, &name, &seed, || {
            Uuid::new_v4().to_string()
        }),
    };
    let monitor_id = make_monitor(service, project_id, monitor, props).await?;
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
