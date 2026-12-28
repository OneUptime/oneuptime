//! Network alert policies' monitors converged (`NetworkAlertPolicy:ReconcilePolicies`), as Node's
//! `NetworkAlertPolicyEngineService` makes them: through the monitors' own create pipeline, from
//! the policy's Network Device template, held to the project's plan - an unpaid subscription or a
//! plan at its limit provisions nothing more and says so on the policy. A saved policy is synced
//! by a job of its own (`NetworkAlertPolicy:SyncSavedPolicy`). And a deleted policy's monitors go
//! with it, before it does (`NetworkAlertPolicyService.onBeforeDelete`), as do those made for a
//! deleted device (`NetworkDeviceService.onBeforeDelete`).

use crate::support::{keyless, run_job, run_waiting, signed_in, AnyError, TestResult};
use async_trait::async_trait;
use ou_billing::SubscriptionPlans;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy, UserPermission,
};
use ou_domain_core::infra_jobs::alert_policies::{RECONCILE_POLICIES, SYNC_SAVED_POLICY};
use ou_domain_core::network_alert_policy_engine::{
    policies_to_sync, MonitorPlanCheck, PolicyEngine, PolicyRunContext, UNPAID_SUBSCRIPTION_MESSAGE,
};
use ou_domain_core::network_parity::register_network_hooks;
use ou_model_hooks::ModelHookDeps;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;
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

/// Another template like `template`: a device has one monitor of each at most.
async fn another_template(conn: &mut PgConnection, template: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("projectId", "templateName", "slug", "monitorType", "monitorName",
             "monitoringInterval", "monitorSteps", "version")
           SELECT "projectId", 'Interfaces', 'interfaces-' || gen_random_uuid(), "monitorType",
             'Interfaces', "monitoringInterval", "monitorSteps", 1
           FROM "MonitorTemplate" WHERE "_id" = $1 RETURNING "_id""#,
    )
    .bind(template)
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
                "value": {
                    "id": "step-1",
                    "networkDeviceMonitor": {"networkDeviceId": "template"},
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {"monitorCriteriaInstanceArray": []}
                    }
                }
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
    let ctx = WorkerJobContext::new(
        RECONCILE_POLICIES,
        spec.queue,
        json!({}),
        JobDeadline::none(),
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

/// A policy's monitors are held to the same steps as a person's: one that would page an on-call
/// policy the project no longer has is not made, and the alert policy says why (#17033).
#[tokio::test]
async fn a_template_that_pages_a_deleted_on_call_policy_makes_no_monitor_and_says_so() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let gone = Uuid::new_v4();
    let criteria = json!([{
        "_type": "MonitorCriteriaInstance",
        "value": {
            "name": "Down",
            "filterCondition": "Any",
            "filters": [{"checkOn": "SNMP Device Is Online", "filterType": "False"}],
            "createIncidents": true,
            "incidents": [{"title": "Down", "onCallPolicyIds": [gone.to_string()]}]
        }
    }]);
    sqlx::query(
        r#"UPDATE "MonitorTemplate" SET "monitorSteps" = jsonb_set("monitorSteps",
             '{value,monitorStepsInstanceArray,0,value,monitorCriteria,value,monitorCriteriaInstanceArray}', $2)
           WHERE "_id" = $1"#,
    )
    .bind(fleet.template)
    .bind(criteria)
    .execute(&pool)
    .await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service(&pool)?),
        Arc::new(LocalCacheBackend::new(16)),
    );
    crate::support::run_job(&deps, RECONCILE_POLICIES).await??;

    let monitors = policy_monitors(&pool, fleet.policy).await?;
    assert_eq!(
        monitors,
        vec![(fleet.unowned_monitor, Some(fleet.adoptable))]
    );
    let (_, said, _) = stamp(&pool, fleet.policy).await?;
    let said = said.ok_or("the policy says nothing")?;
    let told = format!("This monitor's criteria references records that are not in this project: On-Call Policy (criteria \"Down\" incident on-call policy) \"{gone}\".");
    assert!(said.contains(&told), "{said}");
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

