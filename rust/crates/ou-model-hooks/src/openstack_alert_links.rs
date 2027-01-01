//! Which of an OpenStack cloud's monitors wait for each other (`OpenStackMonitorDependencies`).
//!
//! When RabbitMQ stops, every worker and every API of the cloud fails with it, and each of their
//! monitors would open an incident of its own beside the one that says what happened. So a new
//! monitor that is one of the alerts OneUptime recommends for a cloud waits for the monitors of
//! what it stands on, and the monitors of what stands on it wait for it, whichever was made
//! first. These are the links of a monitor's Dependencies page, where a person can take one off:
//! only a new monitor is linked, so nothing puts it back. The older monitors of an alert that
//! came to the list later are linked once ([`link_older_monitors`]).
//!
//! An alert is known by what its monitor watches ([`step_fingerprint`]). Once somebody has
//! changed that, the monitor is not the alert any more.

use crate::monitor_fingerprint::step_fingerprint;
use crate::monitor_steps_identity::steps_in;
use crate::resource_rules::{database, table};
use ou_db_pg::{one_of_many, DbError, InteractionProps, PgService, StoredJson};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{FromRow, PgPool, Row};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use uuid::Uuid;

/// The types of the monitors that the alerts are.
const MONITOR_TYPES: [&str; 2] = ["OpenStack", "Logs"];

/// Where the step of each type names its cloud.
const CLOUD_PLACES: [&str; 2] = [
    "/openstackMonitor/cloudIdentifier",
    "/logMonitor/attributes/resource.openstack.cloud.name",
];

/// The list of the monitors that a monitor waits for.
const WAITS_FOR: &[&str] = &["dependsOnMonitors"];

/// The name of the cloud in the list of the alerts.
const ANY_CLOUD: &str = "{{cloud}}";

/// The alerts that waited for nothing at first.
const LISTED_LATER: [&str; 9] = [
    "openstack-bare-metal-conductor-down",
    "openstack-database-api-down",
    "openstack-dns-api-down",
    "openstack-key-manager-api-down",
    "openstack-load-balancer-api-down",
    "openstack-metric-api-down",
    "openstack-object-store-api-down",
    "openstack-share-service-down",
    "openstack-shared-file-systems-api-down",
];

/// How many monitors [`link_older_monitors`] reads at a time.
const MONITORS_AT_A_TIME: i64 = 500;

/// The alerts that wait for another one, or have others waiting for them: a list made from the
/// Dashboard's templates (`CHILDREN_OF_PARENT_TEMPLATE`), which a TypeScript test holds it to.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Alerts {
    /// What the monitor of each watches, on [`ANY_CLOUD`].
    watches: HashMap<String, Value>,
    waited_for_by: HashMap<String, BTreeSet<String>>,
}

static ALERTS: LazyLock<Alerts> = LazyLock::new(|| {
    serde_json::from_str(include_str!("openstack_alerts.json")).unwrap_or_default()
});

/// The alert that a monitor's step is, and the cloud it watches.
fn alert_of(step: &Map<String, Value>) -> Option<(&'static str, String)> {
    let mut step = Value::Object(step.clone());
    let place = CLOUD_PLACES
        .into_iter()
        .find(|place| step.pointer(place).is_some())?;
    let cloud = std::mem::replace(step.pointer_mut(place)?, json!(ANY_CLOUD));
    let cloud = cloud.as_str().filter(|cloud| !cloud.is_empty())?;
    let watches: Value = serde_json::from_str(&step_fingerprint(&step)?).ok()?;
    let mut alerts = ALERTS.watches.iter();
    let (alert, _) = alerts.find(|(_, watched)| **watched == watches)?;
    Some((alert.as_str(), cloud.to_string()))
}

/// Links a new monitor to the others of its cloud, when it is one of the alerts, and leaves the
/// links it has. It is made either way: what goes wrong is logged too.
pub(crate) async fn link_new_monitor(
    pool: &PgPool,
    service: &PgService,
    (project, monitor): (Uuid, Uuid),
    (monitor_type, steps): (&str, &Value),
) -> Result<(), DbError> {
    if !MONITOR_TYPES.contains(&monitor_type) {
        return Ok(());
    }
    let Some((alert, cloud)) = steps_in(steps).find_map(alert_of) else {
        return Ok(());
    };
    let linked = link(pool, service, (project, monitor), (alert, &cloud)).await;
    linked.inspect_err(|error| {
        tracing::warn!(
            %project, %monitor, %error,
            "Could not link a new monitor to its cloud's others"
        );
    })
}

/// Links the monitors that were made while their alerts waited for nothing yet, and says how many
/// there are. It runs once: after that a person may have taken a link off.
pub async fn link_older_monitors(pool: &PgPool, service: &PgService) -> Result<usize, DbError> {
    let (mut found, mut last) = (0, Uuid::nil());
    loop {
        let monitors = sqlx::query(
            r#"SELECT "_id", "projectId", "monitorSteps" FROM "Monitor"
               WHERE "_id" > $1 AND "monitorType" = 'OpenStack' AND "monitorSteps" IS NOT NULL
                 AND "deletedAt" IS NULL
               ORDER BY "_id" LIMIT $2"#,
        )
        .bind(last)
        .bind(MONITORS_AT_A_TIME)
        .fetch_all(pool)
        .await
        .map_err(|error| database(&error))?;
        if monitors.is_empty() {
            return Ok(found);
        }
        for row in &monitors {
            last = row.try_get("_id").map_err(|error| database(&error))?;
            let read = <(Uuid, Uuid, StoredJson)>::from_row(row);
            let Some((monitor, project, StoredJson(steps))) =
                one_of_many("monitor", Some(last), read)
            else {
                continue;
            };
            let alert = steps_in(&steps).find_map(alert_of);
            if let Some((alert, cloud)) = alert.filter(|(alert, _)| LISTED_LATER.contains(alert)) {
                link(pool, service, (project, monitor), (alert, &cloud)).await?;
                found += 1;
            }
        }
    }
}

