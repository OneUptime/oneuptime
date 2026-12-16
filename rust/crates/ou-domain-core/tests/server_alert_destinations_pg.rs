//! An Outage Notifications alert destination that is a project on this
//! server (#14593): its test opens an alert in the project, as the project's
//! own alerts are opened - labelled `oneuptime-server`, paging the on-call
//! policy chosen - and resolves it at once.

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::executors::server_alert_destinations::{
    read_destinations, DestinationLinks, ServerAlertDestination, ServerAlertDestinationSender,
};
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stores, with the hooks a project's alerts are opened and resolved through.
async fn deps_for(pool: &PgPool) -> TestResult<ExecutorDeps> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    Ok(
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache).with_env(Arc::new(
            EnvSource::from_pairs([("HOST", "status.example.com"), ("HTTP_PROTOCOL", "https")]),
        )),
    )
}

struct Project {
    id: Uuid,
    resolved_state: Uuid,
    severity: Uuid,
    policy: Uuid,
}

/// A project with Node's alert states, a severity and an on-call policy.
async fn seed_project(pool: &PgPool) -> TestResult<Project> {
    let project = Project {
        id: Uuid::new_v4(),
        resolved_state: Uuid::new_v4(),
        severity: Uuid::new_v4(),
        policy: Uuid::new_v4(),
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Ops', $2)"#,
    )
    .bind(project.id)
    .bind(format!("p-{}", project.id.simple()))
    .execute(pool)
    .await?;
    for (id, name, order, is_created, is_resolved) in [
        (Uuid::new_v4(), "Triggered", 1, true, false),
        (Uuid::new_v4(), "Acknowledged", 2, false, false),
        (project.resolved_state, "Resolved", 3, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project.id)
        .bind(name)
        .bind(order)
        .bind(is_created)
        .bind(name == "Acknowledged")
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    for (id, name, order) in [
        (Uuid::new_v4(), "Low", 2),
        (project.severity, "Critical", 1),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, $3, $4, '#f97316', $5)"#,
        )
        .bind(id)
        .bind(project.id)
        .bind(name)
        .bind(format!("s-{}", id.simple()))
        .bind(order)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ops on call', $3)"#,
    )
    .bind(project.policy)
    .bind(project.id)
    .bind(format!("ocp-{}", project.policy.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

fn on_this_server(project: &Project) -> TestResult<ServerAlertDestination> {
    read_destinations(Some(&json!([{
        "id": "here", "kind": "projectOnThisServer", "name": "Ops",
        "projectId": project.id.to_string(), "onCallPolicyId": project.policy.to_string(),
    }])))
    .into_iter()
    .next()
    .ok_or_else(|| "a destination".into())
}

fn links() -> DestinationLinks {
    DestinationLinks {
        origin: "https://status.example.com".to_string(),
        is_enterprise_edition: false,
    }
}

#[tokio::test]
async fn a_project_on_this_server_opens_the_test_as_an_alert_and_resolves_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let deps = deps_for(&pool).await?;
    let project = seed_project(&pool).await?;
    let destination = on_this_server(&project)?;
    let sender = ServerAlertDestinationSender::new(&deps);

    let result = sender
        .send_test(&destination, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(result.to_json(), json!({"took": true, "said": null}));

    let alert = sqlx::query(
        r#"SELECT "_id", "title", "alertSeverityId", "currentAlertStateId", "isCreatedAutomatically"
           FROM "Alert" WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    let alert_id: Uuid = alert.try_get("_id")?;
    assert_eq!(
        alert.try_get::<String, _>("title")?,
        "Test of an alert destination on status.example.com (status.example.com)"
    );
    // The project's first severity.
    assert_eq!(
        alert.try_get::<Option<Uuid>, _>("alertSeverityId")?,
        Some(project.severity)
    );
    assert_eq!(
        alert.try_get::<Option<bool>, _>("isCreatedAutomatically")?,
        Some(true)
    );
    // Resolved at once.
    assert_eq!(
        alert.try_get::<Option<Uuid>, _>("currentAlertStateId")?,
        Some(project.resolved_state)
    );
    let label: String = sqlx::query_scalar(
        r#"SELECT l."name" FROM "AlertLabel" al JOIN "Label" l ON l."_id" = al."labelId"
           WHERE al."alertId" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(label, "oneuptime-server");
    let policy: Uuid = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "AlertOnCallDutyPolicy" WHERE "alertId" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(policy, project.policy);

    // A second test labels its alert with the same label.
    let again = sender
        .send_test(&destination, "status.example.com", &links(), Utc::now())
        .await;
    assert!(again.took, "{again:?}");
    let labels: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Label" WHERE "projectId" = $1 AND "name" = 'oneuptime-server'"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(labels, 1);

    // A project with no severity opens nothing, and says why.
    sqlx::query(r#"UPDATE "AlertSeverity" SET "deletedAt" = now() WHERE "projectId" = $1"#)
        .bind(project.id)
        .execute(&pool)
        .await?;
    let refused = sender
        .send_test(&destination, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(
        refused.to_json(),
        json!({"took": false, "said": "The project has no alert severity to open the alert at."})
    );
    Ok(())
}
