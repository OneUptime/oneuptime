//! Network sites' rollups (`NetworkSite:RecomputeStaleRollups`, `NetworkSite:RecomputeDueRollups`)
//! as Node's `NetworkSiteService.recomputeRollupForSite` writes them: the status every device
//! of the subtree votes for, the status timeline, and the site's alert, opened through the
//! alert's own pipeline with the site's owners and resolved when the site recovers.

use crate::support::{keyless, AnyError, TestResult};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::site_rollups::{RECOMPUTE_DUE_ROLLUPS, RECOMPUTE_STALE_ROLLUPS};
use ou_domain_core::network_site_rollup::recompute_rollup_for_site;
use ou_domain_core::network_site_rollup::{SiteRollupOutcome, SiteRollupWriter};
use ou_domain_core::network_sites::request_network_site_rollups;
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_jobs::lock::SharedLock;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

mod monitors;
mod owed_alerts;

/// The worker's stores on `pool`, the service holding the alerts' hooks as the server's does.
fn deps(pool: &PgPool) -> Result<ExecutorDeps, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    Ok(ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(64)),
    ))
}

/// Runs `job_name` with `payload` as the worker does.
async fn run(deps: &ExecutorDeps, job_name: &str, payload: Value) -> Result<String, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, payload, JobDeadline::none());
    let ran = registry.resolve(spec).execute(spec, &ctx).await?;
    Ok(ran.summary)
}

struct Estate {
    project: Uuid,
    operational: Uuid,
    offline: Uuid,
    created_state: Uuid,
    resolved_state: Uuid,
    owner: Uuid,
    root: Uuid,
    child: Uuid,
    up: Uuid,
    down: Uuid,
}

async fn insert_status(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    priority: i32,
    operational: bool,
    offline: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority",
             "isOperationalState", "isOfflineState", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), '#000000', $3, $4, $5, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(priority)
    .bind(operational)
    .bind(offline)
    .fetch_one(conn)
    .await
}

async fn insert_device(
    conn: &mut PgConnection,
    project: Uuid,
    site: Uuid,
    name: &str,
    reachable: Option<bool>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "siteId",
             "probeId", "isReachable", "lastPolledAt", "lastSeenAt", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), '10.0.0.1', $3, gen_random_uuid(), $4,
                   now(), now(), 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(site)
    .bind(reachable)
    .fetch_one(conn)
    .await
}

/// A project with Node's three-rung ladder, an HQ site above a store, the store's two
/// switches - one answering, one not - and an owner of HQ, whose alerts are on.
async fn estate(pool: &PgPool, db: &ou_testkit::TestPgDatabase) -> Result<Estate, AnyError> {
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Retail', 'retail-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let operational = insert_status(&mut conn, project, "Operational", 1, true, false).await?;
    insert_status(&mut conn, project, "Degraded", 2, false, false).await?;
    let offline = insert_status(&mut conn, project, "Offline", 3, false, true).await?;
    let mut states = Vec::new();
    for (name, order, created, resolved) in [
        ("Created", 1, true, false),
        ("Acknowledged", 2, false, false),
        ("Resolved", 3, false, true),
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AlertState" ("projectId", "name", "color", "order",
                 "isCreatedState", "isAcknowledgedState", "isResolvedState", "version")
               VALUES ($1, $2, '#000000', $3, $4, $5, $6, 1)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(name == "Acknowledged")
        .bind(resolved)
        .fetch_one(&mut conn)
        .await?;
        states.push(id);
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, 'Critical', 'critical-' || gen_random_uuid(), '#ff0000', 1, 1)"#,
    )
    .bind(project)
    .execute(&mut conn)
    .await?;
    let owner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" ("email", "name", "slug", "version")
           VALUES ('owner-' || gen_random_uuid() || '@example.com', 'Owner', 'owner-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(pool)
    .await?;
    // A member of the project: an owner who is none is not given a record.
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, gen_random_uuid(), $2, TRUE, 1)"#,
    )
    .bind(project)
    .bind(owner)
    .execute(&mut conn)
    .await?;
    let root: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "shouldAlertWhenUnhealthy",
             "materializedPath", "depth", "version")
           VALUES ($1, 'HQ', 'hq-' || gen_random_uuid(), TRUE, NULL, 0, 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let child: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "parentSiteId", "depth", "version")
           VALUES ($1, 'Store 12', 'store-' || gen_random_uuid(), $2, 1, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(root)
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteOwnerUser" ("projectId", "userId", "networkSiteId", "version")
           VALUES ($1, $2, $3, 1)"#,
    )
    .bind(project)
    .bind(owner)
    .bind(root)
    .execute(&mut conn)
    .await?;
    let up = insert_device(&mut conn, project, child, "store-sw-1", Some(true)).await?;
    let down = insert_device(&mut conn, project, child, "store-sw-2", Some(false)).await?;
    Ok(Estate {
        project,
        operational,
        offline,
        created_state: states[0],
        resolved_state: states[2],
        owner,
        root,
        child,
        up,
        down,
    })
}

