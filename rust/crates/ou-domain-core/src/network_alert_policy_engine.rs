//! The engine behind Network Alert Policies, as Node's `NetworkAlertPolicyEngineService` runs it:
//! the one place a policy's monitors are made, adopted, paused and removed.
//!
//! A policy says "every device in these sites, with these roles, with these labels, gets a
//! Network Device monitor made from this template". A sync works out the difference between the
//! devices its scope covers that can be monitored (not archived, not reporting through a monitor
//! of their own, polled by a probe) and the monitors the policy owns, and applies it:
//!
//! - a covered device with no monitor of the policy gets one: the device's own monitor of the
//!   template that nobody owns is adopted; one a person moved off the policy is left to them;
//!   else one is made from the template - through the monitors' own create pipeline, as a monitor
//!   anyone makes is - once the project's plan has room for it: a subscription that is unpaid, or
//!   a plan at its limit of active monitors, stops the project's run with one sentence on its
//!   policies (`stopIfPlanRefusesAnotherMonitor`);
//! - a monitor of the policy whose device the scope no longer covers is deleted, through the
//!   monitors' own delete pipeline;
//! - a disabled policy's monitors are turned off, and on again once it is enabled; a monitor that a
//!   person switched stays as they left it ([`while_off`]);
//! - a policy pointed at another template moves its monitors there ([`template_move`]).
//!
//! A run - one sweep tick for one project, or one policy saved - may write at most
//! [`MAX_MONITORS_PER_POLICY_SYNC`] monitors; the rest is the next sweep's. What a run did is
//! stamped on the policy: when it synced, the first thing that went wrong, and how many devices
//! it covers.

use crate::device_monitors::{load_device_templates, DeviceTemplate, NETWORK_DEVICE_MONITOR_TYPE};
use crate::network_parity::NormalizedAlertPolicyScope;
use ou_billing::{
    active_monitor_limit_refusal_message, ActiveMonitorLimitKind, ActiveMonitorPlanLimit,
    SubscriptionPlans,
};
use ou_config::EnvSource;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_model_hooks::monitor_template_change::stamp_policies_on_template;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use uuid::Uuid;
use while_off::owned_monitors;

mod template_move;
mod while_off;

/// Monitor writes one project's run may make (`MAX_MONITORS_PER_POLICY_SYNC`).
pub const MAX_MONITORS_PER_POLICY_SYNC: usize = 500;

/// Policies one sweep looks at (`MAX_POLICIES_PER_RUN`).
pub const MAX_POLICIES_PER_RUN: i64 = 500;

/// Failures a run keeps (`MAX_RECORDED_FAILURES_PER_RUN`).
const MAX_RECORDED_FAILURES_PER_RUN: usize = 20;
/// How many of a deleted policy's or device's monitors are deleted at a time
/// (`POLICY_SYNC_PAGE_SIZE`).
const POLICY_MONITOR_DELETE_PAGE_SIZE: u32 = 500;

/// What a project whose subscription is unpaid is told (`stopIfPlanRefusesAnotherMonitor`).
pub const UNPAID_SUBSCRIPTION_MESSAGE: &str = "This project's subscription is unpaid, so no monitors can be provisioned. Update the payment method and settle the outstanding invoices, and the next sync will provision them.";

/// What a monitor create is told when the project's subscription is unpaid
/// (`MonitorService.onBeforeCreate`).
pub const UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE: &str = "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more monitors.";

/// Advisory lock prefix for active monitor limits (`ProjectLimitLock.getLockKey` with
/// `ActiveMonitorLimit.LIMIT_NAME`).
const ACTIVE_MONITOR_LIMIT_LOCK_PREFIX: &str = "project-limit:active-monitors:";

/// How long a monitor write waits to acquire the project's active-monitor limit lock.
const LIMIT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Interval between non-blocking lock attempts (releases the connection while waiting so small
/// pools cannot deadlock while another write commits).
const LIMIT_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(25);

/// Holds Postgres's transaction-scoped advisory lock (`project-limit:active-monitors:<uuid>`)
/// while a monitor create or type-change update writes to `"Monitor"`, so two concurrent
/// writes at the project's active monitor limit cannot both pass.
pub struct ActiveMonitorLimitGuard {
    project_id: Uuid,
    tx: Mutex<Option<Transaction<'static, Postgres>>>,
}

impl std::fmt::Debug for ActiveMonitorLimitGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveMonitorLimitGuard")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl ActiveMonitorLimitGuard {
    /// Explicitly rolls back the lock transaction so the advisory lock and connection are
    /// released immediately after the write commits or fails.
    pub async fn release(&self) {
        if let Some(tx) = self.tx.lock().await.take() {
            let _ = tx.rollback().await;
        }
    }
}

/// Project billing state needed to enforce active-monitor limits and unpaid checks.
struct ProjectMonitorPlanInfo {
    is_unpaid: bool,
    limit: Option<ActiveMonitorPlanLimit>,
}

/// What a project's plan has against another monitor.
enum PlanRefusal {
    /// The subscription is unpaid.
    Unpaid,
    /// It has as many as its plan allows: the refusal.
    Limit(String),
}

/// Whether a project's plan has room for another monitor (`ActiveMonitorLimit`), as a server
/// that bills its projects asks it.
#[derive(Debug, Clone, Default)]
pub struct MonitorPlanCheck {
    billing_enabled: bool,
    plans: SubscriptionPlans,
    free_plan_limit: usize,
}

impl MonitorPlanCheck {
    /// A server that bills no project: every plan has room.
    pub fn off() -> Self {
        Self::default()
    }

