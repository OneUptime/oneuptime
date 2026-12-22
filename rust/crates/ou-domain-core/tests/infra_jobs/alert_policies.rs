//! Network alert policies' monitors converged (`NetworkAlertPolicy:ReconcilePolicies`), as Node's
//! `NetworkAlertPolicyEngineService` makes them: through the monitors' own create pipeline, from
//! the policy's Network Device template, held to the project's plan - an unpaid subscription or a
//! plan at its limit provisions nothing more and says so on the policy.

use crate::support::{keyless, AnyError, TestResult};
use ou_billing::SubscriptionPlans;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::alert_policies::RECONCILE_POLICIES;
use ou_domain_core::network_alert_policy_engine::{
    MonitorPlanCheck, PolicyEngine, PolicyRunContext, UNPAID_SUBSCRIPTION_MESSAGE,
};
use ou_model_hooks::ModelHookDeps;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

/// The records' service with the monitors' hooks, as the server's is.
fn service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

struct Fleet {
    project: Uuid,
    operational: Uuid,
    template: Uuid,
    label: Uuid,
    policy: Uuid,
    site: Uuid,
    covered: Uuid,
    adoptable: Uuid,
    unowned_monitor: Uuid,
    gone: Uuid,
    orphan_monitor: Uuid,
}

async fn insert_device(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    site: Option<Uuid>,
    probe: Option<Uuid>,
    method: &str,
    archived: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "siteId", "probeId",
             "monitoringMethod", "isArchived", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), '10.0.0.' || (random() * 200)::int, $3, $4,
             $5, $6, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(site)
    .bind(probe)
    .bind(method)
    .bind(archived)
    .fetch_one(conn)
    .await
}

async fn insert_monitor(
    conn: &mut PgConnection,
    project: Uuid,
    device: Uuid,
    template: Uuid,
    policy: Option<Uuid>,
    status: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType", "autoProvisionedNetworkDeviceId",
             "monitorTemplateId", "networkAlertPolicyId", "currentMonitorStatusId", "version")
           VALUES ($1, 'hand made', 'hand-made-' || gen_random_uuid(), 'Network Device', $2, $3, $4, $5, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(device)
    .bind(template)
    .bind(policy)
    .bind(status)
    .fetch_one(conn)
    .await
}