/// What the monitors' own delete was asked for, seen from one of its hooks.
#[derive(Default)]
struct WatchedDeletes {
    /// Each monitor it was asked to delete, and the policy the monitor still named then.
    asked: Mutex<Vec<(String, Option<String>)>>,
    deleted: Mutex<Vec<Uuid>>,
    /// A monitor whose delete is refused.
    refuses: Option<Uuid>,
}

const MONITOR_KEPT: &str = "This monitor is kept.";
const MAY_NOT_DELETE_EVERY_MONITOR: &str = "You do not have permission to delete every auto-provisioned monitor linked to this Network Device.";

#[async_trait]
impl ModelHooks for WatchedDeletes {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("networkAlertPolicyId".to_string(), Value::Bool(true)),
        ]);
        let monitors = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        for monitor in &monitors {
            let id = monitor.get("_id").and_then(ou_db_pg::relation_id::read);
            let policy = monitor
                .get("networkAlertPolicyId")
                .and_then(ou_db_pg::relation_id::read);
            if self.refuses.map(|kept| kept.to_string()) == id {
                return Err(DbError::BadData(MONITOR_KEPT.to_string()));
            }
            self.asked.lock().push((id.unwrap_or_default(), policy));
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.deleted.lock().extend_from_slice(deleted_ids);
        Ok(())
    }
}

/// The records' service with the monitors' and the policies' hooks, `watched` among the monitors'.
fn service_watching(pool: &PgPool, watched: &Arc<WatchedDeletes>) -> Result<PgService, AnyError> {
    service_with(pool, Arc::clone(watched) as Arc<dyn ModelHooks>)
}

/// The same service with `more` among the monitors' hooks.
fn service_with(pool: &PgPool, more: Arc<dyn ModelHooks>) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    register_network_hooks(&mut hooks)?;
    hooks.register_additional("Monitor", more)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// An owner of `project`, signed in.
fn owner_of(project: Uuid) -> InteractionProps {
    signed_in(Uuid::new_v4(), project, "ProjectOwner")
}

/// Which of `ids` are still rows of `table`, of any policy or none.
async fn left(pool: &PgPool, table: &str, ids: &[Uuid]) -> Result<Vec<Uuid>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id" FROM "{table}" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY array_position($1, "_id")"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await
}

/// Somebody deletes a policy: every monitor it made goes with it, through the monitors' own
/// delete and while each still names the policy, since the reference is cleared as the policy's
/// row goes. No other monitor goes: not another policy's, not one made by hand, not those of a
/// policy the caller may not delete, asked for in the same delete.
#[tokio::test]
async fn a_deleted_policys_monitors_go_before_it_through_their_own_delete() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ours = fleet(&db, None, None).await?;
    let theirs = fleet(&db, None, None).await?;
    let mut conn = keyless(&db).await?;
    let on_covered = insert_monitor(
        &mut conn,
        ours.project,
        ours.covered,
        ours.template,
        Some(ours.policy),
        ours.operational,
    )
    .await?;
    let other_policy: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkAlertPolicy" ("projectId", "name", "scope", "version")
           VALUES ($1, 'Warehouse devices', '{}', 1) RETURNING "_id""#,
    )
    .bind(ours.project)
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "networkAlertPolicyId" = $2 WHERE "_id" = $1"#)
        .bind(ours.unowned_monitor)
        .bind(other_policy)
        .execute(&mut conn)
        .await?;
    let by_hand = insert_monitor(
        &mut conn,
        ours.project,
        ours.gone,
        Uuid::new_v4(),
        None,
        ours.operational,
    )
    .await?;

    let watched = Arc::new(WatchedDeletes::default());
    let service = service_watching(&pool, &watched)?;
    let policies = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;
    let both = json!({
        "_id": {"_type": "Includes", "value": [ours.policy.to_string(), theirs.policy.to_string()]}
    });
    let deleted = service
        .delete_by(
            policies,
            DeleteBy::new(
                both.as_object().cloned().ok_or("a query")?,
                owner_of(ours.project),
            ),
        )
        .await?;

    assert_eq!(deleted, 1);
    assert_eq!(
        left(
            &pool,
            "NetworkAlertPolicy",
            &[ours.policy, other_policy, theirs.policy]
        )
        .await?,
        [other_policy, theirs.policy]
    );
    assert_eq!(
        left(
            &pool,
            "Monitor",
            &[
                ours.orphan_monitor,
                on_covered,
                ours.unowned_monitor,
                by_hand,
                theirs.orphan_monitor,
            ]
        )
        .await?,
        [ours.unowned_monitor, by_hand, theirs.orphan_monitor]
    );
    assert_eq!(
        policy_monitors(&pool, theirs.policy).await?,
        [(theirs.orphan_monitor, Some(theirs.gone))]
    );

    let mut went = [ours.orphan_monitor, on_covered];
    went.sort();
    let mut asked = watched.asked.lock().clone();
    asked.sort();
    assert_eq!(
        asked,
        went.map(|monitor| (monitor.to_string(), Some(ours.policy.to_string())))
    );
    let mut deleted = watched.deleted.lock().clone();
    deleted.sort();
    assert_eq!(deleted, went);
    Ok(())
}

