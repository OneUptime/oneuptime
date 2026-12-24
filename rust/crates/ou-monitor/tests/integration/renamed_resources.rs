//! A monitor goes on watching its cluster when somebody renames that, as the server saves the
//! one and reads the other (#17367).

use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_monitor::criteria_types::monitor_type::PROXMOX;
use ou_monitor::infra_scoping::{resolve_infra_scope, AbsenceKind};
use serde_json::{json, Map, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

/// A monitor's steps, whose only one watches `cluster`.
fn watching(cluster: Value) -> Value {
    json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{
        "_type": "MonitorStep", "value": {
            "proxmoxMonitor": cluster,
            "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [],
            }},
        },
    }]}})
}

#[tokio::test]
async fn a_saved_monitor_reads_its_cluster_by_the_name_that_has_now() -> Result<(), Box<dyn Error>>
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Acme', 'acme')
           RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#22c55e', 1, true)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let clusters: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxCluster" ("version", "projectId", "name", "slug")
           SELECT 1, $1, name, name FROM unnest(ARRAY['prod', 'staging']) AS name
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    let table = find_table("Monitor").ok_or("no monitors")?;
    let root = InteractionProps::root();
    let monitor = Map::from_iter([
        ("projectId".to_string(), json!(project)),
        ("name".to_string(), json!("Rack 1")),
        ("monitorType".to_string(), json!(PROXMOX)),
        (
            "monitorSteps".to_string(),
            watching(json!({"clusterIdentifier": "Prod"})),
        ),
    ]);
    let monitor = service.create(table, monitor, &root, Vec::new()).await?;
    let monitor = monitor.record.get("_id").and_then(Value::as_str);
    let monitor = Uuid::parse_str(monitor.ok_or("the monitor has no id")?)?;

    // The cluster that a check of the monitor reads; none for all of them.
    let reads = async || -> Result<Option<String>, Box<dyn Error>> {
        let step: Value = sqlx::query_scalar(
            r#"SELECT "monitorSteps" #> '{value,monitorStepsInstanceArray,0,value,proxmoxMonitor}'
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&pool)
        .await?;
        let scope = resolve_infra_scope(&pool, project, PROXMOX, step.as_object(), None).await;
        let is_of_all = scope.absence_kind == Some(AbsenceKind::ProxmoxCluster);
        assert_eq!(is_of_all, scope.primary_identifier.is_none());
        Ok(scope.primary_identifier)
    };
    assert_eq!(reads().await?.as_deref(), Some("prod"));
    sqlx::query(r#"UPDATE "ProxmoxCluster" SET "name" = 'prod-eu' WHERE "name" = 'prod'"#)
        .execute(&pool)
        .await?;
    assert_eq!(reads().await?.as_deref(), Some("prod-eu"));

    // Moved to another cluster, and then to all of them: the form leaves the old id in the step.
    for (name, read) in [("staging", Some("staging")), ("", None)] {
        let steps = watching(json!({"clusterIdentifier": name, "resourceId": clusters[0]}));
        let steps = Map::from_iter([("monitorSteps".to_string(), steps)]);
        service
            .update_one_by_id(table, monitor, steps, None, &root)
            .await?;
        assert_eq!(reads().await?.as_deref(), read);
    }
    Ok(())
}