    /// The check of a server whose settings are `env` and that bills its projects when
    /// `billing_enabled`: the plans `SUBSCRIPTION_PLAN_*` define, and what the Free plan allows
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, 10 unless set).
    pub fn from_env(env: &EnvSource, billing_enabled: bool) -> Self {
        Self {
            billing_enabled,
            plans: SubscriptionPlans::from_settings(|name| env.get_non_empty(name)),
            free_plan_limit: env
                .get_non_empty("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN")
                .and_then(|raw| raw.trim().parse::<usize>().ok())
                .unwrap_or(ou_billing::ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN),
        }
    }

    /// The same, with `plans` given.
    pub fn new(billing_enabled: bool, plans: SubscriptionPlans, free_plan_limit: usize) -> Self {
        Self {
            billing_enabled,
            plans,
            free_plan_limit,
        }
    }

    /// Why `project_id` may not have another monitor, as its alert policies say it, or `None`
    /// when it may. `Err` when its plan could not be read: no plan refusal, a failure of the
    /// run.
    pub async fn refusal(&self, pool: &PgPool, project_id: Uuid) -> Result<Option<String>, String> {
        Ok(self.ask(pool, project_id).await?.map(|refusal| match refusal {
            PlanRefusal::Unpaid => UNPAID_SUBSCRIPTION_MESSAGE.to_string(),
            PlanRefusal::Limit(refusal) => format!(
                "{refusal} Alert policies provision the rest of their monitors on the next sync once there is room."
            ),
        }))
    }

    /// Why the plan has no room for another monitor (`ActiveMonitorLimit.getRefusal`). Whether
    /// the subscription is paid is not asked: what a person may create says that.
    pub async fn limit_refusal(
        &self,
        pool: &PgPool,
        project_id: Uuid,
    ) -> Result<Option<String>, String> {
        Ok(match self.ask(pool, project_id).await? {
            Some(PlanRefusal::Limit(refusal)) => Some(refusal),
            Some(PlanRefusal::Unpaid) | None => None,
        })
    }

    /// Whether billing enforcement is enabled on this check.
    pub fn is_billing_enabled(&self) -> bool {
        self.billing_enabled
    }

    /// Enforces the unpaid subscription check and active-monitor limit on a non-`Manual` monitor
    /// create (`MonitorService.onBeforeCreate` + `ActiveMonitorLimit.assertRoomFor`).
    ///
    /// Runs unlocked as a fast check before preparing the create; [`Self::lock_and_assert_room`]
    /// enforces the limit again under Postgres's project limit lock right before `INSERT`.
    pub async fn assert_create_allowed(
        &self,
        pool: &PgPool,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        if !self.billing_enabled {
            return Ok(());
        }
        let info = self.read_plan_info(pool, project_id).await?;
        if info.is_unpaid {
            return Err(DbError::BadData(
                UNPAID_SUBSCRIPTION_CREATE_MONITOR_MESSAGE.to_string(),
            ));
        }
        let Some(limit) = info.limit else {
            return Ok(());
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "Monitor"
               WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        if let Some(refusal) = active_monitor_limit_refusal_message(
            limit,
            usize::try_from(count).unwrap_or(usize::MAX),
            1,
        ) {
            return Err(DbError::BadData(refusal));
        }
        Ok(())
    }

    /// Takes the project's active-monitor advisory lock (`project-limit:active-monitors:<uuid>`)
    /// and verifies `adding` more active monitors fit within the plan limit
    /// (`ActiveMonitorLimit.getCreateLimit` / `assertRoomFor`).
    ///
    /// Returns `Ok(None)` when billing is off, `adding == 0`, or the project's plan has no active
    /// monitor cap. Otherwise returns a guard that keeps the advisory lock held until the write
    /// commits or fails (call [`ActiveMonitorLimitGuard::release`] in success/error hooks).
    pub async fn lock_and_assert_room(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        adding: usize,
    ) -> Result<Option<ActiveMonitorLimitGuard>, DbError> {
        if !self.billing_enabled || adding == 0 {
            return Ok(None);
        }
        let info = self.read_plan_info(pool, project_id).await?;
        let Some(limit) = info.limit else {
            return Ok(None);
        };
        let lock_key = format!(
            "{ACTIVE_MONITOR_LIMIT_LOCK_PREFIX}{}",
            project_id.hyphenated()
        );
        let deadline = Instant::now() + LIMIT_LOCK_TIMEOUT;
        let mut tx = loop {
            let mut tx = pool
                .begin()
                .await
                .map_err(|err| DbError::Database(err.to_string()))?;
            let acquired: bool =
                sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
                    .bind(&lock_key)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|err| DbError::Database(err.to_string()))?;
            if acquired {
                break tx;
            }
            let _ = tx.rollback().await;
            if Instant::now() >= deadline {
                return Err(DbError::Database(
                    "Timed out waiting for the project's active monitor limit lock.".to_string(),
                ));
            }
            tokio::time::sleep(LIMIT_LOCK_RETRY_INTERVAL).await;
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "Monitor"
               WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        if let Some(refusal) = active_monitor_limit_refusal_message(
            limit,
            usize::try_from(count).unwrap_or(usize::MAX),
            adding,
        ) {
            let _ = tx.rollback().await;
            return Err(DbError::BadData(refusal));
        }
        Ok(Some(ActiveMonitorLimitGuard {
            project_id,
            tx: Mutex::new(Some(tx)),
        }))
    }

    async fn read_plan_info(
        &self,
        pool: &PgPool,
        project_id: Uuid,
    ) -> Result<ProjectMonitorPlanInfo, DbError> {
        let row = sqlx::query(
            r#"SELECT "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus", "activeMonitorsLimit"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        .ok_or_else(|| {
            DbError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let plan_id = text("paymentProviderPlanId").filter(|id| !id.is_empty()).ok_or_else(|| {
            DbError::BadData("This project has no plan yet, so OneUptime cannot tell what it may use. Choose a plan in Project Settings > Billing and Invoices > Billing.".to_string())
        })?;
        let active = |status: Option<String>| {
            status.as_deref().is_none_or(|status| {
                status.is_empty() || matches!(status, "active" | "trialing" | "past_due")
            })
        };
        let is_unpaid = !active(text("paymentProviderSubscriptionStatus"))
            || !active(text("paymentProviderMeteredSubscriptionStatus"));
        let plan = self
            .plans
            .plan_type(&plan_id)
            .map_err(|_| DbError::BadData("Plan ID is invalid".to_string()))?;
        let project_limit: Option<i64> = row
            .try_get::<Option<i32>, _>("activeMonitorsLimit")
            .ok()
            .flatten()
            .map(i64::from);
        let limit = lower_limit(project_limit, plan == "Free", self.free_plan_limit);
        Ok(ProjectMonitorPlanInfo { is_unpaid, limit })
    }

    async fn ask(&self, pool: &PgPool, project_id: Uuid) -> Result<Option<PlanRefusal>, String> {
        if !self.billing_enabled {
            return Ok(None);
        }
        let info = self
            .read_plan_info(pool, project_id)
            .await
            .map_err(|err| err.to_string())?;
        if info.is_unpaid {
            return Ok(Some(PlanRefusal::Unpaid));
        }
        let Some(limit) = info.limit else {
            return Ok(None);
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "Monitor"
               WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|err| err.to_string())?;
        Ok(active_monitor_limit_refusal_message(
            limit,
            usize::try_from(count).unwrap_or(usize::MAX),
            1,
        )
        .map(PlanRefusal::Limit))
    }
}

/// The lower of the project's own limit and the Free plan's, its own on a tie (`getLowerLimit`).
fn lower_limit(
    project_limit: Option<i64>,
    is_free_plan: bool,
    free_plan_limit: usize,
) -> Option<ActiveMonitorPlanLimit> {
    let own = project_limit
        .filter(|limit| *limit >= 1)
        .and_then(|limit| usize::try_from(limit).ok())
        .map(|limit| ActiveMonitorPlanLimit {
            limit,
            kind: ActiveMonitorLimitKind::Plan,
        });
    let free = is_free_plan.then_some(ActiveMonitorPlanLimit {
        limit: free_plan_limit,
        kind: ActiveMonitorLimitKind::FreePlan,
    });
    match (own, free) {
        (Some(own), Some(free)) if free.limit < own.limit => Some(free),
        (Some(own), _) => Some(own),
        (None, free) => free,
    }
}

/// Everything one run shares (`PolicyRunContext`): the project, its plan's verdict, its budget
/// of monitor writes and what it did.
#[derive(Debug, Clone)]
pub struct PolicyRunContext {
    /// The project.
    pub project_id: Uuid,
    plan_checked: bool,
    /// Why the project's plan refused another monitor, once it did.
    pub plan_exception: Option<String>,
    /// Whether the run stopped at the plan's refusal.
    pub is_stopped: bool,
    monitor_budget: usize,
    monitors_written: usize,
    /// Monitors made.
    pub monitors_created: usize,
    /// Monitors adopted.
    pub monitors_adopted: usize,
    /// Monitors deleted.
    pub monitors_deleted: usize,
    /// Monitors paused or resumed.
    pub monitors_paused: usize,
    /// Whether the budget cut the run short.
    pub is_truncated: bool,
    /// What went wrong, in order.
    pub failures: Vec<String>,
    templates: HashMap<Uuid, Option<DeviceTemplate>>,
}

impl PolicyRunContext {
    /// A fresh run of `project_id` (`createRunContext`).
    pub fn new(project_id: Uuid) -> Self {
        Self::with_budget(project_id, MAX_MONITORS_PER_POLICY_SYNC)
    }

    /// A fresh run that may write `monitor_budget` monitors.
    pub fn with_budget(project_id: Uuid, monitor_budget: usize) -> Self {
        Self {
            project_id,
            plan_checked: false,
            plan_exception: None,
            is_stopped: false,
            monitor_budget,
            monitors_written: 0,
            monitors_created: 0,
            monitors_adopted: 0,
            monitors_deleted: 0,
            monitors_paused: 0,
            is_truncated: false,
            failures: Vec::new(),
            templates: HashMap::new(),
        }
    }

    fn has_budget(&mut self) -> bool {
        if self.monitors_written >= self.monitor_budget {
            self.is_truncated = true;
            return false;
        }
        true
    }

    fn take_budget(&mut self) -> bool {
        if !self.has_budget() {
            return false;
        }
        self.monitors_written += 1;
        true
    }

    fn record_failure(&mut self, message: String) {
        tracing::error!(
            project_id = %self.project_id,
            "NetworkAlertPolicy engine: {message}"
        );
        if self.failures.len() < MAX_RECORDED_FAILURES_PER_RUN {
            self.failures.push(message);
        }
    }
}

/// What the engine writes through, and asks the plan of.
#[derive(Clone, Copy)]
pub struct PolicyEngine<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Its pool.
    pub pool: &'a PgPool,
    /// The plan's check.
    pub plans: &'a MonitorPlanCheck,
}