/// A monitor that cannot be deleted keeps its policy: the policy's delete is refused with the
/// monitor's own reason, and its monitors still say whose they are.
#[tokio::test]
async fn a_policy_stays_while_a_monitor_of_it_cannot_be_deleted() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let watched = Arc::new(WatchedDeletes {
        refuses: Some(fleet.orphan_monitor),
        ..WatchedDeletes::default()
    });
    let service = service_watching(&pool, &watched)?;
    let policies = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;

    let refusal = service
        .delete_by(
            policies,
            DeleteBy::by_id(fleet.policy, owner_of(fleet.project)),
        )
        .await;

    assert!(
        matches!(&refusal, Err(DbError::BadData(message)) if message == MONITOR_KEPT),
        "{refusal:?}"
    );
    assert_eq!(
        left(&pool, "NetworkAlertPolicy", &[fleet.policy]).await?,
        [fleet.policy]
    );
    assert_eq!(
        policy_monitors(&pool, fleet.policy).await?,
        [(fleet.orphan_monitor, Some(fleet.gone))]
    );
    Ok(())
}

/// A policy of a large network: its monitors are deleted a page at a time, to the last.
#[tokio::test]
async fn every_page_of_a_deleted_policys_monitors_goes() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let mut conn = keyless(&db).await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType",
             "networkAlertPolicyId", "currentMonitorStatusId", "version")
           SELECT $1, 'switch ' || n, 'switch-' || gen_random_uuid(), 'Network Device', $2, $3, 1
           FROM generate_series(1, 500) AS n"#,
    )
    .bind(fleet.project)
    .bind(fleet.policy)
    .bind(fleet.operational)
    .execute(&mut conn)
    .await?;
    // With the policy's own monitor from before: one more than a page holds.
    assert_eq!(policy_monitors(&pool, fleet.policy).await?.len(), 501);

    let watched = Arc::new(WatchedDeletes::default());
    let service = service_watching(&pool, &watched)?;
    let policies = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;
    service
        .delete_by(
            policies,
            DeleteBy::by_id(fleet.policy, InteractionProps::root()),
        )
        .await?;

    assert_eq!(watched.deleted.lock().len(), 501);
    let kept: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(fleet.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(kept, [fleet.unowned_monitor]);
    Ok(())
}

