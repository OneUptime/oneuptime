//! What the save of a monitor completes in its steps, whoever sends them: the resource a step
//! watches (#17367), how a metric that is the sum of its parts is read, and the days of the
//! hours a criteria is judged in (#17369).

use crate::support::{refusal, TestResult, World};
use ou_db_pg::DbError;
use ou_monitor_text::infrastructure::{InfrastructureType, INFRASTRUCTURE_TYPES, RESOURCE_ID};
use serde_json::{json, Value};
use uuid::Uuid;

/// A monitor's steps: one step with these settings, and the criteria.
fn step_with_criteria(mut settings: Value, criteria: &[Value]) -> Value {
    settings["monitorCriteria"] = json!({"_type": "MonitorCriteria", "value": {
        "monitorCriteriaInstanceArray": criteria,
    }});
    json!({"_type": "MonitorSteps", "value": {
        "monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": settings}],
    }})
}

fn one_step(settings: Value) -> Value {
    step_with_criteria(settings, &[])
}

impl World {
    /// The project, once it can have monitors.
    pub(crate) async fn with_monitors() -> TestResult<Option<Self>> {
        let Some(world) = Self::new().await? else {
            return Ok(None);
        };
        let status = json!({
            "name": "Operational", "slug": "operational", "color": "#2ab57d", "priority": 1,
            "isOperationalState": true,
        });
        world.insert("MonitorStatus", status).await?;
        Ok(Some(world))
    }

    /// A resource whose telemetry calls it `name`, in `project`.
    async fn add_resource(
        &self,
        kind: &InfrastructureType,
        name: &str,
        project: Uuid,
    ) -> TestResult<Uuid> {
        let mut row = json!({"name": name, "slug": Uuid::new_v4(), "projectId": project});
        row[kind.name_column] = json!(name);
        self.insert(kind.table, row).await
    }

    /// A monitor that an API key makes.
    pub(crate) async fn make_monitor(
        &self,
        monitor_type: &str,
        steps: Value,
    ) -> Result<Uuid, DbError> {
        let monitor = json!({
            "name": Uuid::new_v4(), "monitorType": monitor_type, "monitorSteps": steps,
        });
        self.create("Monitor", monitor, &self.as_api_key()).await
    }

    /// What the only step of `monitor` holds at `key`.
    async fn stored_in_step(&self, monitor: Uuid, key: &str) -> TestResult<Value> {
        let steps = self.stored("Monitor", "monitorSteps", &[monitor]).await?;
        Ok(steps[0]["value"]["monitorStepsInstanceArray"][0]["value"][key].clone())
    }
}

#[tokio::test]
async fn every_kind_of_infrastructure_is_tied_to_the_resource_its_step_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    for kind in &INFRASTRUCTURE_TYPES {
        let resource = world.add_resource(kind, "web-01", world.project).await?;
        // In other capitals than its telemetry says it, and as it was written.
        let mut settings = json!({kind.name_field: "Web-01", "rollingTime": "Past 5 Minutes"});
        let steps = one_step(json!({kind.settings: settings.clone()}));
        let monitor = world.make_monitor(kind.monitor_type, steps).await?;
        let watched = world.stored_in_step(monitor, kind.settings).await?;
        settings[RESOURCE_ID] = json!(resource);
        assert_eq!(watched, settings, "{}", kind.monitor_type);
    }
    Ok(())
}