impl std::fmt::Debug for PolicyEngine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyEngine").finish_non_exhaustive()
    }
}

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

/// A policy's scope, with a kind whose ids are all unusable matching nothing (Node's
/// `UNMATCHABLE_ID`), where the lenient parse would read it as "any".
fn policy_scope(raw: Option<&Value>) -> (NormalizedAlertPolicyScope, bool) {
    let scope = NormalizedAlertPolicyScope::from_json(raw);
    let given = |keys: &[&str]| {
        keys.iter().any(|key| {
            raw.and_then(|raw| raw.get(*key))
                .and_then(Value::as_array)
                .is_some_and(|ids| !ids.is_empty())
        })
    };
    let unmatchable = (given(&["siteIds"]) && scope.site_ids.is_empty())
        || (given(&["networkDeviceRoleIds", "roleIds"]) && scope.role_ids.is_empty())
        || (given(&["labelIds"]) && scope.label_ids.is_empty());
    (scope, unmatchable)
}

/// A device the scope covers.
#[derive(Debug, Clone)]
struct CoveredDevice {
    id: Uuid,
    name: Option<String>,
    hostname: Option<String>,
}

/// What one policy's sync did (`PolicySyncResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicySyncResult {
    /// Devices the scope covers that can be monitored.
    pub covered_devices: usize,
    /// Monitors made.
    pub monitors_created: usize,
    /// Monitors adopted.
    pub monitors_adopted: usize,
    /// Monitors paused or resumed.
    pub monitors_updated: usize,
    /// Monitors deleted.
    pub monitors_deleted: usize,
    /// The sentence stamped on the policy, if any.
    pub error: Option<String>,
}

impl<'a> PolicyEngine<'a> {
    /// An engine writing through `service` and asking `plans`.
    pub fn new(service: &'a PgService, pool: &'a PgPool, plans: &'a MonitorPlanCheck) -> Self {
        Self {
            service,
            pool,
            plans,
        }
    }

    /// Stops the run when the project's plan refuses another monitor
    /// (`stopIfPlanRefusesAnotherMonitor`): asked once per run, or again with `force`.
    async fn stop_if_plan_refuses(&self, ctx: &mut PolicyRunContext, force: bool) -> bool {
        if ctx.is_stopped {
            return true;
        }
        if ctx.plan_checked && !force {
            return false;
        }
        ctx.plan_checked = true;
        match self.plans.refusal(self.pool, ctx.project_id).await {
            Ok(None) => false,
            Ok(Some(exception)) => {
                tracing::warn!(
                    "NetworkAlertPolicy engine: stopping this run for project {} — {exception}",
                    ctx.project_id
                );
                ctx.plan_exception = Some(exception);
                ctx.is_stopped = true;
                true
            }
            Err(err) => {
                ctx.record_failure(format!(
                    "Could not read the project's plan before provisioning monitors: {err}"
                ));
                false
            }
        }
    }

    /// The template a policy provisions from (`getMonitorTemplate`): the project's own Network
    /// Device template.
    async fn template(
        &self,
        ctx: &mut PolicyRunContext,
        template_id: Uuid,
    ) -> Result<Option<DeviceTemplate>, DbError> {
        if let Some(template) = ctx.templates.get(&template_id) {
            return Ok(template.clone());
        }
        let template = load_device_templates(self.pool, ctx.project_id, &[template_id])
            .await
            .map_err(db)?
            .into_iter()
            .find(|template| template.monitor_type == NETWORK_DEVICE_MONITOR_TYPE);
        ctx.templates.insert(template_id, template.clone());
        Ok(template)
    }

