//! The monitor Data Observability makes for something it measures once in a while - a data
//! product's late tables, a reconciliation's drift, a Power BI tool's failed refreshes - and the
//! records it keeps of it (the shape `DataProductMonitorStep.ts`,
//! `DataReconciliationMonitorStep.ts` and `DataBiRefreshMonitorStep.ts` share, at `9d77202ce4e`).
//!
//! A Metrics monitor over one metric, filtered on the thing's id: unhealthy - with an alert, and
//! an incident where it says so, both resolving on their own - as soon as a reading in the window
//! is above zero, since a reading is an event; healthy again once every reading in the window is
//! zero.

use crate::data_observability::read_scope::db;
use crate::data_observability::record_monitor::MonitorTexts;
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What an event monitor's step is built from.
#[derive(Debug, Clone)]
pub struct EventMonitorStep<'a> {
    /// The alias the query and the criteria share.
    pub metric_alias: &'a str,
    /// The metric read.
    pub metric_name: &'a str,
    /// The attribute the metric is filtered on, and its value: the thing's id.
    pub attribute: (&'a str, &'a str),
    /// The attributes whose values have an alert each; none where the thing has one alert.
    pub one_alert_per: &'a [&'a str],
    /// The window read.
    pub rolling_time: &'a str,
    /// The status while unhealthy, and the healthy one.
    pub unhealthy_status_id: &'a str,
    pub online_status_id: &'a str,
    /// The incident's and the alert's severities.
    pub incident_severity_id: &'a str,
    pub alert_severity_id: &'a str,
    /// Whether it opens an incident beside the alert, or leaves that switch to people.
    pub opens_incident: bool,
    /// What the monitor says of the thing.
    pub texts: MonitorTexts,
}

fn object_id(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

/// One comparison of the metric with zero (`buildFilters`).
fn filter(alias: &str, filter_type: &str, aggregation: &str) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "metricMonitorOptions": {
            "metricAggregationType": aggregation,
            "metricAlias": alias,
        },
        "value": 0,
    })
}

/// The monitor's steps, as `MonitorSteps` writes them, with the ids `new_id` makes.
pub fn build_event_monitor_steps(
    args: &EventMonitorStep<'_>,
    mut new_id: impl FnMut() -> String,
) -> Value {
    let step_id = new_id();
    let (unhealthy_id, incident_id, alert_id) = (new_id(), new_id(), new_id());
    let texts = &args.texts;
    // A reading is an event: one above zero is enough.
    let unhealthy = json!({
        "id": unhealthy_id,
        "monitorStatusId": args.unhealthy_status_id,
        "filterCondition": "Any",
        "filters": [filter(args.metric_alias, "Greater Than", "Any Value")],
        "incidents": [{
            "title": texts.incident_title,
            "description": texts.incident_description,
            "incidentSeverityId": object_id(args.incident_severity_id),
            "autoResolveIncident": true,
            "id": incident_id,
            "onCallPolicyIds": [],
        }],
        "alerts": [{
            "title": texts.incident_title,
            "description": texts.incident_description,
            "alertSeverityId": object_id(args.alert_severity_id),
            "autoResolveAlert": true,
            "id": alert_id,
            "onCallPolicyIds": [],
        }],
        "changeMonitorStatus": true,
        "createIncidents": args.opens_incident,
        "createAlerts": true,
        "name": texts.criteria_name,
        "description": texts.criteria_description,
    });
    // Healthy once the whole window reads zero.
    let healthy = json!({
        "id": new_id(),
        "monitorStatusId": args.online_status_id,
        "filterCondition": "Any",
        "filters": [filter(args.metric_alias, "Less Than Or Equal To", "All Values")],
        "incidents": [],
        "alerts": [],
        "changeMonitorStatus": true,
        "createIncidents": false,
        "createAlerts": false,
        "name": "Healthy",
        "description": "Criteria for healthy state.",
    });
    let (attribute, value) = args.attribute;
    let mut attributes = Map::new();
    attributes.insert(attribute.to_string(), json!(value));
    let mut query = json!({
        "filterData": {
            "metricName": args.metric_name,
            "attributes": Value::Object(attributes),
            "aggegationType": "Max",
            "aggregateBy": {},
        },
    });
    if !args.one_alert_per.is_empty() {
        query["groupByAttributeKeys"] = json!(args.one_alert_per);
    }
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
                "rollingTime": args.rolling_time,
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": {
                            "metricVariable": args.metric_alias,
                            "title": texts.query_title,
                            "description": texts.query_description,
                            "legend": texts.legend,
                            "legendUnit": "",
                        },
                        "metricQueryData": query,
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
            "defaultMonitorStatusId": args.online_status_id,
        },
    })
}

/// The misc data of a write whose name OneUptime picked: numbered, not refused, if it is taken.
pub fn numbers_taken_name() -> Map<String, Value> {
    Map::from_iter([(NUMBERS_TAKEN_NAME_KEY.to_string(), Value::Bool(true))])
}

/// The record of `table_name` that `id` names in the project, unless someone deleted it on its
/// own page.
pub async fn live_record(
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

/// The id of the record a create made.
pub fn created_id(record: &Map<String, Value>, what: &str) -> Result<Uuid, DbError> {
    record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DbError::Database(format!("The {what} was created without an id.")))
}
