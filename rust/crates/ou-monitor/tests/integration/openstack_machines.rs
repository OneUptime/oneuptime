//! The OpenStack alerts on a part of the network that goes away from a machine judge the machines
//! that have had that part.

use crate::anomalies::Project;
use crate::complete_monitoring::steps_of_template;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::Evaluation;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The three alerts, as Node's templates write them.
const MACHINE_ALERTS: &str = include_str!("../fixtures/openstack_machine_alerts.json");

/// An alert that a part of a machine is gone while the rest of it answers.
struct MachineAlert {
    id: &'static str,
    /// The metric that only the part sends.
    of_the_part: &'static str,
    /// The metric of what says that the part should be there.
    of_the_rest: &'static str,
    /// When the part was last there, as the inventory of the cloud calls it.
    seen_at: &'static str,
}

const ALERTS: [MachineAlert; 3] = [
    MachineAlert {
        id: "openstack-ovn-controller-not-running",
        of_the_part: "ovnc_rconn_queued",
        of_the_rest: "ovnc_encap_ip",
        seen_at: "ovnControllerSeenAt",
    },
    MachineAlert {
        id: "openstack-ovs-service-down",
        of_the_part: "ovs_memory_rules_total",
        of_the_rest: "up",
        seen_at: "ovsSeenAt",
    },
    MachineAlert {
        id: "openstack-ovs-database-not-read",
        of_the_part: "ovs_build_info",
        of_the_rest: "ovs_memory_rules_total",
        seen_at: "ovsDatabaseSeenAt",
    },
];

/// The machines of a cloud with their regions. One has nothing but databases, and never had any
/// of the parts.
const MACHINES: [(&str, Option<&str>); 4] = [
    ("net-1", Some("RegionOne")),
    ("net-2", Some("RegionOne")),
    ("net-3", None),
    (ONLY_DATABASES, Some("RegionOne")),
];
const ONLY_DATABASES: &str = "db-1";

impl MachineAlert {
    /// The steps of a monitor with this alert, for a cloud that is called like it.
    fn monitor_steps(&self, project: &Project) -> Result<Value, TestError> {
        let mut alerts: Value = serde_json::from_str(MACHINE_ALERTS)?;
        let mut alert = alerts[self.id].take();
        assert_eq!(alert["config"]["onlyWhereSeen"], self.seen_at);
        alert["config"]["cloudIdentifier"] = json!(self.id);
        Ok(steps_of_template(
            &project.seeded,
            "openstackMonitor",
            &alert,
        )?)
    }

    /// The cloud and what its inventory says of its machines.
    async fn list_machines(&self, project: &Project) -> TestResult {
        let cloud = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(cloud)
        .bind(project.seeded.project_id)
        .bind(self.id)
        .execute(&project.pool)
        .await?;
        for (machine, region) in MACHINES {
            let mut facts = json!({ "networkExporterSeenAt": project.now });
            if machine != ONLY_DATABASES {
                facts[self.seen_at] = json!(project.now);
            }
            sqlx::query(
                r#"INSERT INTO "OpenStackResource" (
                       "_id", "version", "projectId", "openStackCloudId", "kind", "externalId",
                       "name", "regionName", "facts", "lastSeenAt"
                   ) VALUES ($1, 1, $2, $3, 'ControlPlane', $4, $4, $5, $6, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project.seeded.project_id)
            .bind(cloud)
            .bind(machine)
            .bind(region)
            .bind(facts)
            .bind(project.now)
            .execute(&project.pool)
            .await?;
        }
        Ok(())
    }

    /// What the machines send in the twelve minutes before `at`, while the part is `stopped` on
    /// some of them.
    async fn send(&self, project: &Project, at: DateTime<Utc>, stopped: &[&str]) -> TestResult {
        let service = Uuid::new_v4();
        let mut rows = Vec::new();
        for (machine, region) in MACHINES {
            let mut attributes = json!({
                "resource.openstack.cloud.name": self.id,
                "openstack_dependency": "network",
                "openstack_exporter_host": machine,
            });
            if let Some(region) = region {
                attributes["openstack.region.name"] = json!(region);
            }
            let has_part = machine != ONLY_DATABASES && !stopped.contains(&machine);
            let mut metrics = vec!["up"];
            metrics.extend(Some(self.of_the_rest).filter(|metric| *metric != "up"));
            metrics.extend(has_part.then_some(self.of_the_part));
            for metric in metrics {
                rows.extend((0..24).map(|number| {
                    let gauge = json!({
                        "name": metric,
                        "metricPointType": "Gauge",
                        "value": 1.0,
                        "attributes": attributes,
                    });
                    let at = at - ChronoDuration::seconds(30 * number + 5);
                    project.row(service, "time", at, gauge)
                }));
            }
        }
        project.insert("MetricItemV3", &rows).await
    }
}

