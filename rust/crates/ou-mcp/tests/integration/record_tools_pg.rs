//! The record tools over `POST /mcp`, on a PostgreSQL database of the tests' own.

use crate::pg_stores::{
    call_tool, mcp_server_writing_through, seed_api_key, seed_list_row, seed_project_and_user,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_jobs::PgJobQueue;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// "Declare an incident on Checkout and page the Primary policy": an agent sends the lists its
/// tool describes, and the incident is on the monitor and starts the policy. A client that puts
/// its fields in `data`, as the first releases of this server described them, is still served.
#[tokio::test]
async fn pg_an_incident_declared_as_described_is_on_its_monitor_and_pages_its_policy() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, _, _) =
        seed_project_and_user(&pool, "Alpha", "alpha", "alice@alpha.example.com").await?;
    let key = seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?;
    for (name, order, flag) in [
        ("Identified", 1, "isCreatedState"),
        ("Acknowledged", 2, "isAcknowledgedState"),
        ("Resolved", 3, "isResolvedState"),
    ] {
        seed_list_row(&pool, "IncidentState", project, name, order, Some(flag)).await?;
    }
    let severity = seed_list_row(&pool, "IncidentSeverity", project, "Critical", 1, None).await?;
    let up = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority,
             "isOperationalState")
           VALUES ($1, 1, $2, 'Up', $1::text, '#2ab57d', 1, true)"#,
    )
    .bind(up)
    .bind(project)
    .execute(&pool)
    .await?;
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType",
             "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Checkout', $1::text, 'Manual', $3)"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(up)
    .execute(&pool)
    .await?;
    let policy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Primary', $1::text)"#,
    )
    .bind(policy)
    .bind(project)
    .execute(&pool)
    .await?;

    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let app = mcp_server_writing_through(service, &pool);

    let asked = json!({
        "title": "Checkout is down",
        "incidentSeverityId": severity,
        "monitors": [{ "id": monitor }],
        "onCallDutyPolicies": [{ "id": policy }],
    });
    for arguments in [asked.clone(), json!({ "data": asked })] {
        let answer = call_tool(&app, &key, "create_incident", arguments).await?;
        assert_ne!(answer["isError"], true, "{answer}");
        let incident: Uuid =
            sqlx::query_scalar(r#"SELECT _id FROM "Incident" ORDER BY "createdAt" DESC LIMIT 1"#)
                .fetch_one(&pool)
                .await?;
        let on: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await?;
        assert_eq!(on, [monitor], "{answer}");
        // The policy is started once, also when its start is asked for again.
        let kind = TriggeredRecordKind::Incident;
        let asked = schedule_on_call_policies_for_record(&pool, kind, project, incident).await?;
        assert_eq!(asked.responder_policy_ids, [policy]);
        let started: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await?;
        assert_eq!(started, [policy], "{asked:?}");
    }
    let declared: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(declared, 2);
    Ok(())
}
