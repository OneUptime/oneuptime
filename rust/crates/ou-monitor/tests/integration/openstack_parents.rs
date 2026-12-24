//! A monitor on a cloud waits for the monitors it depends on where those speak for it: in the
//! region that is without its RabbitMQ, and for the few minutes its workers take to report again.

use crate::anomalies::Project;
use crate::complete_monitoring::steps_of_template;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The alerts on RabbitMQ and on the workers that wait for it, as Node's templates write them.
const TEMPLATES: &str = include_str!("../fixtures/openstack_rabbitmq_and_workers.json");
const CLOUD: &str = "cloud-1";

/// Two regions with one RabbitMQ and one worker each.
const REGIONS: [(&str, &str); 2] = [("RegionOne", "compute-1"), ("RegionTwo", "compute-7")];

/// A monitor made from one of the templates.
async fn monitor_of(project: &Project, template: &str) -> Result<Uuid, TestError> {
    let templates: Value = serde_json::from_str(TEMPLATES)?;
    let steps = steps_of_template(&project.seeded, "openstackMonitor", &templates[template])?;
    project
        .monitor_with_steps(monitor_type::OPENSTACK, steps)
        .await
}

/// What the cloud sends in the twelve minutes before `at`: for each region whether its RabbitMQ
/// answers, and whether its worker does.
async fn send(project: &Project, at: DateTime<Utc>, is_up: [(bool, bool); 2]) -> TestResult {
    let service = Uuid::new_v4();
    let mut rows = Vec::new();
    for ((region, machine), (is_rabbitmq_up, is_worker_up)) in REGIONS.into_iter().zip(is_up) {
        let of_region = json!({
            "resource.openstack.cloud.name": CLOUD,
            "openstack.region.name": region,
        });
        let with = |more: Value| {
            let mut attributes = of_region.clone();
            if let (Some(attributes), Value::Object(more)) = (attributes.as_object_mut(), more) {
                attributes.extend(more);
            }
            attributes
        };
        for (metric, is_up, attributes) in [
            (
                "up",
                is_rabbitmq_up,
                with(json!({
                    "openstack_dependency": "rabbitmq",
                    "openstack_exporter_host": format!("rabbit.{region}"),
                })),
            ),
            (
                "openstack_nova_agent_state",
                is_worker_up,
                with(json!({
                    "service": "nova-compute",
                    "adminState": "enabled",
                    "hostname": machine,
                })),
            ),
            ("openstack_nova_up", true, of_region.clone()),
        ] {
            rows.extend((0..24).map(|number| {
                let gauge = json!({
                    "name": metric,
                    "metricPointType": "Gauge",
                    "value": f64::from(u8::from(is_up)),
                    "attributes": attributes,
                });
                let at = at - ChronoDuration::seconds(30 * number + 5);
                project.row(service, "time", at, gauge)
            }));
        }
    }
    project.insert("MetricItemV3", &rows).await
}

/// Writes the status a check gave a monitor, which the evaluator of these tests keeps in memory.
async fn write_status(
    project: &Project,
    monitor: Uuid,
    status: Option<&str>,
    since: DateTime<Utc>,
) -> TestResult {
    let status: Uuid = status.ok_or("the check changes the status")?.parse()?;
    for change in [
        r#"UPDATE "MonitorStatusTimeline" SET "endsAt" = $3
           WHERE "monitorId" = $1 AND "endsAt" IS NULL AND "monitorStatusId" <> $2"#,
        r#"INSERT INTO "MonitorStatusTimeline"
               ("version", "projectId", "monitorId", "monitorStatusId", "startsAt")
           SELECT 1, "projectId", "_id", $2, $3 FROM "Monitor" WHERE "_id" = $1"#,
        r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2, "updatedAt" = $3 WHERE "_id" = $1"#,
    ] {
        sqlx::query(change)
            .bind(monitor)
            .bind(status)
            .bind(since)
            .execute(&project.pool)
            .await?;
    }
    Ok(())
}

/// Writes when these incidents were no longer open: their first state and its end, which the
/// server's own hooks write.
async fn write_end_of(project: &Project, incidents: &[Uuid], at: DateTime<Utc>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline"
               ("version", "projectId", "incidentId", "incidentStateId", "startsAt", "endsAt")
           SELECT 1, incident."projectId", incident."_id", state."_id", incident."createdAt", $2
           FROM "Incident" incident
           JOIN "IncidentState" state ON state."projectId" = incident."projectId"
                                     AND state."isCreatedState" = true
           WHERE incident."_id" = ANY($1)"#,
    )
    .bind(incidents)
    .bind(at)
    .execute(&project.pool)
    .await?;
    Ok(())
}

async fn depends_on(project: &Project, monitor: Uuid, parent: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#,
    )
    .bind(monitor)
    .bind(parent)
    .execute(&project.pool)
    .await?;
    Ok(())
}

/// The machines whose incidents a check of the workers opened, and what its log says of the
/// ones it left out.
async fn judge_workers(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
) -> Result<(Vec<String>, Vec<String>), TestError> {
    let judged = project.judge(monitor, at).await?;
    let machines = sqlx::query_scalar(
        r#"SELECT "seriesLabels" ->> 'hostname' FROM "Incident" WHERE "_id" = ANY($1) ORDER BY 1"#,
    );
    let machines = machines.bind(&judged.incidents_opened);
    let machines = machines.fetch_all(&project.pool).await?;
    let events = project.events_of_check(monitor, at).await?;
    let left_out = events
        .iter()
        .filter(|event| event["type"] == "incident-skipped")
        .filter_map(|event| event["message"].as_str())
        .map(str::to_string)
        .collect();
    Ok((machines, left_out))
}