async fn site_status(
    pool: &PgPool,
    site: Uuid,
) -> Result<(Option<Uuid>, Option<Uuid>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "currentMonitorStatusId", "currentActiveAlertId" FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(site)
    .fetch_one(pool)
    .await
}

/// The site's timeline: each row's status and whether it has ended, oldest first.
async fn timeline(pool: &PgPool, site: Uuid) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "monitorStatusId", "endsAt" IS NOT NULL FROM "NetworkSiteStatusTimeline"
           WHERE "siteId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(site)
    .fetch_all(pool)
    .await
}

/// The project's rollup jobs that wait for their turn.
async fn waiting_jobs(pool: &PgPool, project: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs"
           WHERE "payload" ->> 'jobName' = 'NetworkSite:RecomputeDueRollups'
             AND "payload" -> 'data' ->> 'projectId' = $1 AND "status" = 'queued'"#,
    )
    .bind(project.to_string())
    .fetch_one(pool)
    .await
}

/// What a device's last poll said of it.
async fn device_answers(pool: &PgPool, device: Uuid, answers: bool) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "NetworkDevice" SET "isReachable" = $2 WHERE "_id" = $1"#)
        .bind(device)
        .bind(answers)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_jobs_are_node_s() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &crate::support::deps(&pool));
    let stale = find_job_spec(RECOMPUTE_STALE_ROLLUPS, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(stale));
    assert_eq!(
        stale.kind,
        JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false
        }
    );
    let due = find_job_spec(RECOMPUTE_DUE_ROLLUPS, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(due));
    assert_eq!(due.kind, JobKind::OneOff);
    Ok(())
}

#[tokio::test]
async fn a_site_rolls_up_from_its_subtree_and_its_alert_opens_and_resolves() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let estate = estate(&pool, &db).await?;
    let deps = deps(&pool)?;

    // Never rolled up: the sweep takes both sites. The store's switch that does not answer
    // makes the store Offline, and HQ - whose subtree it is in - too.
    run(&deps, RECOMPUTE_STALE_ROLLUPS, json!({})).await?;
    let (child_status, child_alert) = site_status(&pool, estate.child).await?;
    assert_eq!(child_status, Some(estate.offline));
    assert_eq!(child_alert, None, "alerting is off for the store");
    let (root_status, root_alert) = site_status(&pool, estate.root).await?;
    assert_eq!(root_status, Some(estate.offline));
    let alert = root_alert.ok_or("HQ's alert is open")?;
    let (title, state, root_cause): (String, Option<Uuid>, Option<String>) = sqlx::query_as(
        r#"SELECT "title", "currentAlertStateId", "rootCause" FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(alert)
    .fetch_one(&pool)
    .await?;
    assert_eq!(title, "Network site HQ is Offline");
    assert_eq!(
        state,
        Some(estate.created_state),
        "the alert's pipeline gave it its state"
    );
    assert_eq!(
        root_cause.as_deref(),
        Some("Network site **HQ** rolled up to **Offline**.")
    );
    let owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "AlertOwnerUser" WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        owners,
        vec![estate.owner],
        "the site's owner owns its alert"
    );
    assert_eq!(
        timeline(&pool, estate.root).await?,
        vec![(estate.offline, false)]
    );
    let (rolled, due_at): (Option<chrono::DateTime<Utc>>, chrono::DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "lastRollupAt", "nextRollupDueAt" FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(estate.root)
    .fetch_one(&pool)
    .await?;
    assert!(rolled.is_some());
    assert!(due_at > Utc::now() && due_at <= Utc::now() + Duration::hours(12));

    // Nothing is due now: a second sweep changes nothing.
    run(&deps, RECOMPUTE_STALE_ROLLUPS, json!({})).await?;
    assert_eq!(timeline(&pool, estate.root).await?.len(), 1);

    // The switch answers again: the change asks for the rollups of its site and every site
    // above it, and the project's job rolls them up.
    device_answers(&pool, estate.down, true).await?;
    for _ in 0..3 {
        request_network_site_rollups(&pool, estate.project, &[estate.child]).await;
    }
    assert_eq!(
        waiting_jobs(&pool, estate.project).await?,
        1,
        "the project's rollup job is queued, once"
    );
    run(
        &deps,
        RECOMPUTE_DUE_ROLLUPS,
        json!({"data": {"projectId": estate.project.to_string()}}),
    )
    .await?;
    assert_eq!(
        site_status(&pool, estate.child).await?,
        (Some(estate.operational), None)
    );
    assert_eq!(
        site_status(&pool, estate.root).await?,
        (Some(estate.operational), None)
    );
    assert_eq!(
        timeline(&pool, estate.root).await?,
        vec![(estate.offline, true), (estate.operational, false)]
    );
    let resolved: (Uuid, Option<String>) = sqlx::query_as(
        r#"SELECT "alertStateId", "rootCause" FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(alert)
    .fetch_one(&pool)
    .await?;
    assert_eq!(resolved.0, estate.resolved_state);
    assert_eq!(
        resolved.1.as_deref(),
        Some("**Recovered:** Network site **HQ** rolled back up to Operational.")
    );
    let alert_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alert_state, Some(estate.resolved_state));
    let _ = estate.up;
    Ok(())
}