/// Somebody deletes a device: the monitors made for it go before it, a policy's and a rule's,
/// through the monitors' own delete, with their history. A monitor a person tied to the device
/// stays, and only loses its device.
#[tokio::test]
async fn a_deleted_devices_own_monitors_go_before_it_and_one_tied_by_hand_stays() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let mut conn = keyless(&db).await?;
    // The device with a rule's monitor gets the policy's too, and one tied to it by hand.
    let interfaces = another_template(&mut conn, fleet.template).await?;
    let of_policy = insert_monitor(
        &mut conn,
        fleet.project,
        fleet.adoptable,
        interfaces,
        Some(fleet.policy),
        fleet.operational,
    )
    .await?;
    let by_hand: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("projectId", "name", "slug", "monitorType", "networkDeviceId",
             "currentMonitorStatusId", "version")
           VALUES ($1, 'Access point', 'access-point-' || gen_random_uuid(), 'Ping', $2, $3, 1)
           RETURNING "_id""#,
    )
    .bind(fleet.project)
    .bind(fleet.adoptable)
    .bind(fleet.operational)
    .fetch_one(&mut conn)
    .await?;
    let monitors = [fleet.unowned_monitor, of_policy, by_hand];
    let history: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline" ("projectId", "monitorId", "monitorStatusId", "version")
           SELECT $1, monitor, $3, 1 FROM unnest($2::uuid[]) WITH ORDINALITY AS m(monitor, place)
           ORDER BY place RETURNING "_id""#,
    )
    .bind(fleet.project)
    .bind(&monitors[..])
    .bind(fleet.operational)
    .fetch_all(&mut conn)
    .await?;

    let watched = Arc::new(WatchedDeletes::default());
    let service = service_watching(&pool, &watched)?;
    let devices = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let delete = DeleteBy::by_id(fleet.adoptable, owner_of(fleet.project));
    assert_eq!(service.delete_by(devices, delete).await?, 1);

    let kept = left(&pool, "NetworkDevice", &[fleet.adoptable, fleet.covered]).await?;
    assert_eq!(kept, [fleet.covered]);
    assert_eq!(left(&pool, "Monitor", &monitors).await?, [by_hand]);
    let device: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "networkDeviceId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(by_hand)
            .fetch_one(&pool)
            .await?;
    assert_eq!(device, None);
    assert_eq!(
        left(&pool, "MonitorStatusTimeline", &history).await?,
        [history[2]]
    );
    // The policy's first, as OneUptime itself; then the rule's, as the person.
    assert_eq!(
        *watched.asked.lock(),
        [
            (of_policy.to_string(), Some(fleet.policy.to_string())),
            (fleet.unowned_monitor.to_string(), None),
        ]
    );
    assert_eq!(*watched.deleted.lock(), [of_policy, fleet.unowned_monitor]);
    let is_due: Option<bool> = sqlx::query_scalar(
        r#"SELECT "nextRollupDueAt" <= now() FROM "NetworkSite" WHERE "_id" = $1"#,
    )
    .bind(fleet.site)
    .fetch_one(&pool)
    .await?;
    assert_eq!(is_due, Some(true), "the device's site is worked out again");
    Ok(())
}

/// Somebody who may delete devices, but not every monitor made for them, deletes nothing: the
/// monitors of every device are checked before the first one goes.
#[tokio::test]
async fn devices_stay_with_all_their_monitors_when_one_may_not_be_deleted() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, None, None).await?;
    let mut conn = keyless(&db).await?;
    let labelled = insert_monitor(
        &mut conn,
        fleet.project,
        fleet.covered,
        fleet.template,
        None,
        fleet.operational,
    )
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(labelled)
        .bind(fleet.label)
        .execute(&mut conn)
        .await?;
    let interfaces = another_template(&mut conn, fleet.template).await?;
    let of_policy = insert_monitor(
        &mut conn,
        fleet.project,
        fleet.covered,
        interfaces,
        Some(fleet.policy),
        fleet.operational,
    )
    .await?;
    let devices = [fleet.covered, fleet.adoptable];
    let monitors = [labelled, of_policy, fleet.unowned_monitor];

    let watched = Arc::new(WatchedDeletes::default());
    let service = service_watching(&pool, &watched)?;
    let table = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let deletes = |ids: &[Uuid], more: Option<UserPermission>| {
        let mut props = signed_in(Uuid::new_v4(), fleet.project, "DeleteNetworkDevice");
        let access = props.user_tenant_access_permission.values_mut();
        for access in access {
            let reads = ["ReadNetworkDevice", "ReadProjectMonitor"];
            access.permissions.extend(reads.map(UserPermission::allow));
            access.permissions.extend(more.clone());
        }
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        DeleteBy::new(query, props)
    };
    // The second device's monitor has no label the person may delete monitors of.
    let some = UserPermission::allow("DeleteProjectMonitor").with_labels([fleet.label.to_string()]);
    for more in [Some(some.clone()), None] {
        let refusal = service.delete_by(table, deletes(&devices, more)).await;
        assert!(
            matches!(&refusal, Err(DbError::NotAuthorized(message)) if message == MAY_NOT_DELETE_EVERY_MONITOR),
            "{refusal:?}"
        );
        assert_eq!(left(&pool, "NetworkDevice", &devices).await?, devices);
        assert_eq!(left(&pool, "Monitor", &monitors).await?, monitors);
        assert!(watched.asked.lock().is_empty());
    }

    // The first device alone goes, and its policy's monitor needs no permission of the person's.
    let first = deletes(&[fleet.covered], Some(some));
    assert_eq!(service.delete_by(table, first).await?, 1);
    assert_eq!(
        left(&pool, "Monitor", &monitors).await?,
        [fleet.unowned_monitor]
    );
    Ok(())
}

