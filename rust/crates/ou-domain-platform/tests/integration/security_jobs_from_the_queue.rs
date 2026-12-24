//! The one-off jobs the security records queue, carried out by the worker from what is stored.

use super::stored_jobs::StoredJobs;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_case_notifications::{
    case_reached_priority_job, SECURITY_CASE_NOTIFICATION_JOB,
};
use ou_domain_platform::security_connections::run_executor::RUN_JOB;
use ou_domain_platform::security_connections::source_alerts::{
    case_closed_job, SECURITY_CASE_SOURCE_ALERTS_JOB,
};
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_data_hooks::common::worker_job;
use ou_domain_platform::security_data_hooks::security_blocklist_jobs::{
    queue_reconcile, SECURITY_BLOCKLIST_RECONCILE_JOB,
};
use ou_domain_platform::security_data_hooks::security_case_step_checks::{
    request_check, SECURITY_CASE_STEP_CHECK_JOB,
};
use ou_domain_platform::security_data_hooks::security_entity_criticality::SECURITY_ENTITY_RISK_RECOMPUTE_JOB;
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn a_job_does_its_work_from_what_the_queue_holds() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?
    );
    let (project, case, connection) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    // The connection's settings are no product's, so a test of it ends before it asks anybody.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{project}', 'Jobs', 'jobs', 1, 'System', now(), now());
           INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled", "pollIntervalInMinutes", "caseMinimumSeverity", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{connection}', 1, '{project}', 'Production', 'okta', '{{}}', '{{}}', true, 5, 'High', 'System', now() - interval '1 hour', now());"#
    )))
    .execute(&pool)
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let deps =
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone()).with_clickhouse(ch);
    let worker = StoredJobs::new(&deps).await?;
    let queue = PgJobQueue::new(pool.clone());

    let (project_id, case_id) = (project.to_string(), case.to_string());
    let tick = SecurityConnections::new(deps.clone())
        .enqueue_due_connections()
        .await?;
    assert_eq!(tick.queued, 1);
    queue_reconcile(Some(&pool), Some(cache.as_ref()), &project_id).await;
    request_check(Some(&pool), &project_id, &case_id).await;
    let recompute = json!({ "projectId": project_id });
    for job in [
        case_reached_priority_job(&project_id, &case_id, None),
        case_closed_job(&project_id, &case_id),
        worker_job(
            SECURITY_ENTITY_RISK_RECOMPUTE_JOB,
            recompute,
            Duration::ZERO,
            None,
        ),
    ] {
        queue.enqueue(&job).await?;
    }

    let mut idle = Vec::new();
    for (job, did) in [
        (RUN_JOB, String::new()),
        (
            SECURITY_BLOCKLIST_RECONCILE_JOB,
            format!("Reconciled project {project} blocklist"),
        ),
        (
            SECURITY_CASE_STEP_CHECK_JOB,
            format!("SecurityCases:CheckResponseStepsNow: case {case} checked"),
        ),
        (
            SECURITY_CASE_NOTIFICATION_JOB,
            "PriorityReached: notified".to_string(),
        ),
        (
            SECURITY_CASE_SOURCE_ALERTS_JOB,
            format!("Queued the closing of case {case}'s alerts"),
        ),
        (
            SECURITY_ENTITY_RISK_RECOMPUTE_JOB,
            format!("Worked out the risk of 0 entities of project {project} again"),
        ),
    ] {
        let ends = worker.run(job).await?;
        println!("{job}: {ends:?}");
        if !matches!(ends.as_slice(), [Ok(said)] if said.starts_with(&did)) {
            idle.push((job, ends));
        }
    }
    let status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "SecurityEventConnectionRun" WHERE "securityEventConnectionId" = $1"#,
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    assert_ne!(status, "queued");
    assert!(idle.is_empty(), "{idle:#?}");
    Ok(())
}