#[tokio::test]
async fn a_maintenance_window_holds_its_sites_back_from_the_sites_above() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let estate = estate(&pool, &db).await?;
    let deps = deps(&pool)?;
    let mut conn = keyless(&db).await?;
    let ongoing: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenanceState" ("projectId", "name", "slug", "color", "order",
             "isOngoingState", "version")
           VALUES ($1, 'Ongoing', 'ongoing-' || gen_random_uuid(), '#000000', 2, TRUE, 1) RETURNING "_id""#,
    )
    .bind(estate.project)
    .fetch_one(&mut conn)
    .await?;
    let event: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ScheduledMaintenance" ("projectId", "title", "slug",
             "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version")
           VALUES ($1, 'Store refit', 'refit-' || gen_random_uuid(), $2, now(), now() + interval '1 hour', 1)
           RETURNING "_id""#,
    )
    .bind(estate.project)
    .bind(ongoing)
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId")
           VALUES ($1, $2)"#,
    )
    .bind(event)
    .bind(estate.child)
    .execute(&mut conn)
    .await?;
    let writer = SiteRollupWriter {
        service: deps.service.as_ref(),
        pool: &pool,
        alerts_disabled: false,
    };
    // The store under maintenance shows its planned outage.
    assert_eq!(
        recompute_rollup_for_site(&writer, estate.child, Utc::now()).await?,
        SiteRollupOutcome::Changed(estate.offline)
    );
    // HQ leaves the maintained store's devices out: nothing votes, but devices are held back,
    // so HQ is operational, and opens no alert.
    assert_eq!(
        recompute_rollup_for_site(&writer, estate.root, Utc::now()).await?,
        SiteRollupOutcome::Changed(estate.operational)
    );
    assert_eq!(
        site_status(&pool, estate.root).await?,
        (Some(estate.operational), None)
    );
    Ok(())
}