/// A step keeps its cluster when somebody renames that, until it names another one. Its name
/// stays as it was written, except for a client that sends the id back.
#[tokio::test]
async fn a_monitor_follows_its_cluster_until_it_names_another() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let kind = InfrastructureType::of("Proxmox").ok_or("no Proxmox monitors")?;
    let add = |name, project| world.add_resource(kind, name, project);
    let prod = add("prod", world.project).await?;
    let staging = add("staging", world.project).await?;
    let gone = add("gone", world.project).await?;
    let other_project = world.add_project("Umbrella").await?;
    add("elsewhere", other_project).await?;

    let watch = |name: &str, id: Option<Uuid>| {
        let mut settings = json!({"clusterIdentifier": name, "rollingTime": "Past 5 Minutes"});
        if let Some(id) = id {
            settings[RESOURCE_ID] = json!(id);
        }
        settings
    };
    let monitor = one_step(json!({"proxmoxMonitor": watch(" PROD ", Some(gone))}));
    let monitor = world.make_monitor("Proxmox", monitor).await?;
    let watched = world.stored_in_step(monitor, "proxmoxMonitor").await?;
    assert_eq!(watched, watch(" PROD ", Some(prod)));

    // Somebody renames the cluster, and another one takes its old name.
    let key = world.as_api_key();
    let root = ou_db_pg::InteractionProps::root_no_hooks();
    let renamed = json!({"name": "prod-eu"});
    world.update(kind.table, &[prod], renamed, &root).await?;
    add("prod", world.project).await?;

    for (sent, stored) in [
        // Terraform sends its configuration again, which knows no id.
        (watch(" PROD ", None), watch(" PROD ", Some(prod))),
        // The Dashboard sends all it read.
        (watch(" PROD ", Some(prod)), watch("prod-eu", Some(prod))),
        // It leaves the old id in the step when another cluster is picked.
        (watch("Gone", Some(prod)), watch("Gone", Some(gone))),
        (watch("elsewhere", Some(gone)), watch("elsewhere", None)),
        (watch("nowhere", Some(gone)), watch("nowhere", None)),
        (watch("staging", None), watch("staging", Some(staging))),
        // All clusters.
        (watch("", Some(staging)), watch("", None)),
    ] {
        let steps = json!({"monitorSteps": one_step(json!({"proxmoxMonitor": sent.clone()}))});
        world.update("Monitor", &[monitor], steps, &key).await?;
        let watched = world.stored_in_step(monitor, "proxmoxMonitor").await?;
        assert_eq!(watched, stored, "{sent}");
    }

    // Two monitors moved by one write, before and after their cluster is deleted.
    let both = [
        monitor,
        world
            .make_monitor(
                "Proxmox",
                one_step(json!({"proxmoxMonitor": watch("", None)})),
            )
            .await?,
    ];
    let steps = json!({"monitorSteps": one_step(json!({"proxmoxMonitor": watch("gone", None)}))});
    for id in [Some(gone), None] {
        world.update("Monitor", &both, steps.clone(), &key).await?;
        for monitor in both {
            let watched = world.stored_in_step(monitor, "proxmoxMonitor").await?;
            assert_eq!(watched, watch("gone", id));
        }
        world.delete(kind.table, &[gone], &root).await?;
    }
    Ok(())
}

/// Forty dead letters in one of the twenty queues of a namespace are two in the average queue.
#[tokio::test]
async fn a_namespaces_query_that_names_no_aggregation_is_stored_with_the_sum() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let namespace =
        "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/orders";
    let query = |aggregation: Value| {
        let mut filter = json!({
            "metricName": "azure_deadletteredmessages_average",
            "attributes": {"azuremonitor.resource_id": namespace},
        });
        if !aggregation.is_null() {
            filter["aggegationType"] = aggregation;
        }
        json!({"metricQueryData": {"filterData": filter}})
    };
    let step = |queries: [Value; 2]| {
        let view = json!({"queryConfigs": queries, "formulaConfigs": []});
        json!({"rollingTime": "Past 5 Minutes", "metricViewConfig": view})
    };
    let sent = one_step(json!({"metricMonitor": step([query(Value::Null), query(json!("Avg"))])}));
    let stored = step([query(json!("Sum")), query(json!("Avg"))]);

    let monitor = world.make_monitor("Metrics", sent.clone()).await?;
    let on_create = world.stored_in_step(monitor, "metricMonitor").await?;
    assert_eq!(on_create, stored);
    let sent = json!({"monitorSteps": sent});
    let key = world.as_api_key();
    world.update("Monitor", &[monitor], sent, &key).await?;
    let on_update = world.stored_in_step(monitor, "metricMonitor").await?;
    assert_eq!(on_update, stored);
    Ok(())
}