/// Runs the jobs that sync a saved policy, as many as wait, and answers what each was told.
async fn run_waiting_syncs(deps: &ExecutorDeps) -> Result<Vec<Value>, AnyError> {
    run_waiting(deps, SYNC_SAVED_POLICY).await
}

/// The devices that a policy has a monitor of, and whether each is paused.
async fn paused_by_device(
    pool: &PgPool,
    policy: Uuid,
) -> Result<BTreeMap<Uuid, bool>, sqlx::Error> {
    let monitors: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "autoProvisionedNetworkDeviceId", COALESCE("disableActiveMonitoring", FALSE)
           FROM "Monitor" WHERE "networkAlertPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy)
    .fetch_all(pool)
    .await?;
    Ok(monitors.into_iter().collect())
}

/// Issue #17708: whoever saves a policy does not wait until every device it covers has its
/// monitor. A job makes, pauses and deletes them right after the save.
#[tokio::test]
async fn a_saved_policy_is_synced_by_a_job_after_the_save() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let fleet = fleet(&db, None, None).await?;
    let template = another_template(&mut keyless(&db).await?, fleet.template).await?;
    let service = Arc::new(service_watching(&pool, &Arc::default())?);
    let cache = Arc::new(LocalCacheBackend::new(16));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache);
    let policies = find_table("NetworkAlertPolicy").ok_or("NetworkAlertPolicy")?;
    let root = InteractionProps::root();

    let policy = json!({
        "projectId": fleet.project, "name": "Every device", "monitorTemplateId": template,
    });
    let policy = policy.as_object().cloned().ok_or("a policy")?;
    let made = service.create(policies, policy, &root, Vec::new()).await?;
    let policy = made.record.get("_id").and_then(relation_id::read);
    let policy = Uuid::parse_str(&policy.ok_or("the policy has no id")?)?;
    let told = |is_on_new_template: bool| {
        [json!({ "networkAlertPolicyId": policy, "isOnNewTemplate": is_on_new_template })]
    };
    assert!(paused_by_device(&pool, policy).await?.is_empty());
    assert_eq!(run_waiting_syncs(&deps).await?, told(true));
    let everywhere = [fleet.covered, fleet.adoptable, fleet.gone];
    let all = |is_paused: bool| BTreeMap::from(everywhere.map(|device| (device, is_paused)));
    assert_eq!(paused_by_device(&pool, policy).await?, all(false));
    assert_eq!(stamp(&pool, policy).await?, (true, None, Some(3)));

    let at_the_site = BTreeMap::from([(fleet.covered, false), (fleet.adoptable, false)]);
    let mut before = all(false);
    for (change, after) in [
        (json!({ "isEnabled": false }), all(true)),
        (json!({ "isEnabled": true }), all(false)),
        (json!({ "scope": { "siteIds": [fleet.site] } }), at_the_site),
    ] {
        let change = change.as_object().cloned().ok_or("a change")?;
        let update = UpdateBy::by_id(policy, change, root.clone());
        assert_eq!(service.update_by(policies, update).await?, 1);
        assert_eq!(paused_by_device(&pool, policy).await?, before);
        assert_eq!(run_waiting_syncs(&deps).await?, told(false));
        assert_eq!(paused_by_device(&pool, policy).await?, after);
        before = after;
    }
    Ok(())
}

/// Another run, which gives a device its monitor right before this one does: a policy's, or one
/// that no policy owns.
struct AnotherRun {
    policy: Option<Uuid>,
    status: Uuid,
}