#[tokio::test]
async fn a_site_nothing_reports_on_goes_back_to_no_status_and_its_alert_resolves() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let estate = estate(&pool, &db).await?;
    let deps = deps(&pool)?;
    let writer = SiteRollupWriter {
        service: deps.service.as_ref(),
        pool: &pool,
        alerts_disabled: false,
    };
    recompute_rollup_for_site(&writer, estate.root, Utc::now()).await?;
    let (_, alert) = site_status(&pool, estate.root).await?;
    let alert = alert.ok_or("HQ's alert is open")?;
    // Both switches now take their status from monitors that report nothing.
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "monitoringMethod" = 'Monitor', "currentMonitorStatusId" = NULL
           WHERE "projectId" = $1"#,
    )
    .bind(estate.project)
    .execute(&pool)
    .await?;
    assert_eq!(
        recompute_rollup_for_site(&writer, estate.root, Utc::now()).await?,
        SiteRollupOutcome::Cleared
    );
    assert_eq!(site_status(&pool, estate.root).await?, (None, None));
    assert_eq!(
        timeline(&pool, estate.root).await?,
        vec![(estate.offline, true)]
    );
    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline" WHERE "alertId" = $1
             AND "alertStateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(alert)
    .bind(estate.resolved_state)
    .fetch_one(&pool)
    .await?;
    assert!(root_cause
        .unwrap_or_default()
        .starts_with("Nothing at network site **HQ** reports a status any more"));
    Ok(())
}

/// Issue #17026: a device goes down while its site is rolled up, once that has read its devices.
#[tokio::test]
async fn a_change_during_a_rollup_of_its_site_is_not_missed() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let estate = estate(&pool, &db).await?;
    let deps = deps(&pool)?;
    device_answers(&pool, estate.down, true).await?;

    // The store's rollup reads its devices, and waits here for the project's statuses.
    let mut statuses = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "MonitorStatus" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *statuses)
        .await?;
    let goes_down = async {
        let is_waiting = r#"SELECT EXISTS (
            SELECT 1 FROM pg_locks l JOIN pg_database d ON d."oid" = l."database"
            WHERE d."datname" = current_database() AND NOT l."granted"
              AND l."relation" = '"MonitorStatus"'::regclass)"#;
        while !sqlx::query_scalar::<_, bool>(is_waiting)
            .fetch_one(&pool)
            .await?
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        device_answers(&pool, estate.down, false).await?;
        request_network_site_rollups(&pool, estate.project, &[estate.child]).await;
        statuses.commit().await?;
        Ok::<_, AnyError>(())
    };
    let payload = json!({"data": {"projectId": estate.project}});
    let (ran, went_down) = tokio::join!(run(&deps, RECOMPUTE_DUE_ROLLUPS, payload), goes_down);
    went_down?;
    ran?;

    for site in [estate.child, estate.root] {
        assert_eq!(site_status(&pool, site).await?.0, Some(estate.offline));
    }
    assert_eq!(
        timeline(&pool, estate.child).await?,
        vec![(estate.operational, true), (estate.offline, false)]
    );
    Ok(())
}

/// Issue #17026: a job that finds its project's sites being rolled up leaves them to the job that
/// comes after it, whatever the other rollup read before they were due.
#[tokio::test]
async fn a_job_that_meets_another_rollup_of_its_project_comes_again() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let estate = estate(&pool, &db).await?;
    let deps = deps(&pool)?;
    let payload = json!({"data": {"projectId": estate.project}});
    let rollup = format!("network-site-rollup:{}", estate.project);
    let other = SharedLock::try_hold(&pool, &rollup)
        .await?
        .ok_or("nothing else rolls the project up")?;
    run(&deps, RECOMPUTE_DUE_ROLLUPS, payload.clone()).await?;
    assert_eq!(site_status(&pool, estate.child).await?, (None, None));
    assert_eq!(waiting_jobs(&pool, estate.project).await?, 1);
    other.release().await;

    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    run(&deps, RECOMPUTE_DUE_ROLLUPS, payload).await?;
    assert_eq!(
        site_status(&pool, estate.child).await?.0,
        Some(estate.offline)
    );
    assert_eq!(waiting_jobs(&pool, estate.project).await?, 0);
    Ok(())
}

/// Issue #17026: a site whose devices went down while its server was updated does not show what it
/// was for twelve hours.
#[tokio::test]
async fn after_an_update_every_site_is_worked_out_once() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    estate(&pool, &db).await?;
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "lastRollupAt" = now(), "nextRollupDueAt" = now() + interval '11 hours'"#,
    )
    .execute(&pool)
    .await?;
    let migration = ou_db_pg::rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "NetworkSitesAreWorkedOutOnceAfterAnUpdate")
        .ok_or("the migration is registered")?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(migration.sql))
        .execute(&pool)
        .await?;

    let due: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "NetworkSite"
           WHERE "nextRollupDueAt" BETWEEN now() AND now() + interval '15 minutes'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(due, 2);
    Ok(())
}