/// The working day of 08:00 to 18:00 in Oslo on `date`, on the days the window names.
fn hours_on(date: &str, day: Option<&str>) -> Value {
    let at = |time| json!({"_type": "DateTime", "value": format!("{date}T{time}:00:00.000Z")});
    let mut window = json!({"startTime": at("07"), "endTime": at("17")});
    if let Some(day) = day {
        window["startDay"] = json!(day);
        window["endDay"] = json!(day);
    }
    json!({"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly", "dayRestrictionTimes": null,
        "weeklyRestrictionTimes": [window],
    }})
}

/// Steps with one criteria, which is judged in these hours.
fn judged_in(hours: Value) -> Value {
    let criteria = json!({"_type": "MonitorCriteriaInstance", "value": {
        "name": "Access point is unstable",
        "filterCondition": "All",
        "filters": [{"checkOn": "Is Online", "filterType": "False"}],
        "incidents": [], "alerts": [],
        "activeHours": hours, "activeHoursTimezone": "Europe/Oslo",
    }});
    step_with_criteria(json!({}), &[criteria])
}

/// A criteria that names Monday with a time on a Wednesday was judged on Wednesdays. A window
/// that the monitor or its template holds already is not judged again.
#[tokio::test]
async fn a_criterias_active_hours_are_on_the_days_they_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let key = world.as_api_key();
    let wrong = judged_in(hours_on("2026-01-07", Some("Monday")));
    let refused = "The active hours of criteria \"Access point is unstable\" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T07:00:00.000Z, a Wednesday in Europe/Oslo, the criteria's time zone, but its startDay is Monday. A window of active hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T07:00:00.000Z, or set its startDay to Wednesday.";
    let made = world.make_monitor("API", wrong.clone()).await;
    assert_eq!(refusal(made), refused);

    // A day that is left out is the one its time is on.
    let monitor = judged_in(hours_on("2026-01-07", None));
    let monitor = world.make_monitor("API", monitor).await?;
    let criteria = "/value/monitorCriteriaInstanceArray/0/value/activeHours";
    let hours = world.stored_in_step(monitor, "monitorCriteria").await?;
    let named = hours_on("2026-01-07", Some("Wednesday"));
    assert_eq!(hours.pointer(criteria), Some(&named));
    let update = json!({"monitorSteps": wrong});
    let written = world
        .update("Monitor", &[monitor], update.clone(), &key)
        .await;
    assert_eq!(refusal(written), refused);

    // From a template that was saved with it.
    let template = json!({
        "templateName": "Access point", "slug": "access-point", "monitorType": "API",
        "monitorSteps": wrong,
    });
    let template = world.insert("MonitorTemplate", template).await?;
    let held = json!({
        "name": "Lobby", "monitorType": "API", "monitorSteps": wrong,
        "monitorTemplateId": template,
    });
    let held = world.create("Monitor", held, &key).await?;
    let hours = world.stored_in_step(held, "monitorCriteria").await?;
    let wrong_hours = hours_on("2026-01-07", Some("Monday"));
    assert_eq!(hours.pointer(criteria), Some(&wrong_hours));

    // It holds it itself from then on, but no other monitor of the same write does.
    let mut alone = update.clone();
    alone["monitorTemplateId"] = Value::Null;
    world.update("Monitor", &[held], alone, &key).await?;
    world
        .update("Monitor", &[held], update.clone(), &key)
        .await?;
    let written = world
        .update("Monitor", &[held, monitor], update, &key)
        .await;
    assert_eq!(refusal(written), refused);
    Ok(())
}