/// The machines whose incidents a check opened.
async fn machines_reported(
    project: &Project,
    judged: &Evaluation,
) -> Result<Vec<String>, TestError> {
    let machines = sqlx::query_scalar(
        r#"SELECT "seriesLabels" ->> 'openstack_exporter_host'
           FROM "Incident" WHERE "_id" = ANY($1) ORDER BY 1"#,
    );
    let machines = machines.bind(&judged.incidents_opened);
    Ok(machines.fetch_all(&project.pool).await?)
}

async fn save_steps(project: &Project, monitor: Uuid, steps: &Value) -> TestResult {
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(steps)
        .execute(&project.pool)
        .await?;
    Ok(())
}

/// A machine that only runs databases reads like one whose Open vSwitch stopped. It used to page
/// from the first check on, and the monitor was offline already when a part really went away.
#[tokio::test]
async fn a_machine_can_only_lose_what_it_has_had() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for alert in &ALERTS {
        alert.list_machines(&project).await?;
        let steps = alert.monitor_steps(&project)?;
        let online = steps["value"]["defaultMonitorStatusId"].as_str();

        // All is well. The monitor was judged by an earlier version, which knew no `onlyWhereSeen`.
        alert.send(&project, project.now, &[]).await?;
        let mut of_every_machine = steps.clone();
        let step = &mut of_every_machine["value"]["monitorStepsInstanceArray"][0]["value"];
        step["openstackMonitor"]["onlyWhereSeen"] = Value::Null;
        let monitor = project
            .monitor_with_steps(monitor_type::OPENSTACK, of_every_machine)
            .await?;
        let judged = project.judge(monitor, project.now).await?;
        let reported = machines_reported(&project, &judged).await?;
        assert_eq!(reported, [ONLY_DATABASES], "{}", alert.id);
        assert!(judged.status_changed_to.is_some(), "{}", alert.id);
        save_steps(&project, monitor, &steps).await?;
        let judged = project.judge(monitor, project.now).await?;
        assert_eq!(judged.incidents_opened.len(), 0, "{}", alert.id);
        assert_eq!(judged.incidents_resolved.len(), 1, "{}", alert.id);
        assert_eq!(judged.status_changed_to.as_deref(), online, "{}", alert.id);

        // The part stops on one machine.
        let stopped = project.now + ChronoDuration::minutes(20);
        alert.send(&project, stopped, &["net-1"]).await?;
        let judged = project.judge(monitor, stopped).await?;
        let reported = machines_reported(&project, &judged).await?;
        assert_eq!(reported, ["net-1"], "{}", alert.id);
        assert!(judged.status_changed_to.is_some(), "{}", alert.id);

        // The inventory cannot be read, so nobody knows which machines to judge.
        sqlx::query(r#"ALTER TABLE "OpenStackResource" RENAME TO "Away""#)
            .execute(&project.pool)
            .await?;
        assert!(project.judge(monitor, stopped).await.is_err());
        sqlx::query(r#"ALTER TABLE "Away" RENAME TO "OpenStackResource""#)
            .execute(&project.pool)
            .await?;

        // It stops on the machine without a region too, and then starts on both.
        let stopped = project.now + ChronoDuration::minutes(40);
        alert.send(&project, stopped, &["net-1", "net-3"]).await?;
        let judged = project.judge(monitor, stopped).await?;
        let reported = machines_reported(&project, &judged).await?;
        assert_eq!(reported, ["net-3"], "{}", alert.id);
        assert_eq!(judged.incidents_resolved.len(), 0, "{}", alert.id);
        let back = project.now + ChronoDuration::minutes(60);
        alert.send(&project, back, &[]).await?;
        let judged = project.judge(monitor, back).await?;
        assert_eq!(judged.incidents_resolved.len(), 2, "{}", alert.id);
        assert_eq!(judged.status_changed_to.as_deref(), online, "{}", alert.id);
    }
    Ok(())
}