/// One RabbitMQ that was down kept the workers of every region silent, and as soon as it was
/// back, its own workers paged before they had the time to report again.
#[tokio::test]
async fn a_worker_waits_for_the_rabbitmq_of_its_own_region() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let rabbitmq = monitor_of(&project, "openstack-rabbitmq-down").await?;
    let workers = monitor_of(&project, "openstack-compute-service-down").await?;
    depends_on(&project, workers, rabbitmq).await?;

    // RabbitMQ is gone from the first region and takes its worker with it. The other region has
    // lost a worker too, and that is another failure.
    let down = project.now;
    send(&project, down, [(false, false), (true, false)]).await?;
    let judged = project.judge(rabbitmq, down).await?;
    assert_eq!(judged.incidents_opened.len(), 1);
    write_status(
        &project,
        rabbitmq,
        judged.status_changed_to.as_deref(),
        down,
    )
    .await?;
    let (machines, left_out) = judge_workers(&project, workers, down).await?;
    assert_eq!(machines, ["compute-7"]);
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].starts_with(
            "Skipped creating an incident for this series because parent monitor \"Mon OpenStack\" is "
        ),
        "{left_out:?}"
    );

    // It is back, and its worker takes a few minutes more.
    let back = down + ChronoDuration::minutes(30);
    send(&project, back, [(true, false), (true, true)]).await?;
    let judged = project.judge(rabbitmq, back).await?;
    assert_eq!(judged.incidents_resolved.len(), 1);
    write_status(
        &project,
        rabbitmq,
        judged.status_changed_to.as_deref(),
        back,
    )
    .await?;
    let (machines, left_out) = judge_workers(&project, workers, back).await?;
    assert_eq!(machines.len(), 0, "{machines:?}");
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(left_out[0].contains(" until moments ago. "), "{left_out:?}");

    // Still down after that: something else is wrong with it.
    let late = back + ChronoDuration::minutes(12);
    send(&project, late, [(true, false), (true, true)]).await?;
    let (machines, left_out) = judge_workers(&project, workers, late).await?;
    assert_eq!(machines, ["compute-1"]);
    assert_eq!(left_out.len(), 0, "{left_out:?}");
    Ok(())
}

/// The workers of a region whose RabbitMQ is back have their few minutes also while the one of
/// another region is still down: each paged for what was over (#18690).
#[tokio::test]
async fn a_worker_has_its_minutes_while_the_rabbitmq_of_another_region_is_down() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let rabbitmq = monitor_of(&project, "openstack-rabbitmq-down").await?;
    let workers = monitor_of(&project, "openstack-compute-service-down").await?;
    depends_on(&project, workers, rabbitmq).await?;

    let down = project.now;
    send(&project, down, [(false, false), (false, false)]).await?;
    let judged = project.judge(rabbitmq, down).await?;
    assert_eq!(judged.incidents_opened.len(), 2);
    let status = judged.status_changed_to.as_deref();
    write_status(&project, rabbitmq, status, down).await?;
    let (machines, left_out) = judge_workers(&project, workers, down).await?;
    assert_eq!((machines.len(), left_out.len()), (0, 2), "{left_out:?}");

    let back = down + ChronoDuration::minutes(9);
    send(&project, back, [(true, false), (false, false)]).await?;
    let judged = project.judge(rabbitmq, back).await?;
    assert_eq!(judged.incidents_resolved.len(), 1);
    write_end_of(&project, &judged.incidents_resolved, back).await?;
    let (machines, left_out) = judge_workers(&project, workers, back).await?;
    assert_eq!((machines.len(), left_out.len()), (0, 2), "{machines:?}");

    // Still down after that: something else is wrong with it.
    let late = down + ChronoDuration::minutes(25);
    send(&project, late, [(true, false), (false, false)]).await?;
    let (machines, left_out) = judge_workers(&project, workers, late).await?;
    assert_eq!(machines, ["compute-1"]);
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    Ok(())
}

/// Monitors that depend on each other in a circle wait for no parent that is just back either:
/// nobody would be told of what is still down (#17731).
#[tokio::test]
async fn a_worker_does_not_wait_for_a_rabbitmq_that_depends_on_it() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let rabbitmq = monitor_of(&project, "openstack-rabbitmq-down").await?;
    let workers = monitor_of(&project, "openstack-compute-service-down").await?;
    let between = monitor_of(&project, "openstack-rabbitmq-down").await?;
    for (monitor, parent) in [(workers, rabbitmq), (rabbitmq, between), (between, workers)] {
        depends_on(&project, monitor, parent).await?;
    }
    let down = project.now;
    let back = down + ChronoDuration::minutes(30);
    for (at, first_region) in [(down, (false, true)), (back, (true, false))] {
        send(&project, at, [first_region, (true, true)]).await?;
        let judged = project.judge(rabbitmq, at).await?;
        let status = judged.status_changed_to.as_deref();
        write_status(&project, rabbitmq, status, at).await?;
    }
    let (machines, left_out) = judge_workers(&project, workers, back).await?;
    assert_eq!(machines, ["compute-1"]);
    assert_eq!(left_out.len(), 0, "{left_out:?}");
    Ok(())
}