#[async_trait]
impl ModelHooks for AnotherRun {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let id = |column: &str| {
            let id = create_by.data.get(column).and_then(relation_id::read);
            id.and_then(|id| Uuid::parse_str(&id).ok())
                .ok_or_else(|| DbError::BadData(format!("The monitor has no {column}.")))
        };
        let (project, device) = (id("projectId")?, id("autoProvisionedNetworkDeviceId")?);
        let template = id("monitorTemplateId")?;
        let failed = |err: sqlx::Error| DbError::Database(err.to_string());
        let pool = ctx.service.primary_pool();
        let pool = pool.ok_or_else(|| DbError::Database("no pool".to_string()))?;
        let mut conn = pool.acquire().await.map_err(failed)?;
        let (policy, status) = (self.policy, self.status);
        insert_monitor(&mut conn, project, device, template, policy, status)
            .await
            .map_err(failed)?;
        Ok(OnCreate::new(create_by))
    }
}

/// Issue #17708: a policy that is saved while the sweep is at it is synced twice at once. Two runs
/// that meet at a device leave one monitor, the policy's, and nothing to complain about.
#[tokio::test]
async fn a_monitor_that_another_run_made_meanwhile_is_the_policys() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for is_owned in [true, false] {
        let fleet = fleet(&db, None, None).await?;
        let another = AnotherRun {
            policy: is_owned.then_some(fleet.policy),
            status: fleet.operational,
        };
        let service = service_with(&pool, Arc::new(another))?;
        let plans = MonitorPlanCheck::off();
        let mut run = PolicyRunContext::new(fleet.project);
        PolicyEngine::new(&service, &pool, &plans)
            .sync_policy(fleet.policy, &mut run)
            .await?;

        assert_eq!(policy_monitors(&pool, fleet.policy).await?.len(), 2);
        let covered = [(fleet.covered, false), (fleet.adoptable, false)];
        let devices = paused_by_device(&pool, fleet.policy).await?;
        assert_eq!(devices, BTreeMap::from(covered));
        assert_eq!(stamp(&pool, fleet.policy).await?, (true, None, Some(2)));
    }
    Ok(())
}

/// A fleet whose policy has its monitors, with what changes and syncs it.
struct SyncedFleet<'a> {
    fleet: Fleet,
    pool: &'a PgPool,
    deps: ExecutorDeps,
    person: Uuid,
}

impl<'a> SyncedFleet<'a> {
    async fn start(db: &ou_testkit::TestPgDatabase, pool: &'a PgPool) -> Result<Self, AnyError> {
        Self::start_with(db, pool, service_watching(pool, &Arc::default())?).await
    }

    async fn start_with(
        db: &ou_testkit::TestPgDatabase,
        pool: &'a PgPool,
        service: PgService,
    ) -> Result<Self, AnyError> {
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let fleet = fleet(db, None, None).await?;
        let person = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
               VALUES ($1, 'Ada', $2 || '@example.com', $2, 1)"#,
        )
        .bind(person)
        .bind(person.to_string())
        .execute(pool)
        .await?;
        let cache = Arc::new(LocalCacheBackend::new(16));
        let stores = Self {
            fleet,
            pool,
            deps: ExecutorDeps::new(pool.clone(), Arc::new(service), cache),
            person,
        };
        stores.sweep().await?;
        assert_eq!(stores.off().await?, stores.site(false, false));
        Ok(stores)
    }

    /// The two devices at the policy's site, and whether the monitor of each is off.
    fn site(&self, covered: bool, adoptable: bool) -> BTreeMap<Uuid, bool> {
        BTreeMap::from([
            (self.fleet.covered, covered),
            (self.fleet.adoptable, adoptable),
        ])
    }

    /// The devices that the policy has a monitor of, and whether each is off.
    async fn off(&self) -> Result<BTreeMap<Uuid, bool>, sqlx::Error> {
        paused_by_device(self.pool, self.fleet.policy).await
    }

    async fn sweep(&self) -> TestResult {
        run_job(&self.deps, RECONCILE_POLICIES).await??;
        Ok(())
    }

    async fn update(
        &self,
        table: &str,
        id: Uuid,
        change: Value,
        props: InteractionProps,
    ) -> TestResult {
        let table = find_table(table).ok_or("no such table")?;
        let change = change.as_object().cloned().ok_or("a change")?;
        let update = UpdateBy::by_id(id, change, props);
        assert_eq!(self.deps.service.update_by(table, update).await?, 1);
        Ok(())
    }

    /// Saves the policy, and runs the job that syncs it.
    async fn save_policy(&self, change: Value) -> TestResult {
        let (policy, root) = (self.fleet.policy, InteractionProps::root());
        self.update("NetworkAlertPolicy", policy, change, root)
            .await?;
        assert_eq!(run_waiting_syncs(&self.deps).await?.len(), 1);
        Ok(())
    }

    /// Writes what a policy covers a device by, which syncs its policies.
    async fn change_device(&self, device: Uuid) -> TestResult {
        let change = json!({ "isArchived": false });
        self.update("NetworkDevice", device, change, InteractionProps::root())
            .await
    }

    /// A person switches the policy's monitor of `device`.
    async fn switch(&self, device: Uuid, is_off: bool) -> TestResult {
        let monitors = policy_monitors(self.pool, self.fleet.policy).await?;
        let monitor = monitors.iter().find(|(_, of)| *of == Some(device));
        let (monitor, _) = monitor.ok_or("the policy has no monitor of the device")?;
        let change = json!({ "disableActiveMonitoring": is_off });
        let person = signed_in(self.person, self.fleet.project, "ProjectOwner");
        self.update("Monitor", *monitor, change, person).await
    }
}

