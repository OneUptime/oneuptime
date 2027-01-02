//! One failure of an OpenStack cloud opens one incident: a new monitor that is one of the alerts
//! OneUptime recommends for a cloud waits for the alerts on what it stands on (#17286).

use crate::support::{TestResult, World};
use ou_db_pg::testing::UnreadableRows;
use ou_model_hooks::link_older_monitors;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The steps of four alerts, as the Dashboard sends them. The others wait for the first.
const STEPS: &str = include_str!("../fixtures/openstack_alert_steps.json");
const RABBITMQ_DOWN: &str = "openstack-rabbitmq-down";
const COMPUTE_DOWN: &str = "openstack-compute-service-down";
/// A monitor of the cloud's logs.
const CONNECTION_LOST: &str = "openstack-rabbitmq-connection-lost";
/// An alert that waited for nothing at first.
const LOAD_BALANCERS_DOWN: &str = "openstack-load-balancer-api-down";

impl World {
    async fn monitor_status(&self) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(r#"SELECT "_id" FROM "MonitorStatus""#)
            .fetch_one(&self.pool)
            .await?)
    }

    /// The monitor of an alert on `cloud`, whose step `change` makes another one.
    async fn alert_on(
        &self,
        (alert, cloud): (&str, &str),
        change: impl FnOnce(&mut Value),
    ) -> TestResult<Uuid> {
        let status = self.monitor_status().await?;
        let steps = STEPS.replace("{{cloud}}", cloud);
        let steps: Value = serde_json::from_str(&steps.replace("{{status}}", &status.to_string()))?;
        let monitor_type = if alert == CONNECTION_LOST {
            "Logs"
        } else {
            "OpenStack"
        };
        let mut monitor = json!({
            "name": format!("{cloud} - {alert}"),
            "monitorType": monitor_type,
            "monitorSteps": {"_type": "MonitorSteps", "value": {
                "monitorStepsInstanceArray": [steps[alert]],
                "defaultMonitorStatusId": status,
            }},
        });
        change(&mut monitor);
        Ok(self.create("Monitor", monitor, &self.as_api_key()).await?)
    }

    /// What `monitor` waits for.
    async fn waits_for(&self, monitor: Uuid) -> TestResult<BTreeSet<Uuid>> {
        let sql = r#"SELECT "dependsOnMonitorId" FROM "MonitorDependency" WHERE "monitorId" = $1"#;
        let waits_for: Vec<Uuid> = sqlx::query_scalar(sql)
            .bind(monitor)
            .fetch_all(&self.pool)
            .await?;
        Ok(waits_for.into_iter().collect())
    }
}

fn as_it_is(_: &mut Value) {}

/// The monitors an entry of the audit log says a monitor waits for.
fn names_of(told: &Map<String, Value>) -> BTreeSet<String> {
    let monitors = told.get("dependsOnMonitors").and_then(Value::as_array);
    let names = monitors
        .into_iter()
        .flatten()
        .map(|monitor| &monitor["name"]);
    names.filter_map(Value::as_str).map(String::from).collect()
}

#[tokio::test]
async fn a_clouds_alerts_wait_for_what_they_stand_on_whichever_is_made_first() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let nothing = BTreeSet::new;

    // What they stand on first.
    let rabbitmq = world.alert_on((RABBITMQ_DOWN, "ops"), as_it_is).await?;
    let compute = world.alert_on((COMPUTE_DOWN, "ops"), as_it_is).await?;
    let logs = world.alert_on((CONNECTION_LOST, "ops"), as_it_is).await?;
    assert_eq!(world.waits_for(rabbitmq).await?, nothing());
    assert_eq!(world.waits_for(compute).await?, BTreeSet::from([rabbitmq]));
    assert_eq!(world.waits_for(logs).await?, BTreeSet::from([rabbitmq]));

    // Last, on another cloud. One waits for a monitor of the team's own choice too.
    let website = json!({
        "name": "Website",
        "slug": "website",
        "monitorType": "Manual",
        "currentMonitorStatusId": world.monitor_status().await?,
    });
    let website = world.insert("Monitor", website).await?;
    let waits_for_website = |monitor: &mut Value| {
        monitor["dependsOnMonitors"] = json!([{"_id": website}]);
    };
    let compute_of_lab = world
        .alert_on((COMPUTE_DOWN, "lab"), waits_for_website)
        .await?;
    let logs_of_lab = world.alert_on((CONNECTION_LOST, "lab"), as_it_is).await?;
    assert_eq!(world.waits_for(logs_of_lab).await?, nothing());
    let rabbitmq_of_lab = world.alert_on((RABBITMQ_DOWN, "lab"), as_it_is).await?;
    let both = BTreeSet::from([website, rabbitmq_of_lab]);
    assert_eq!(world.waits_for(compute_of_lab).await?, both);
    let own = BTreeSet::from([rabbitmq_of_lab]);
    assert_eq!(world.waits_for(logs_of_lab).await?, own);
    assert_eq!(world.waits_for(compute).await?, BTreeSet::from([rabbitmq]));

    // The audit log says that they were changed, and which monitors each waits for now.
    let told: Vec<_> = world
        .audit
        .updates()
        .into_iter()
        .filter(|update| update.after.contains_key("dependsOnMonitors"))
        .collect();
    let changed: BTreeSet<String> = told
        .iter()
        .map(|update| update.event.record_id.clone())
        .collect();
    let linked = [compute, logs, compute_of_lab, logs_of_lab];
    let linked = BTreeSet::from(linked.map(|monitor| monitor.to_string()));
    assert_eq!(changed, linked);
    let told: Vec<_> = told
        .iter()
        .filter(|update| update.event.record_id == compute_of_lab.to_string())
        .map(|update| [names_of(&update.before), names_of(&update.after)])
        .collect();
    let website = "Website".to_string();
    let rabbitmq = format!("lab - {RABBITMQ_DOWN}");
    let now = BTreeSet::from([website.clone(), rabbitmq]);
    assert_eq!(told, [[BTreeSet::from([website]), now]]);
    Ok(())
}