    /// The project's devices `scope` covers that can be monitored (`buildScopeDeviceQuery`,
    /// `isDeviceProvisionable`), of `only` when given.
    async fn covered_devices(
        &self,
        project_id: Uuid,
        raw_scope: Option<&Value>,
        only: Option<&[Uuid]>,
    ) -> Result<Vec<CoveredDevice>, DbError> {
        let (scope, unmatchable) = policy_scope(raw_scope);
        if unmatchable {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT d."_id", d."name", d."hostname"
               FROM "NetworkDevice" d
               WHERE d."projectId" = $1 AND d."deletedAt" IS NULL AND d."isArchived" = false
                 AND d."probeId" IS NOT NULL
                 AND lower(btrim(COALESCE(d."monitoringMethod", ''))) <> 'monitor'
                 AND (cardinality($2::uuid[]) = 0 OR d."siteId" = ANY($2))
                 AND (cardinality($3::uuid[]) = 0 OR d."networkDeviceRoleId" = ANY($3))
                 AND (cardinality($4::uuid[]) = 0 OR EXISTS (
                     SELECT 1 FROM "NetworkDeviceLabel" dl
                     WHERE dl."networkDeviceId" = d."_id" AND dl."labelId" = ANY($4)))
                 AND ($5::uuid[] IS NULL OR d."_id" = ANY($5))
               ORDER BY d."_id" ASC"#,
        )
        .bind(project_id)
        .bind(&scope.site_ids)
        .bind(&scope.role_ids)
        .bind(&scope.label_ids)
        .bind(only)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|row| {
                Ok(CoveredDevice {
                    id: row.try_get("_id").map_err(db)?,
                    name: row.try_get("name").map_err(db)?,
                    hostname: row.try_get("hostname").map_err(db)?,
                })
            })
            .collect()
    }

    /// A monitor of `monitor_id` in the project, keyed on the policy it was read with, so a
    /// monitor that changed hands since is left to whoever owns it now.
    fn monitor_query(project_id: Uuid, monitor_id: Uuid, policy_id: Uuid) -> Map<String, Value> {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(monitor_id.to_string()));
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert(
            "networkAlertPolicyId".to_string(),
            json!(policy_id.to_string()),
        );
        query
    }

    async fn delete_monitor(
        &self,
        ctx: &mut PolicyRunContext,
        monitor_id: Uuid,
        policy_id: Uuid,
        reason: &str,
    ) -> Result<bool, DbError> {
        if !ctx.take_budget() {
            return Ok(false);
        }
        let table =
            find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
        let mut delete = DeleteBy::new(
            Self::monitor_query(ctx.project_id, monitor_id, policy_id),
            InteractionProps::root(),
        );
        delete.limit = 1;
        match self.service.delete_by(table, delete).await {
            Ok(_) => {
                ctx.monitors_deleted += 1;
                tracing::debug!(
                    "NetworkAlertPolicy engine: deleted policy-owned monitor {monitor_id} because {reason}."
                );
                Ok(true)
            }
            Err(err) => {
                ctx.record_failure(format!(
                    "Could not delete policy-owned monitor {monitor_id} ({reason}): {err}"
                ));
                Ok(false)
            }
        }
    }

    /// Whether the device has a monitor a person moved off the policy - one the policy let go,
    /// or one made from the template and linked elsewhere since - which the policy neither makes
    /// again nor takes back (`isPolicyMonitorMovedByAPerson`).
    async fn is_moved_by_a_person(
        &self,
        project_id: Uuid,
        device_id: Uuid,
        policy_id: Uuid,
        template_id: Uuid,
    ) -> Result<bool, DbError> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "Monitor"
                 WHERE "projectId" = $1 AND "autoProvisionedNetworkDeviceId" = $2
                   AND "deletedAt" IS NULL
                   AND "monitorTemplateId" IS DISTINCT FROM $4
                   AND ("releasedFromNetworkAlertPolicyId" = $3
                        OR "createdFromMonitorTemplateId" = $4))"#,
        )
        .bind(project_id)
        .bind(device_id)
        .bind(policy_id)
        .bind(template_id)
        .fetch_one(self.pool)
        .await
        .map_err(db)
    }

    /// Gives `device` the policy's monitor (`provisionMonitor`).
    async fn provision(
        &self,
        ctx: &mut PolicyRunContext,
        device: &CoveredDevice,
        policy_id: Uuid,
        policy_name: &str,
        template_id: Uuid,
    ) -> Result<(), DbError> {
        // Peeked, not spent: a template unusable or a plan refusal writes nothing.
        if !ctx.has_budget() {
            return Ok(());
        }
        let unowned: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor"
               WHERE "projectId" = $1 AND "autoProvisionedNetworkDeviceId" = $2
                 AND "monitorTemplateId" = $3 AND "networkAlertPolicyId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(ctx.project_id)
        .bind(device.id)
        .bind(template_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        if let Some(monitor_id) = unowned {
            if ctx.take_budget() {
                self.adopt(ctx, monitor_id, policy_id).await?;
            }
            return Ok(());
        }
        if self
            .is_moved_by_a_person(ctx.project_id, device.id, policy_id, template_id)
            .await?
        {
            return Ok(());
        }
        let Some(template) = self.template(ctx, template_id).await? else {
            ctx.record_failure(format!(
                "Monitor template {template_id} is missing or is not a Network Device template, so policy \"{policy_name}\" could not provision a monitor."
            ));
            return Ok(());
        };
        if self.stop_if_plan_refuses(ctx, false).await {
            return Ok(());
        }
        if !ctx.take_budget() {
            return Ok(());
        }
        let created = match self.monitor_data(&template, device, policy_id, ctx.project_id) {
            Ok(data) => {
                let table = find_table("Monitor")
                    .ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
                let mut props = InteractionProps::root();
                props.tenant_id = Some(ctx.project_id.to_string());
                self.service
                    .create(table, data, &props, vec![])
                    .await
                    .map(|_| ())
            }
            Err(err) => Err(err),
        };
        match created {
            Ok(()) => ctx.monitors_created += 1,
            Err(err) => {
                // The plan, asked again: a refusal now stops the run with one sentence.
                if self.stop_if_plan_refuses(ctx, true).await
                    || self
                        .is_made_by_another_run(ctx, device.id, policy_id, template_id)
                        .await?
                {
                    return Ok(());
                }
                ctx.record_failure(format!(
                    "Could not provision a monitor for device {} from policy \"{policy_name}\": {err}",
                    device.id
                ));
            }
        }
        Ok(())
    }

    /// Whether the policy's monitor for the device is there after all: another run made it since
    /// this one looked, as when a policy is saved while the sweep is at it
    /// (`adoptAfterCreateRace`). One that nobody owns becomes the policy's.
    async fn is_made_by_another_run(
        &self,
        ctx: &mut PolicyRunContext,
        device_id: Uuid,
        policy_id: Uuid,
        template_id: Uuid,
    ) -> Result<bool, DbError> {
        let made: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "networkAlertPolicyId" FROM "Monitor"
               WHERE "projectId" = $1 AND "autoProvisionedNetworkDeviceId" = $2
                 AND "monitorTemplateId" = $3 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(ctx.project_id)
        .bind(device_id)
        .bind(template_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        match made {
            Some((_, Some(owner))) => Ok(owner == policy_id),
            Some((monitor_id, None)) => {
                self.adopt(ctx, monitor_id, policy_id).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn adopt(
        &self,
        ctx: &mut PolicyRunContext,
        monitor_id: Uuid,
        policy_id: Uuid,
    ) -> Result<(), DbError> {
        let table =
            find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(monitor_id.to_string()));
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        query.insert("networkAlertPolicyId".to_string(), Value::Null);
        let mut data = Map::new();
        data.insert(
            "networkAlertPolicyId".to_string(),
            json!(policy_id.to_string()),
        );
        let mut update = UpdateBy::new(query, data, InteractionProps::root());
        update.limit = 1;
        match self.service.update_by(table, update).await {
            Ok(_) => ctx.monitors_adopted += 1,
            Err(err) => ctx.record_failure(format!(
                "Could not adopt monitor {monitor_id} for policy {policy_id}: {err}"
            )),
        }
        Ok(())
    }

    /// The monitor `template` makes for `device`, stamped with the policy that owns it.
    fn monitor_data(
        &self,
        template: &DeviceTemplate,
        device: &CoveredDevice,
        policy_id: Uuid,
        project_id: Uuid,
    ) -> Result<Map<String, Value>, DbError> {
        let mut data = template
            .monitor_for(
                project_id,
                device.id,
                device.name.as_deref(),
                device.hostname.as_deref(),
            )
            .map_err(DbError::BadData)?;
        data.insert(
            "networkAlertPolicyId".to_string(),
            json!(policy_id.to_string()),
        );
        Ok(data)
    }

    /// Stamps what a sync found on the policy, past its hooks (`stampPolicy`).
    async fn stamp(&self, policy_id: Uuid, error: Option<&str>, covered: Option<usize>) {
        let error: Option<String> = error.map(|error| error.chars().take(500).collect());
        if let Err(err) = sqlx::query(
            r#"UPDATE "NetworkAlertPolicy"
               SET "lastSyncAt" = now(), "lastSyncError" = $2,
                   "coveredDeviceCount" = COALESCE($3, "coveredDeviceCount"),
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .bind(error)
        .bind(covered.map(|count| i32::try_from(count).unwrap_or(i32::MAX)))
        .execute(self.pool)
        .await
        {
            tracing::error!("NetworkAlertPolicy engine: could not stamp policy {policy_id}: {err}");
        }
    }

    /// Syncs one policy in `ctx`'s run (`syncPolicy`): `None` when there is no such policy.
    pub async fn sync_policy(
        &self,
        policy_id: Uuid,
        ctx: &mut PolicyRunContext,
    ) -> Result<Option<PolicySyncResult>, DbError> {
        self.sync_policy_for(policy_id, ctx, None, false).await
    }

    /// The same, of a policy that was just made or pointed at another template: a pass that left
    /// nothing over and adopted nothing says that the policy's monitors run its template, once
    /// none of them is on another (`stampTemplateSyncedOnCleanPass`).
    pub async fn sync_policy_on_new_template(
        &self,
        policy_id: Uuid,
        ctx: &mut PolicyRunContext,
    ) -> Result<Option<PolicySyncResult>, DbError> {
        self.sync_policy_for(policy_id, ctx, None, true).await
    }

    /// The same, for the devices `only` alone: the policy says nothing of itself then, as a run
    /// over all it covers does.
    async fn sync_policy_for(
        &self,
        policy_id: Uuid,
        ctx: &mut PolicyRunContext,
        only: Option<&[Uuid]>,
        is_on_new_template: bool,
    ) -> Result<Option<PolicySyncResult>, DbError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "name", "isEnabled", "monitorTemplateId", "scope"
               FROM "NetworkAlertPolicy" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId").map_err(db)?;
        if ctx.project_id != project_id {
            *ctx = PolicyRunContext::new(project_id);
        }
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(db)?
            .unwrap_or_default();
        let policy_name = if name.is_empty() {
            policy_id.to_string()
        } else {
            name
        };
        let is_enabled: bool = row.try_get("isEnabled").map_err(db)?;
        let template_id: Option<Uuid> = row.try_get("monitorTemplateId").map_err(db)?;
        let scope: Option<Value> = row.try_get("scope").map_err(db)?;
        let (created, adopted, deleted, paused) = (
            ctx.monitors_created,
            ctx.monitors_adopted,
            ctx.monitors_deleted,
            ctx.monitors_paused,
        );
        let owned = owned_monitors(self.pool, project_id, policy_id, only).await?;

        // A disabled or template-less policy provisions nothing and removes nothing: its
        // monitors wait, turned off, until it is enabled again.
        let Some(template_id) = template_id.filter(|_| is_enabled) else {
            self.turn_off_with_policy(ctx, policy_id, &owned).await?;
            if only.is_none() {
                self.stamp(policy_id, None, None).await;
            }
            return Ok(Some(PolicySyncResult {
                monitors_updated: ctx.monitors_paused - paused,
                ..PolicySyncResult::default()
            }));
        };

        let covered = self
            .covered_devices(project_id, scope.as_ref(), only)
            .await?;
        let covered_ids: HashSet<Uuid> = covered.iter().map(|device| device.id).collect();
        self.forget_what_was_left(&owned).await?;
        let mut owned_devices: HashSet<Uuid> = HashSet::new();
        for monitor in &owned {
            if ctx.is_stopped || ctx.is_truncated {
                break;
            }
            match monitor.device_id {
                Some(device_id) if covered_ids.contains(&device_id) => {
                    owned_devices.insert(device_id);
                    self.turn_on_with_policy(ctx, policy_id, monitor).await?;
                }
                _ => {
                    self.delete_monitor(
                        ctx,
                        monitor.id,
                        policy_id,
                        "its device is no longer one the policy covers",
                    )
                    .await?;
                }
            }
        }
        for device in &covered {
            if ctx.is_stopped || ctx.is_truncated {
                break;
            }
            if owned_devices.contains(&device.id) {
                continue;
            }
            self.provision(ctx, device, policy_id, &policy_name, template_id)
                .await?;
        }
        let is_complete = !ctx.is_truncated && !ctx.is_stopped;
        let error = ctx
            .plan_exception
            .clone()
            .or_else(|| ctx.failures.first().cloned());
        if only.is_none() {
            self.stamp(
                policy_id,
                error.as_deref(),
                is_complete.then_some(covered.len()),
            )
            .await;
        }
        if is_on_new_template && is_complete && error.is_none() && ctx.monitors_adopted == adopted {
            stamp_policies_on_template(self.pool, project_id, template_id, Some(policy_id))
                .await
                .map_err(db)?;
        }
        Ok(Some(PolicySyncResult {
            covered_devices: covered.len(),
            monitors_created: ctx.monitors_created - created,
            monitors_adopted: ctx.monitors_adopted - adopted,
            monitors_updated: ctx.monitors_paused - paused,
            monitors_deleted: ctx.monitors_deleted - deleted,
            error,
        }))
    }

    /// Every policy of `project_id` synced for `device_ids` alone, in one run: the devices were
    /// made, or changed what a policy covers them by (`reconcileDevices`).
    pub async fn sync_devices(&self, project_id: Uuid, device_ids: &[Uuid]) -> PolicyRunContext {
        let mut ctx = PolicyRunContext::new(project_id);
        let ids: Vec<Uuid> = match sqlx::query_scalar(
            r#"SELECT "_id" FROM "NetworkAlertPolicy"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(self.pool)
        .await
        {
            Ok(ids) => ids,
            Err(err) => {
                ctx.record_failure(format!(
                    "Could not read network alert policies for project {project_id}: {err}"
                ));
                return ctx;
            }
        };
        for id in ids {
            if ctx.is_stopped || ctx.is_truncated {
                break;
            }
            if let Err(err) = self
                .sync_policy_for(id, &mut ctx, Some(device_ids), false)
                .await
            {
                ctx.record_failure(format!("Could not sync policy {id}: {err}"));
            }
        }
        ctx
    }

    /// Deletes every monitor `policy_id` owns in `project_id`, a page at a time and through the
    /// monitors' own delete (`deleteMonitorsOwnedByPolicy`), and answers how many went.
    ///
    /// Asked before the policy's own row is deleted. Deleting the row clears the reference each
    /// monitor holds to it, and from then on nothing says whose the monitors were: they would go
    /// on running, and being billed, with no policy to explain them. So a monitor that cannot be
    /// deleted is the caller's failure too, and the policy stays with the monitors it has left.
    ///
    /// As OneUptime itself: nobody chose these monitors one by one, so nobody needs permission on
    /// each of them to delete the policy that made them.
    pub async fn delete_monitors_of_policy(
        &self,
        project_id: Uuid,
        policy_id: Uuid,
    ) -> Result<u64, DbError> {
        self.delete_owned_monitors(project_id, OwnedMonitors::OfPolicy(policy_id))
            .await
    }

    /// Deletes every monitor a policy made for one of `device_ids`, the same way
    /// (`deletePolicyMonitorsForDevices`), and answers how many went.
    ///
    /// Asked before the devices' own rows are deleted, which the database refuses while a
    /// monitor made for one of them is there.
    pub async fn delete_policy_monitors_of_devices(
        &self,
        project_id: Uuid,
        device_ids: &[Uuid],
    ) -> Result<u64, DbError> {
        self.delete_owned_monitors(project_id, OwnedMonitors::ForDevices(device_ids))
            .await
    }

    async fn delete_owned_monitors(
        &self,
        project_id: Uuid,
        owned: OwnedMonitors<'_>,
    ) -> Result<u64, DbError> {
        let table =
            find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
        let (first_page, named, still_owned) = owned.read_and_delete();
        let mut deleted: u64 = 0;
        let mut previous_first: Option<Uuid> = None;
        loop {
            // Always the first page of what is left: each delete is to shrink the set.
            let ids: Vec<Uuid> = sqlx::query_scalar(first_page)
                .bind(project_id)
                .bind(&named)
                .bind(i64::from(POLICY_MONITOR_DELETE_PAGE_SIZE))
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            let Some(first) = ids.first().copied() else {
                return Ok(deleted);
            };
            if previous_first == Some(first) {
                tracing::error!(
                    "NetworkAlertPolicy engine: could not delete the monitors of {owned:?}; the set stopped shrinking at {} row(s).",
                    ids.len()
                );
                return Ok(deleted);
            }
            previous_first = Some(first);
            // By their ids and still by their policy: a monitor that changed hands since the read
            // is left to whoever owns it now.
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({
                    "_type": "Includes",
                    "value": ids.iter().map(Uuid::to_string).collect::<Vec<String>>(),
                }),
            );
            query.insert("projectId".to_string(), json!(project_id.to_string()));
            query.insert("networkAlertPolicyId".to_string(), still_owned.clone());
            let mut delete = DeleteBy::new(query, InteractionProps::root());
            delete.limit = POLICY_MONITOR_DELETE_PAGE_SIZE;
            deleted = deleted.saturating_add(self.service.delete_by(table, delete).await?);
        }
    }
}

/// Which of the monitors that policies own to delete.
#[derive(Debug, Clone, Copy)]
enum OwnedMonitors<'a> {
    /// Those of this policy.
    OfPolicy(Uuid),
    /// Those any policy made for one of these devices.
    ForDevices(&'a [Uuid]),
}

impl OwnedMonitors<'_> {
    /// The statement that reads the first `$3` of them in the project `$1`, the ids it takes as
    /// `$2`, and what a monitor's policy must still be when it is deleted.
    fn read_and_delete(&self) -> (&'static str, Vec<Uuid>, Value) {
        match self {
            Self::OfPolicy(policy_id) => (
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "projectId" = $1 AND "networkAlertPolicyId" = ANY($2)
                     AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $3"#,
                vec![*policy_id],
                json!(policy_id.to_string()),
            ),
            Self::ForDevices(device_ids) => (
                r#"SELECT "_id" FROM "Monitor"
                   WHERE "projectId" = $1 AND "autoProvisionedNetworkDeviceId" = ANY($2)
                     AND "networkAlertPolicyId" IS NOT NULL AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $3"#,
                device_ids.to_vec(),
                json!({ "_type": "NotNull", "value": null }),
            ),
        }
    }
}

/// The policies that are off and still have monitors to turn off: more than the run after their save
/// may write, or that run never came. One that a person turned on meanwhile is none of them.
const POLICIES_NOT_OFF_YET: &str = r#"
    SELECT p."_id", p."projectId" FROM "NetworkAlertPolicy" p
    WHERE p."deletedAt" IS NULL AND p."isEnabled" = FALSE AND EXISTS (
        SELECT 1 FROM "Monitor" m
        WHERE m."networkAlertPolicyId" = p."_id" AND m."deletedAt" IS NULL
          AND m."disableActiveMonitoring" = FALSE AND m."whileAlertPolicyIsOff" IS NULL)
    ORDER BY p."lastSyncAt" ASC NULLS FIRST, p."_id" ASC LIMIT $1"#;

/// The enabled policies with a template that were never synced.
const POLICIES_NEVER_SYNCED: &str = r#"
    SELECT "_id", "projectId" FROM "NetworkAlertPolicy"
    WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE AND "monitorTemplateId" IS NOT NULL
      AND "lastSyncAt" IS NULL
    ORDER BY "createdAt" ASC, "_id" ASC LIMIT $1"#;

/// The other enabled policies with a template, the stalest first.
const POLICIES_SYNCED_BEFORE: &str = r#"
    SELECT "_id", "projectId" FROM "NetworkAlertPolicy"
    WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE AND "monitorTemplateId" IS NOT NULL
      AND "lastSyncAt" IS NOT NULL
    ORDER BY "lastSyncAt" ASC, "_id" ASC LIMIT $1"#;

/// The policies a sweep syncs (`selectPoliciesToSync`): those that are off with monitors that still
/// run, then the enabled ones with a template, those never synced first, then the stalest.
pub async fn policies_to_sync(pool: &PgPool) -> Result<Vec<(Uuid, Uuid)>, DbError> {
    let mut policies: Vec<(Uuid, Uuid)> = Vec::new();
    for due in [
        POLICIES_NOT_OFF_YET,
        POLICIES_NEVER_SYNCED,
        POLICIES_SYNCED_BEFORE,
    ] {
        let room = MAX_POLICIES_PER_RUN.saturating_sub(i64::try_from(policies.len()).unwrap_or(0));
        let found: Vec<(Uuid, Uuid)> = sqlx::query_as(due)
            .bind(room)
            .fetch_all(pool)
            .await
            .map_err(db)?;
        policies.extend(found);
    }
    Ok(policies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_kind_of_unusable_ids_matches_nothing() {
        let (_, unmatchable) = policy_scope(Some(&json!({"siteIds": ["not-a-uuid"]})));
        assert!(unmatchable);
        let (scope, unmatchable) = policy_scope(Some(&json!({"siteIds": []})));
        assert!(!unmatchable && scope.is_unscoped());
    }

    #[test]
    fn the_lower_limit_is_the_projects_own_on_a_tie() {
        assert_eq!(
            lower_limit(Some(10), true, 10).map(|limit| limit.kind),
            Some(ActiveMonitorLimitKind::Plan)
        );
        assert_eq!(
            lower_limit(Some(25), true, 10).map(|limit| (limit.limit, limit.kind)),
            Some((10, ActiveMonitorLimitKind::FreePlan))
        );
        assert_eq!(lower_limit(None, false, 10), None);
        assert_eq!(lower_limit(Some(0), false, 10), None);
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_plan_checks_and_policy_engine_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let site_id = Uuid::new_v4();
        let other_site_id = Uuid::new_v4();
        let status_id = Uuid::new_v4();
        let tpl_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "paymentProviderPlanId", "paymentProviderSubscriptionStatus", "activeMonitorsLimit", "version")
               VALUES ($1, 'PolCo', $2, 'plan_free_m', 'active', 2, 1)"#,
        )
        .bind(pid).bind(format!("pol-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P1', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("pr-{sfx}")).execute(&pool).await?;
        for (sid, nm) in [(site_id, "InScope"), (other_site_id, "OutScope")] {
            sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
                .bind(sid).bind(pid).bind(nm).bind(format!("{nm}-{}", sid.simple())).execute(&pool).await?;
        }
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version") VALUES ($1, $2, 'Up', $3, '#00ff00', 1, TRUE, 1)"#)
            .bind(status_id).bind(pid).bind(format!("up-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
               VALUES ($1, $2, 'PolTpl', $3, 'Network Device', '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"id":"step-1","networkDeviceMonitor":{"networkDeviceId":""},"monitorCriteria":{"_type":"MonitorCriteria","value":{"monitorCriteriaInstanceArray":[]}}}}]}}'::jsonb, 1)"#,
        )
        .bind(tpl_id).bind(pid).bind(format!("ptpl-{sfx}")).execute(&pool).await?;

        // MonitorPlanCheck from_env, billing off/on, assert_create_allowed, lock_and_assert_room
        let mut env = EnvSource::new();
        env.set(
            "SUBSCRIPTION_PLAN_FREE",
            "Free,plan_free_m,plan_free_y,0,0,0",
        );
        env.set("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "2");
        let billing_on = MonitorPlanCheck::from_env(&env, true);
        let billing_off = MonitorPlanCheck::off();
        assert!(billing_on.is_billing_enabled());
        assert!(billing_off.assert_create_allowed(&pool, pid).await.is_ok());
        assert!(billing_off
            .lock_and_assert_room(&pool, pid, 1)
            .await?
            .is_none());
        assert!(billing_on
            .lock_and_assert_room(&pool, pid, 0)
            .await?
            .is_none());
        assert!(billing_on
            .assert_create_allowed(&pool, Uuid::new_v4())
            .await
            .is_err());

        // Under limit: allowed + lock acquired & released
        assert!(billing_on.assert_create_allowed(&pool, pid).await.is_ok());
        assert!(billing_on.limit_refusal(&pool, pid).await?.is_none());
        let guard = billing_on
            .lock_and_assert_room(&pool, pid, 1)
            .await?
            .ok_or("expected guard")?;
        assert!(format!("{guard:?}").contains("ActiveMonitorLimitGuard"));
        guard.release().await;

        // Devices: d_adopt (has unowned monitor), d_moved (person moved off), d_new (needs monitor), d_out (out of scope)
        let d_adopt = Uuid::new_v4();
        let d_moved = Uuid::new_v4();
        let d_new = Uuid::new_v4();
        let d_out = Uuid::new_v4();
        for (did, nm, sid) in [
            (d_adopt, "dev-adopt", site_id),
            (d_moved, "dev-moved", site_id),
            (d_new, "dev-new", site_id),
            (d_out, "dev-out", other_site_id),
        ] {
            sqlx::query(
                r#"INSERT INTO "NetworkDevice"
                   ("_id", "projectId", "probeId", "siteId", "name", "slug", "hostname", "isArchived", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, '10.80.0.1', FALSE, 1)"#,
            )
            .bind(did).bind(pid).bind(probe_id).bind(sid).bind(nm).bind(format!("{nm}-{}", did.simple()))
            .execute(&pool).await?;
        }

        let pol_id = Uuid::new_v4();
        let bad_tpl_pol = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkAlertPolicy"
               ("_id", "projectId", "name", "isEnabled", "monitorTemplateId", "scope", "version")
               VALUES ($1, $2, 'InScope Policy', TRUE, $3, $4, 1)"#,
        )
        .bind(pol_id)
        .bind(pid)
        .bind(tpl_id)
        .bind(json!({"siteIds": [site_id.to_string()]}))
        .execute(&pool)
        .await?;
        let bad_tpl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "version")
               VALUES ($1, $2, 'WrongTpl', $3, 'Manual', 1)"#,
        )
        .bind(bad_tpl_id)
        .bind(pid)
        .bind(format!("wtpl-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkAlertPolicy"
               ("_id", "projectId", "name", "isEnabled", "monitorTemplateId", "scope", "version")
               VALUES ($1, $2, '', TRUE, $3, '{}'::jsonb, 1)"#,
        )
        .bind(bad_tpl_pol)
        .bind(pid)
        .bind(bad_tpl_id)
        .execute(&pool)
        .await?;

        // Seed 3 monitors: unowned on d_adopt, moved-off on d_moved, stale owned on d_out (paused)
        let m_adopt = Uuid::new_v4();
        let m_moved = Uuid::new_v4();
        let m_out = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                "autoProvisionedNetworkDeviceId", "monitorTemplateId", "version")
               VALUES ($1, $2, 'M-Adopt', $3, 'Network Device', $4, $5, $6, 1)"#,
        )
        .bind(m_adopt)
        .bind(pid)
        .bind(format!("ma-{sfx}"))
        .bind(status_id)
        .bind(d_adopt)
        .bind(tpl_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                "autoProvisionedNetworkDeviceId", "releasedFromNetworkAlertPolicyId", "version")
               VALUES ($1, $2, 'M-Moved', $3, 'Network Device', $4, $5, $6, 1)"#,
        )
        .bind(m_moved)
        .bind(pid)
        .bind(format!("mm-{sfx}"))
        .bind(status_id)
        .bind(d_moved)
        .bind(pol_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor"
               ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                "autoProvisionedNetworkDeviceId", "networkAlertPolicyId", "disableActiveMonitoring", "version")
               VALUES ($1, $2, 'M-Out', $3, 'Network Device', $4, $5, $6, TRUE, 1)"#,
        )
        .bind(m_out).bind(pid).bind(format!("mo-{sfx}")).bind(status_id).bind(d_out).bind(pol_id)
        .execute(&pool).await?;

        let mut cfg = PgServiceConfig::default();
        let mut hook_deps = ou_model_hooks::ModelHookDeps::default();
        hook_deps.postgres = Some(pool.clone());
        ou_model_hooks::register_model_hooks(&mut cfg.hooks, &hook_deps)?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
        let engine = PolicyEngine::new(&service, &pool, &billing_off);
        assert!(format!("{engine:?}").contains("PolicyEngine"));
        let _ = db(sqlx::Error::RowNotFound);

        // policies_to_sync picks never-synced policies
        let to_sync = policies_to_sync(&pool).await?;
        assert!(to_sync.iter().any(|(id, _)| *id == pol_id));

        // sync_policy: missing -> None; active -> adopts m_adopt, skips m_moved, creates for d_new, deletes m_out!
        let mut ctx = PolicyRunContext::new(Uuid::new_v4());
        assert!(engine
            .sync_policy(Uuid::new_v4(), &mut ctx)
            .await?
            .is_none());
        let res = engine
            .sync_policy(pol_id, &mut ctx)
            .await?
            .ok_or("missing sync result")?;
        assert_eq!(
            (
                res.monitors_adopted,
                res.monitors_created,
                res.monitors_deleted
            ),
            (1, 1, 1)
        );

        // Missing template records failure; test record_failure cap (>20) and zero budget
        let mut bad_ctx = PolicyRunContext::new(pid);
        let bad_res = engine
            .sync_policy(bad_tpl_pol, &mut bad_ctx)
            .await?
            .ok_or("missing bad res")?;
        assert!(bad_res.error.is_some());
        for i in 0..25 {
            bad_ctx.record_failure(format!("f-{i}"));
        }
        assert_eq!(bad_ctx.failures.len(), MAX_RECORDED_FAILURES_PER_RUN);
        let mut zero_ctx = PolicyRunContext::with_budget(pid, 0);
        assert!(!zero_ctx.take_budget());
        assert!(zero_ctx.is_truncated);

        // Disable policy -> pauses owned monitors; re-enable -> resumes them!
        sqlx::query(r#"UPDATE "NetworkAlertPolicy" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
            .bind(pol_id)
            .execute(&pool)
            .await?;
        let mut pause_ctx = PolicyRunContext::new(pid);
        let pause_res = engine
            .sync_policy(pol_id, &mut pause_ctx)
            .await?
            .ok_or("pause")?;
        assert!(pause_res.monitors_updated >= 2);
        sqlx::query(r#"UPDATE "NetworkAlertPolicy" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
            .bind(pol_id)
            .execute(&pool)
            .await?;
        let mut resume_ctx = PolicyRunContext::new(pid);
        let resume_res = engine
            .sync_policy(pol_id, &mut resume_ctx)
            .await?
            .ok_or("resume")?;
        assert!(resume_res.monitors_updated >= 2);

        // Billing limit reached (3 monitors > limit 2) + unpaid subscription checks
        assert!(billing_on.assert_create_allowed(&pool, pid).await.is_err());
        assert!(billing_on
            .lock_and_assert_room(&pool, pid, 1)
            .await
            .is_err());
        assert!(billing_on.limit_refusal(&pool, pid).await?.is_some());
        assert!(billing_on.refusal(&pool, pid).await?.is_some());
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid' WHERE "_id" = $1"#)
            .bind(pid).execute(&pool).await?;
        assert!(billing_on.assert_create_allowed(&pool, pid).await.is_err());
        assert!(billing_on.limit_refusal(&pool, pid).await?.is_none());
        let billing_engine = PolicyEngine::new(&service, &pool, &billing_on);
        let mut stop_ctx = PolicyRunContext::new(pid);
        assert!(
            billing_engine
                .stop_if_plan_refuses(&mut stop_ctx, false)
                .await
        );
        assert!(
            billing_engine
                .stop_if_plan_refuses(&mut stop_ctx, false)
                .await
        );

        // Unmatchable scope returns empty covered devices
        assert!(engine
            .covered_devices(pid, Some(&json!({"siteIds": ["bad"]})), None)
            .await?
            .is_empty());

        // sync_devices & delete_monitors_of_policy & policies_to_sync (now synced -> stalest branch)
        let _ = engine.sync_devices(pid, &[d_adopt]).await;
        assert!(!policies_to_sync(&pool).await?.is_empty());
        assert!(engine.delete_monitors_of_policy(pid, pol_id).await? >= 2);

        // Invalid planId & missing planId errors
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = 'bogus' WHERE "_id" = $1"#)
            .bind(pid)
            .execute(&pool)
            .await?;
        assert!(billing_on.assert_create_allowed(&pool, pid).await.is_err());
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = NULL WHERE "_id" = $1"#)
            .bind(pid)
            .execute(&pool)
            .await?;
        assert!(billing_on.assert_create_allowed(&pool, pid).await.is_err());

        Ok(())
    }

    /// Regression for #21808 (Site 1): when reading alert policies fails in `sync_devices`,
    /// the error is recorded via `record_failure` instead of silently looking like 0 policies.
    #[tokio::test]
    async fn sync_devices_records_failure_when_policy_read_fails(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(dead_pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let plans = MonitorPlanCheck::off();
        let engine = PolicyEngine::new(&service, &dead_pool, &plans);
        let ctx = engine.sync_devices(Uuid::new_v4(), &[Uuid::new_v4()]).await;
        assert!(
            !ctx.failures.is_empty(),
            "failed policy read must be recorded as a failure on PolicyRunContext"
        );
        Ok(())
    }
}