/// A project with a Network Device template carrying a label, a policy covering one site, and
/// at that site: a device to provision, one with a monitor of the template nobody owns, one
/// that reports through a monitor of its own, an archived one, one with no probe; and the
/// policy's monitor of a device moved out of the site since.
async fn fleet(
    db: &ou_testkit::TestPgDatabase,
    plan_id: Option<&str>,
    status: Option<&str>,
) -> Result<Fleet, AnyError> {
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version", "paymentProviderPlanId",
             "paymentProviderSubscriptionStatus")
           VALUES ('Retail', 'retail-' || gen_random_uuid(), 1, $1, $2) RETURNING "_id""#,
    )
    .bind(plan_id)
    .bind(status)
    .fetch_one(&mut conn)
    .await?;
    let operational: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority",
             "isOperationalState", "version")
           VALUES ($1, 'Operational', 'operational-' || gen_random_uuid(), '#00ff00', 1, TRUE, 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let label: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Label" ("projectId", "name", "slug", "color", "version")
           VALUES ($1, 'Store', 'store-' || gen_random_uuid(), '#000000', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let template: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("projectId", "templateName", "slug", "monitorType", "monitorName",
             "monitoringInterval", "monitorSteps", "version")
           VALUES ($1, 'Device Health', 'device-health-' || gen_random_uuid(), 'Network Device',
             'Health', '*/5 * * * *', $2, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": operational.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {"id": "step-1", "networkDeviceMonitor": {"networkDeviceId": "template"}}
            }]
        }
    }))
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(template)
    .bind(label)
    .execute(&mut conn)
    .await?;
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "version")
           VALUES ($1, 'Store 12', 'store-12-' || gen_random_uuid(), 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("projectId", "name", "slug", "key", "probeVersion", "version")
           VALUES ($1, 'Store probe', 'store-probe-' || gen_random_uuid(), gen_random_uuid()::text, '1.0.0', 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let policy: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkAlertPolicy" ("projectId", "name", "isEnabled", "monitorTemplateId", "scope", "version")
           VALUES ($1, 'Store devices', TRUE, $2, $3, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(template)
    .bind(json!({"siteIds": [site.to_string()]}))
    .fetch_one(&mut conn)
    .await?;
    let covered = insert_device(
        &mut conn,
        project,
        "store-sw",
        Some(site),
        Some(probe),
        "Probe",
        false,
    )
    .await?;
    let adoptable = insert_device(
        &mut conn,
        project,
        "store-ap",
        Some(site),
        Some(probe),
        "Probe",
        false,
    )
    .await?;
    let unowned_monitor =
        insert_monitor(&mut conn, project, adoptable, template, None, operational).await?;
    insert_device(
        &mut conn,
        project,
        "store-ups",
        Some(site),
        Some(probe),
        "Monitor",
        false,
    )
    .await?;
    insert_device(
        &mut conn,
        project,
        "store-old",
        Some(site),
        Some(probe),
        "Probe",
        true,
    )
    .await?;
    insert_device(
        &mut conn,
        project,
        "store-tv",
        Some(site),
        None,
        "Probe",
        false,
    )
    .await?;
    let gone = insert_device(
        &mut conn,
        project,
        "moved-sw",
        None,
        Some(probe),
        "Probe",
        false,
    )
    .await?;
    let orphan_monitor = insert_monitor(
        &mut conn,
        project,
        gone,
        template,
        Some(policy),
        operational,
    )
    .await?;
    Ok(Fleet {
        project,
        operational,
        template,
        label,
        policy,
        site,
        covered,
        adoptable,
        unowned_monitor,
        gone,
        orphan_monitor,
    })
}

async fn policy_monitors(
    pool: &PgPool,
    policy: Uuid,
) -> Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "_id", "autoProvisionedNetworkDeviceId" FROM "Monitor"
           WHERE "networkAlertPolicyId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
    )
    .bind(policy)
    .fetch_all(pool)
    .await
}

async fn stamp(
    pool: &PgPool,
    policy: Uuid,
) -> Result<(bool, Option<String>, Option<i32>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "lastSyncAt" IS NOT NULL, "lastSyncError", "coveredDeviceCount"
           FROM "NetworkAlertPolicy" WHERE "_id" = $1"#,
    )
    .bind(policy)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn the_job_is_node_s() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &crate::support::deps(&pool));
    let spec = find_job_spec(RECONCILE_POLICIES, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(spec));
    assert_eq!(
        spec.kind,
        JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false
        }
    );
    Ok(())
}

#[tokio::test]
async fn the_sweep_provisions_adopts_and_removes_through_the_monitors_pipeline() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service(&pool)?),
        Arc::new(LocalCacheBackend::new(16)),
    );
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps);
    let spec = find_job_spec(RECONCILE_POLICIES, false).ok_or("the catalog has the job")?;
    let ctx = ou_workers::cron::WorkerJobContext::new(
        RECONCILE_POLICIES,
        spec.queue,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    );
    registry.resolve(spec).execute(spec, &ctx).await?;

    let monitors = policy_monitors(&pool, fleet.policy).await?;
    let devices: Vec<Option<Uuid>> = monitors.iter().map(|(_, device)| *device).collect();
    assert_eq!(devices.len(), 2, "{monitors:?}");
    assert!(devices.contains(&Some(fleet.adoptable)));
    assert!(devices.contains(&Some(fleet.covered)));
    assert!(
        monitors.iter().any(|(id, _)| *id == fleet.unowned_monitor),
        "the unowned monitor is adopted, not made twice"
    );
    let made = monitors
        .iter()
        .find(|(_, device)| *device == Some(fleet.covered))
        .map(|(id, _)| *id)
        .ok_or("the covered device's monitor")?;
    let (name, monitor_type, template, steps, status): (String, String, Option<Uuid>, Value, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT "name", "monitorType", "monitorTemplateId", "monitorSteps", "currentMonitorStatusId"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(made)
        .fetch_one(&pool)
        .await?;
    assert_eq!(name, "store-sw - Health");
    assert_eq!(monitor_type, "Network Device");
    assert_eq!(template, Some(fleet.template));
    assert!(
        steps.to_string().contains(&fleet.covered.to_string()),
        "the steps are bound to the device: {steps}"
    );
    // The monitors' own pipeline gave it its status, its first timeline row and the template's label.
    assert_eq!(status, Some(fleet.operational));
    let timeline: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#,
    )
    .bind(made)
    .fetch_one(&pool)
    .await?;
    assert_eq!(timeline, 1);
    let labels: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "MonitorLabel" WHERE "monitorId" = $1"#)
            .bind(made)
            .fetch_all(&pool)
            .await?;
    assert_eq!(labels, vec![fleet.label]);
    // The policy's monitor of a device the scope no longer covers is deleted, through the
    // monitors' own delete.
    let orphan_left: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(fleet.orphan_monitor)
    .fetch_one(&pool)
    .await?;
    assert_eq!(orphan_left, 0);
    assert_eq!(stamp(&pool, fleet.policy).await?, (true, None, Some(2)));
    let _ = (fleet.site, fleet.gone, fleet.project);
    Ok(())
}

