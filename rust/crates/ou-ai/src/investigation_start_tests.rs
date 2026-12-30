use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn investigation_starter_covers_product_off_cooldown_and_error_skip_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let mon_status = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'InvStartProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("is-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "color", "priority", "isArchived"
           ) VALUES ($1, $2, $2, 1, $3, 'Op', 'op', '#00ff00', 1, FALSE)"#,
    )
    .bind(mon_status)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoring",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "isArchived", "isOwnerNotifiedOfResourceCreation",
               "keepMonitoringDuringIncidents", "keepResponseContent"
           ) VALUES ($1, 1, $2, 'API', 'api', 'API', $3, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Outage', 'outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    // 1. enqueue with only Alerts enabled (Incidents switched off) on ServerProducts -> product_off skip!
    let products_off = ServerProducts::new(Arc::clone(&db), "alerts", false);
    let starter_off = InvestigationStarter {
        pool: &pool,
        project_llm: None,
        server_products: Some(&products_off),
    };
    let outcome = starter_off
        .enqueue(
            InvestigationToQueue {
                project_id,
                entity: RuleEntity::Incident,
                subject_id: inc_id,
                llm_provider_id: None,
                monitor_id: Some(monitor_id),
                rule_wait_minutes: None,
                admission: Admission::NoRunAtAll,
            },
            &NotStartedDetails::default(),
        )
        .await?;
    assert!(matches!(
        outcome,
        InvestigationTriggerOutcome::Skipped { ref code, .. } if code == "product_off"
    ));

    // 2. is_cooling_down with recent Investigation AIRun on same monitor -> true!
    let starter = InvestigationStarter {
        pool: &pool,
        project_llm: None,
        server_products: None,
    };
    let rec = NewRecord {
        created_at: now,
        is_resolved: false,
        severity_name: None,
        severity_order: None,
        monitor_ids: vec![monitor_id],
    };
    assert!(
        !starter
            .is_cooling_down(project_id, RuleEntity::Incident, &rec, 30)
            .await?
    );
    // #21728: Terminal Error or Cancelled investigations (nextAttemptAt IS NULL) do NOT start
    // cooldown, since there is no analysis for subsequent incidents/alerts to reuse.
    for status in ["Error", "Cancelled"] {
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "monitorId", "triggeredByIncidentId", "nextAttemptAt"
               ) VALUES ($1, 1, $2, 'Investigation', $3, $4, $5, NULL)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(status)
        .bind(monitor_id)
        .bind(inc_id)
        .execute(&pool)
        .await?;
    }
    assert!(
        !starter
            .is_cooling_down(project_id, RuleEntity::Incident, &rec, 30)
            .await?,
        "terminal Error/Cancelled runs must not suppress subsequent investigations"
    );
    // An Error run that IS scheduled to retry (nextAttemptAt IS NOT NULL) still cools down.
    let retrying_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "monitorId", "triggeredByIncidentId", "nextAttemptAt"
           ) VALUES ($1, 1, $2, 'Investigation', 'Error', $3, $4, now() + interval '1 minute')"#,
    )
    .bind(retrying_id)
    .bind(project_id)
    .bind(monitor_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    assert!(
        starter
            .is_cooling_down(project_id, RuleEntity::Incident, &rec, 30)
            .await?,
        "retrying Error run should still hold cooldown"
    );
    sqlx::query(r#"DELETE FROM "AIRun" WHERE "_id" = $1"#)
        .bind(retrying_id)
        .execute(&pool)
        .await?;
    assert!(
        !starter
            .is_cooling_down(project_id, RuleEntity::Incident, &rec, 30)
            .await?
    );
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "monitorId", "triggeredByIncidentId"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    assert!(
        starter
            .is_cooling_down(project_id, RuleEntity::Incident, &rec, 30)
            .await?
    );

    // 3. disabled_code on enabled project without LLM provider
    let _code = starter
        .disabled_code(project_id, RuleEntity::Incident, inc_id)
        .await?;

    // 4. Dropped table triggers eligibility_check_failed in investigate_new
    sqlx::query(r#"DROP TABLE "Project" CASCADE"#)
        .execute(&pool)
        .await?;
    let err = starter
        .investigate_new(project_id, RuleEntity::Incident, inc_id, None)
        .await;
    assert!(err.is_err());

    Ok(())
}