async fn link(
    pool: &PgPool,
    service: &PgService,
    (project, monitor): (Uuid, Uuid),
    (alert, cloud): (&str, &str),
) -> Result<(), DbError> {
    let others = sqlx::query(
        r#"SELECT "_id", "monitorSteps" FROM "Monitor"
           WHERE "projectId" = $1 AND "_id" <> $2 AND "deletedAt" IS NULL
             AND "monitorType" = ANY($3)
             AND strpos("monitorSteps"::text, to_jsonb($4::text)::text) > 0
           ORDER BY "createdAt" DESC"#,
    )
    .bind(project)
    .bind(monitor)
    .bind(MONITOR_TYPES)
    .bind(cloud)
    .fetch_all(pool)
    .await
    .map_err(|error| database(&error))?;
    // The newest monitor of each alert.
    let mut monitors: HashMap<&str, Uuid> = HashMap::new();
    for row in &others {
        let other: Uuid = row.try_get("_id").map_err(|error| database(&error))?;
        let steps = one_of_many("monitor", Some(other), row.try_get("monitorSteps"));
        let Some(StoredJson(steps)) = steps else {
            continue;
        };
        for (its_alert, its_cloud) in steps_in(&steps).filter_map(alert_of) {
            if its_cloud == cloud {
                monitors.entry(its_alert).or_insert(other);
            }
        }
    }
    let waits_for: Vec<Uuid> = ALERTS
        .waited_for_by
        .iter()
        .filter(|(_, waiting)| waiting.contains(alert))
        .filter_map(|(parent, _)| monitors.get(parent.as_str()).copied())
        .collect();
    let waited_for_by: Vec<Uuid> = ALERTS
        .waited_for_by
        .get(alert)
        .into_iter()
        .flatten()
        .filter_map(|child| monitors.get(child.as_str()).copied())
        .collect();
    if waits_for.is_empty() && waited_for_by.is_empty() {
        return Ok(());
    }
    let (table, by) = (table("Monitor")?, InteractionProps::root());
    let linked: Vec<Uuid> = waited_for_by.iter().copied().chain([monitor]).collect();
    let mut before = service.rows_for_audit_log(table, &linked, WAITS_FOR).await;
    // One that the new monitor waits for already, as its client asked, cannot wait for it.
    let changed: BTreeSet<Uuid> = sqlx::query_scalar(
        r#"WITH RECURSIVE "waitedFor" AS (
               SELECT "dependsOnMonitorId" AS "id" FROM "MonitorDependency" WHERE "monitorId" = $1
               UNION
               SELECT "link"."dependsOnMonitorId" FROM "MonitorDependency" "link"
               JOIN "waitedFor" ON "link"."monitorId" = "waitedFor"."id"
           )
           INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId")
           SELECT $1::uuid, "parent" FROM UNNEST($2::uuid[]) AS "parent"
           UNION
           SELECT "child", $1::uuid FROM UNNEST($3::uuid[]) AS "child"
           WHERE "child" NOT IN (SELECT "id" FROM "waitedFor")
           ON CONFLICT DO NOTHING
           RETURNING "monitorId""#,
    )
    .bind(monitor)
    .bind(&waits_for)
    .bind(&waited_for_by)
    .fetch_all(pool)
    .await
    .map_err(|error| database(&error))?
    .into_iter()
    .collect();
    for monitor in changed {
        let waited_for = before.remove(&monitor);
        service
            .record_change_since(table, (monitor, project), waited_for, WAITS_FOR, &by)
            .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steps as the Dashboard sends them for four of the alerts.
    const STEPS: &str = include_str!("../tests/fixtures/openstack_alert_steps.json");

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_step_is_the_alert_whose_template_it_was_made_from() -> TestResult {
        let steps: HashMap<String, Value> = serde_json::from_str(&STEPS.replace(ANY_CLOUD, "ops"))?;
        assert_eq!(steps.len(), 4);
        for (alert, mut step) in steps {
            let step = step["value"].as_object_mut().ok_or("no step")?;
            assert_eq!(alert_of(step), Some((alert.as_str(), "ops".to_string())));

            let criteria = &mut step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
            criteria[0]["value"]["filters"][0]["value"] = json!(2);
            assert_eq!(alert_of(step), None, "{alert} with another threshold");
        }
        Ok(())
    }

    #[test]
    fn every_alert_that_waits_or_is_waited_for_is_known_by_what_it_watches() {
        let waiting = ALERTS.waited_for_by.values().flatten();
        let named: BTreeSet<&String> = waiting.chain(ALERTS.waited_for_by.keys()).collect();
        assert_eq!(named, ALERTS.watches.keys().collect());
        assert!(named.len() > 30);
        for alert in LISTED_LATER {
            let mut waiting = ALERTS.waited_for_by.values();
            assert!(waiting.any(|waiting| waiting.contains(alert)), "{alert}");
        }
    }
}