fn free_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([(
        "SUBSCRIPTION_PLAN_FREE",
        "Free,price_free_monthly,price_free_yearly,0,0,1,0",
    )])
}

#[tokio::test]
async fn a_plan_at_its_limit_or_unpaid_provisions_nothing_more_and_says_so() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;

    // The Free plan allows one; once the orphan is deleted the project has the hand-made one,
    // which the policy adopts.
    let capped = fleet(&db, Some("price_free_monthly"), Some("active")).await?;
    let plans = MonitorPlanCheck::new(true, free_plans(), 1);
    let mut run = PolicyRunContext::new(capped.project);
    PolicyEngine::new(&service, &pool, &plans)
        .sync_policy(capped.policy, &mut run)
        .await?;
    assert!(run.is_stopped);
    let (_, error, _) = stamp(&pool, capped.policy).await?;
    assert_eq!(
        error.as_deref(),
        Some("This project has reached the Free plan's limit of 1 active monitor, so no more can be added. Upgrade the plan in Project Settings > Billing and Invoices > Billing to add more. Manual monitors do not count towards the limit; monitors that are turned off or archived do. Alert policies provision the rest of their monitors on the next sync once there is room.")
    );
    let made: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Monitor" WHERE "autoProvisionedNetworkDeviceId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(capped.covered)
    .fetch_one(&pool)
    .await?;
    assert_eq!(made, 0, "no monitor past the plan's limit");

    // An unpaid subscription provisions nothing.
    let unpaid = fleet(&db, Some("price_free_monthly"), Some("unpaid")).await?;
    let plans = MonitorPlanCheck::new(true, free_plans(), 100);
    let mut run = PolicyRunContext::new(unpaid.project);
    PolicyEngine::new(&service, &pool, &plans)
        .sync_policy(unpaid.policy, &mut run)
        .await?;
    assert_eq!(
        stamp(&pool, unpaid.policy).await?.1.as_deref(),
        Some(UNPAID_SUBSCRIPTION_MESSAGE)
    );
    let made: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Monitor" WHERE "autoProvisionedNetworkDeviceId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(unpaid.covered)
    .fetch_one(&pool)
    .await?;
    assert_eq!(made, 0);

    // A template that is not a Network Device template provisions nothing, and says why.
    let ping = fleet(&db, None, None).await?;
    sqlx::query(r#"UPDATE "MonitorTemplate" SET "monitorType" = 'Ping' WHERE "_id" = $1"#)
        .bind(ping.template)
        .execute(&pool)
        .await?;
    let plans = MonitorPlanCheck::off();
    let mut run = PolicyRunContext::new(ping.project);
    PolicyEngine::new(&service, &pool, &plans)
        .sync_policy(ping.policy, &mut run)
        .await?;
    assert_eq!(
        stamp(&pool, ping.policy).await?.1,
        Some(format!(
            "Monitor template {} is missing or is not a Network Device template, so policy \"Store devices\" could not provision a monitor.",
            ping.template
        ))
    );
    Ok(())
}
