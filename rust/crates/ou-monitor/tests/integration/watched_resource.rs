//! Which resource the monitor of a host, a cluster or an array reads: the one it watches, by what
//! its telemetry calls it now.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::infra_scoping::{resolve_infra_scope, AbsenceKind};
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

/// A step holds the name of its cluster and an id. The id was taken for the truth, also where a
/// person had picked another cluster since, or all of them; without one the name had to be spelled
/// as the cluster reports it. Such a monitor read the data of another cluster, or none.
#[tokio::test]
async fn a_cluster_is_read_by_the_name_it_reports_now() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let clusters = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let [renamed, staging, deleted] = clusters;
    for (id, name, is_deleted) in [
        (renamed, "prod-eu", false),
        (staging, "staging", false),
        (deleted, "staging-old", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" (
                   "_id", "version", "projectId", "name", "slug", "clusterIdentifier", "deletedAt"
               ) VALUES ($1, 1, $2, $3, $3, $3, CASE WHEN $4 THEN now() END)"#,
        )
        .bind(id)
        .bind(project.seeded.project_id)
        .bind(name)
        .bind(is_deleted)
        .execute(&project.pool)
        .await?;
    }
    for (saved, id, read) in [
        // The cluster was renamed after the step was saved.
        ("prod", Some(renamed), Some("prod-eu")),
        // Another cluster was picked, and the form left the id of the first in the step.
        ("staging", Some(renamed), Some("staging")),
        ("prod-eu", None, Some("prod-eu")),
        (" Prod-EU ", None, Some("prod-eu")),
        // Its row was deleted, and the cluster has registered again.
        ("Staging", Some(deleted), Some("staging")),
        ("not-seen-yet", None, Some("not-seen-yet")),
        // "All clusters", chosen for a monitor that watched one.
        ("", Some(renamed), None),
    ] {
        let mut step = json!({ "clusterIdentifier": saved });
        if let Some(id) = id {
            step["resourceId"] = json!(id.to_string());
        }
        let step = step.as_object();
        let project_id = project.seeded.project_id;
        let kind = monitor_type::KUBERNETES;
        let scope = resolve_infra_scope(&project.pool, project_id, kind, step, None).await;
        assert_eq!(scope.primary_identifier.as_deref(), read, "{saved:?}");
        let watches_all = scope.absence_kind == Some(AbsenceKind::KubernetesCluster);
        assert_eq!(watches_all, read.is_none(), "{saved:?}");
    }
    Ok(())
}

/// A monitor that was moved to another host has the first one left in the filters of its queries.
/// It asked for the data of both at once, which there is none of.
#[tokio::test]
async fn a_monitor_reads_the_host_it_watches_whatever_its_query_names() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let memory = |host: &str, state: &str, percent: i64| {
        let point = json!({
            "name": "system.memory.utilization", "metricPointType": "Gauge", "value": percent,
            "attributes": { "resource.host.name": host, "state": state },
        });
        let at = project.now - ChronoDuration::seconds(90);
        project.row(Uuid::nil(), "time", at, point)
    };
    let points = [
        memory("web-1", "used", 10),
        memory("web-2", "used", 95),
        memory("web-2", "free", 5),
    ];
    project.insert("MetricItemV3", &points).await?;
    let step = json!({
        "hostIdentifier": "web-2",
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": { "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": {
                "metricName": "system.memory.utilization", "aggegationType": "Avg",
                "attributes": { "resource.host.name": "web-1", "state": "used" },
            } },
        }] },
    });
    let full = json!({
        "checkOn": "Metric Value", "filterType": "Greater Than", "value": 90,
        "metricMonitorOptions": { "metricAlias": "a" },
    });
    let monitor = project
        .monitor(monitor_type::HOST, ("hostMonitor", step), full)
        .await?;
    assert_eq!(project.incidents_opened(monitor, project.now).await?, 1);
    let check = project.log_of_check(monitor, project.now).await?;
    let read = check.pointer("/metricResult/0/data/0/value");
    assert_eq!(read.and_then(Value::as_f64), Some(95.0), "{check}");
    Ok(())
}