/// Issue #20583: whatever passes over its policy, a monitor that a person turned off stays off
/// until a person turns it on.
#[tokio::test]
async fn a_monitor_that_a_person_turned_off_stays_off_until_a_person_turns_it_on() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stores = SyncedFleet::start(&db, &pool).await?;
    let replaced = stores.fleet.covered;
    let it_is_off = stores.site(true, false);

    stores.switch(replaced, true).await?;
    stores.sweep().await?;
    assert_eq!(stores.off().await?, it_is_off, "after the sweep");
    stores
        .save_policy(json!({ "name": "Stores", "isEnabled": true }))
        .await?;
    assert_eq!(stores.off().await?, it_is_off, "after a save");
    stores.change_device(replaced).await?;
    assert_eq!(stores.off().await?, it_is_off, "after a change");

    stores.switch(replaced, false).await?;
    stores.sweep().await?;
    assert_eq!(stores.off().await?, stores.site(false, false));
    Ok(())
}

/// A policy that is off turns off the monitors that run, and turns those on again once it is on.
/// What people decide about a monitor stays, before the policy is turned off and while it is off.
#[tokio::test]
async fn a_policy_that_is_on_again_turns_on_what_it_turned_off_and_nothing_else() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stores = SyncedFleet::start(&db, &pool).await?;
    stores.save_policy(json!({ "scope": {} })).await?;
    let fleet = &stores.fleet;
    let off = |by_hand: bool, needed: bool, other: bool| {
        BTreeMap::from([
            (fleet.covered, by_hand),
            (fleet.adoptable, needed),
            (fleet.gone, other),
        ])
    };
    assert_eq!(stores.off().await?, off(false, false, false));

    stores.switch(fleet.covered, true).await?;
    // The second time nothing is left of what people decided the first time.
    for _ in 0..2 {
        stores.save_policy(json!({ "isEnabled": false })).await?;
        assert_eq!(stores.off().await?, off(true, true, true));

        // Somebody needs one of them although the policy is off.
        stores.switch(fleet.adoptable, false).await?;
        stores.save_policy(json!({ "name": "Stores" })).await?;
        stores.change_device(fleet.adoptable).await?;
        stores.sweep().await?;
        assert_eq!(stores.off().await?, off(true, false, true));

        stores.save_policy(json!({ "isEnabled": true })).await?;
        assert_eq!(stores.off().await?, off(true, false, false));
        stores.sweep().await?;
        assert_eq!(stores.off().await?, off(true, false, false));
    }

    // One that somebody turned on and off again while the policy is off is theirs too.
    stores.save_policy(json!({ "isEnabled": false })).await?;
    stores.switch(fleet.gone, false).await?;
    stores.switch(fleet.gone, true).await?;
    stores.save_policy(json!({ "isEnabled": true })).await?;
    assert_eq!(stores.off().await?, off(true, false, true));
    Ok(())
}

