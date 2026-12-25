//! Issue #18571: a global probe that stopped answering and was started again registers. That it
//! is back is left to `Probe:UpdateConnectionStatus`, which tells the owners of its monitors.

use super::{
    fixture, monitor, monitor_probe, monitor_status, probe, project, secret, MonitorSeed,
    TestResult,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_jobs::PgJobQueue;
use ou_monitor::probe_store::GlobalProbeRegistration;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Runs the job that looks at the probes each minute, and tells people of those that changed.
async fn looks_at_the_probes(pool: &PgPool) -> TestResult {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret(),
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache);
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &deps);
    let spec =
        find_job_spec("Probe:UpdateConnectionStatus", false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    registry.resolve(spec).execute(spec, &ctx).await?;
    Ok(())
}

#[tokio::test]
async fn a_global_probe_that_was_started_again_is_news_once() -> TestResult {
    let fx = ou_testkit::or_skip!(fixture().await?);
    let pool = &fx.pool;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let registration = GlobalProbeRegistration {
        probe_key: Uuid::new_v4().to_string(),
        name: Some("Frankfurt".to_string()),
        description: None,
    };
    let made = fx.store.register_global_probe(&registration).await?;
    let frankfurt = Uuid::parse_str(&made.id)?;
    let tokyo = probe(pool, &Uuid::new_v4().to_string(), "Tokyo", true).await?;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status_id = monitor_status(pool, project_id).await?;
    let mut monitors = Vec::new();
    for probes in [vec![frankfurt], vec![frankfurt, tokyo]] {
        let seed = MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id,
            monitor_type: "Website",
            interval: None,
            steps: Value::Null,
        };
        let monitor_id = monitor(pool, seed).await?;
        for probe_id in probes {
            monitor_probe(pool, project_id, probe_id, monitor_id, None).await?;
        }
        monitors.push(monitor_id);
    }

    // Frankfurt has been silent for a quarter of an hour, and people were told so.
    sqlx::query(
        r#"UPDATE "Probe" SET
             "connectionStatus" = CASE WHEN "_id" = $1 THEN 'disconnected' ELSE 'connected' END,
             "lastAlive" = now() - make_interval(mins => CASE WHEN "_id" = $1 THEN 15 ELSE 0 END)"#,
    )
    .bind(frankfurt)
    .execute(pool)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "isAllProbesDisconnectedFromThisMonitor" = ("_id" = $1)"#)
        .bind(monitors.first())
        .execute(pool)
        .await?;

    // It is started again, and once more an hour later.
    for _ in 0..2 {
        let again = fx.store.register_global_probe(&registration).await?;
        assert_eq!((again.id, again.newly_registered), (made.id.clone(), false));
        looks_at_the_probes(pool).await?;
        let status: Option<String> =
            sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Probe" WHERE "_id" = $1"#)
                .bind(frankfurt)
                .fetch_one(pool)
                .await?;
        assert_eq!(status.as_deref(), Some("connected"));
        let not_monitored: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "Monitor" WHERE "isAllProbesDisconnectedFromThisMonitor""#,
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(not_monitored, 0);
        // Beside what it tells people of a probe that changed, the job queues a look at the
        // monitors that watch the probes themselves.
        let changes: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "ou_jobs"
               WHERE "payload" ->> 'jobName' = 'ProbeStatusMonitor:CheckProbeStatus'"#,
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(changes, 1, "its return is news, and only once");
    }
    Ok(())
}
