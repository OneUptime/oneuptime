//! The owner notifications probe (`OwnerNotifications:Dispatch`) run by
//! `PgOwnerProbeRunner` on Postgres: the generated SQL against the schema a
//! new installation has.

use chrono::Utc;
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, OwnerNotificationDispatcher,
    OwnerProbeRunner, PgOwnerProbeRunner,
};
use ou_workers::queues::QueueName;
use ou_workers::{InMemoryQueueBackend, QueueBackendOwnerEnqueuer, WorkerQueueBackend};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The probe generated for all 65 owner jobs, run on a database holding the
/// schema `oneuptime migrate` leaves: every table and column it names exists,
/// an idle install queues nothing, and a delivery left part way and an owner
/// not yet told bring in exactly the jobs they belong to.
#[tokio::test]
async fn the_owner_probe_runs_against_the_real_schema() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let dispatcher = OwnerNotificationDispatcher::with_default_jobs(Arc::new(
        PgOwnerProbeRunner::new(pool.clone()),
    ));
    let queue = Arc::new(InMemoryQueueBackend::new());
    let enqueuer =
        QueueBackendOwnerEnqueuer::new(Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>);

    let idle = dispatcher.dispatch(Utc::now(), &enqueuer).await?;
    assert!(!idle.fell_back_to_all, "the probe ran on the real schema");
    assert!(idle.dispatched_jobs.is_empty());

    // Rows naming no real project or user: foreign keys are not what this tests.
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
            (version, "projectId", kind, "resourceId", "eventId", occurrence, "userId",
             "isProjectOwner", status, attempts, "attemptedAt")
           VALUES (1, uuid_generate_v4(), 'MonitorStatusChanged', uuid_generate_v4(),
             uuid_generate_v4(), 1, uuid_generate_v4(), false, 'Pending', 1,
             now() - interval '1 day')"#,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "userId", "monitorId")
           VALUES (1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4())"#,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    drop(conn);

    let active = dispatcher.dispatch(Utc::now(), &enqueuer).await?;
    assert!(!active.fell_back_to_all);
    assert_eq!(
        active.dispatched_jobs,
        [
            "MonitorOwner:SendOwnerAddedEmail".to_string(),
            "MonitorOwner:SendStatusChangeEmail".to_string(),
        ]
    );
    assert_eq!(queue.jobs_in_queue(QueueName::Worker).len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_probe_postgres_cannot_answer_is_an_error() -> TestResult {
    let unreachable = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/oneuptime")?;
    let probe = build_owner_notification_probe(&all_owner_notification_jobs(), Utc::now());
    assert!(PgOwnerProbeRunner::new(unreachable)
        .run_probe(&probe)
        .await
        .is_err());
    Ok(())
}