/// The alerts on some services came to the list later. Their monitors that were there before are
/// linked once, and a link that a person took off another one stays off (#18690).
#[tokio::test]
async fn an_older_monitor_of_an_alert_that_was_listed_later_is_linked_too() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let mut clouds = Vec::new();
    for cloud in ["ops", "lab"] {
        let rabbitmq = world.alert_on((RABBITMQ_DOWN, cloud), as_it_is).await?;
        let compute = world.alert_on((COMPUTE_DOWN, cloud), as_it_is).await?;
        let balancers = world
            .alert_on((LOAD_BALANCERS_DOWN, cloud), as_it_is)
            .await?;
        let waits_for = world.waits_for(balancers).await?;
        assert_eq!(waits_for, BTreeSet::from([rabbitmq]));
        clouds.push((rabbitmq, compute, balancers));
    }
    sqlx::query(r#"DELETE FROM "MonitorDependency""#)
        .execute(&world.pool)
        .await?;
    // Three of the four projects beside it have monitors that can be read.
    let unreadable = UnreadableRows::beside(&world.pool).await?;
    for _ in 0..2 {
        assert_eq!(link_older_monitors(&world.pool, &world.svc).await?, 8);
    }
    assert_eq!(unreadable.lost(&world.pool).await?, Vec::<String>::new());
    for (rabbitmq, compute, balancers) in clouds {
        let waits_for = world.waits_for(balancers).await?;
        assert_eq!(waits_for, BTreeSet::from([rabbitmq]));
        assert_eq!(world.waits_for(compute).await?, BTreeSet::new());
    }
    Ok(())
}

#[tokio::test]
async fn only_a_new_monitor_that_is_still_the_alert_is_linked() -> TestResult {
    let world = ou_testkit::or_skip!(World::with_monitors().await?);
    let nothing = BTreeSet::new;
    let compute = world.alert_on((COMPUTE_DOWN, "ops"), as_it_is).await?;

    // It waits for the one that would wait for it, so neither would ever speak.
    let waits_for_compute = |monitor: &mut Value| {
        monitor["dependsOnMonitors"] = json!([{"_id": compute}]);
    };
    let rabbitmq = world
        .alert_on((RABBITMQ_DOWN, "ops"), waits_for_compute)
        .await?;
    assert_eq!(world.waits_for(rabbitmq).await?, BTreeSet::from([compute]));
    assert_eq!(world.waits_for(compute).await?, nothing());

    // With a threshold of its own.
    let changed = |monitor: &mut Value| {
        let step = &mut monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"];
        let criteria = &mut step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0];
        criteria["value"]["filters"][0]["value"] = json!(3);
    };
    let changed = world.alert_on((COMPUTE_DOWN, "ops"), changed).await?;
    assert_eq!(world.waits_for(changed).await?, nothing());

    // A person takes a link off, and saves the monitor again.
    let logs = world.alert_on((CONNECTION_LOST, "ops"), as_it_is).await?;
    assert_eq!(world.waits_for(logs).await?, BTreeSet::from([rabbitmq]));
    let steps = world.stored("Monitor", "monitorSteps", &[logs]).await?;
    for change in [
        json!({"dependsOnMonitors": []}),
        json!({"name": "Lost its bus", "monitorSteps": steps[0]}),
    ] {
        let key = world.as_api_key();
        world.update("Monitor", &[logs], change, &key).await?;
        assert_eq!(world.waits_for(logs).await?, nothing());
    }

    // A monitor that cannot be linked is made all the same.
    sqlx::query(r#"DROP TABLE "MonitorDependency""#)
        .execute(&world.pool)
        .await?;
    world.alert_on((COMPUTE_DOWN, "ops"), as_it_is).await?;
    Ok(())
}