/// What an earlier version leaves: nothing says who turned off the monitors of a policy that is
/// off, so they run again when it is turned on, as they did there. One of them that runs was
/// turned on by a person, and one that is off although its policy is on was turned off by one.
#[tokio::test]
async fn a_policy_that_was_off_at_the_update_turns_its_monitors_on_again() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (off, on) = (
        SyncedFleet::start(&db, &pool).await?,
        SyncedFleet::start(&db, &pool).await?,
    );
    sqlx::query(r#"UPDATE "NetworkAlertPolicy" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(off.fleet.policy)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "disableActiveMonitoring" = TRUE
           WHERE "autoProvisionedNetworkDeviceId" = ANY($1)"#,
    )
    .bind([off.fleet.covered, on.fleet.covered])
    .execute(&pool)
    .await?;

    let update =
        include_str!("../../../ou-db-pg/migrations/1809358570000-KeepMonitorsPeopleTurnedOff.sql");
    sqlx::raw_sql(update).execute(&pool).await?;
    for stores in [&off, &on] {
        stores.sweep().await?;
        assert_eq!(stores.off().await?, stores.site(true, false));
    }
    for (stores, covered) in [(&off, false), (&on, true)] {
        stores.save_policy(json!({ "isEnabled": true })).await?;
        assert_eq!(stores.off().await?, stores.site(covered, false));
    }
    Ok(())
}

/// A run writes so many monitors at most. The sweep turns off what it left of a policy that was
/// turned off, and then has nothing more to do for the policy.
#[tokio::test]
async fn the_sweep_turns_off_what_a_run_left_of_a_policy_that_is_off() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stores = SyncedFleet::start(&db, &pool).await?;
    let Fleet {
        policy, project, ..
    } = stores.fleet;
    sqlx::query(r#"UPDATE "NetworkAlertPolicy" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(policy)
        .execute(&pool)
        .await?;
    let plans = MonitorPlanCheck::off();
    let mut run = PolicyRunContext::with_budget(project, 1);
    PolicyEngine::new(&stores.deps.service, &pool, &plans)
        .sync_policy(policy, &mut run)
        .await?;
    assert!(run.is_truncated);
    let off = stores.off().await?;
    assert_eq!(off.values().filter(|is_off| **is_off).count(), 1);

    assert_eq!(policies_to_sync(&pool).await?, [(policy, project)]);
    stores.sweep().await?;
    assert_eq!(stores.off().await?, stores.site(true, true));
    assert!(policies_to_sync(&pool).await?.is_empty());
    Ok(())
}

/// Somebody who turns off the monitor of `device` right before a run would.
struct TurnedOffFirst {
    device: Arc<Mutex<Option<Uuid>>>,
}

#[async_trait]
impl ModelHooks for TurnedOffFirst {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let device = *self.device.lock();
        let turns_off = update_by.data.get("disableActiveMonitoring") == Some(&json!(true));
        if let (Some(device), true, Some(pool)) = (device, turns_off, ctx.service.primary_pool()) {
            sqlx::query(
                r#"UPDATE "Monitor" SET "disableActiveMonitoring" = TRUE
                   WHERE "autoProvisionedNetworkDeviceId" = $1"#,
            )
            .bind(device)
            .execute(pool)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// A run takes a while: a monitor that a person turned off after the run had read it is theirs.
#[tokio::test]
async fn a_monitor_that_a_person_turned_off_during_a_run_is_theirs() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let device = Arc::new(Mutex::new(None));
    let first = TurnedOffFirst {
        device: Arc::clone(&device),
    };
    let service = service_with(&pool, Arc::new(first))?;
    let stores = SyncedFleet::start_with(&db, &pool, service).await?;

    *device.lock() = Some(stores.fleet.covered);
    stores.save_policy(json!({ "isEnabled": false })).await?;
    assert_eq!(stores.off().await?, stores.site(true, true));
    *device.lock() = None;
    stores.save_policy(json!({ "isEnabled": true })).await?;
    assert_eq!(stores.off().await?, stores.site(true, false));
    Ok(())
}
