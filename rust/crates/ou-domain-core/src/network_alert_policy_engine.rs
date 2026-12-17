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
//! - a disabled policy's monitors are paused, an enabled one's resumed.
//!
//! A run - one sweep tick for one project, or one policy saved - may write at most
//! [`MAX_MONITORS_PER_POLICY_SYNC`] monitors; the rest is the next sweep's. What a run did is
//! stamped on the policy: when it synced, the first thing that went wrong, and how many devices
//! it covers.

use crate::monitors_parity::rebind_network_device_monitor_steps;
use crate::network_parity::NormalizedAlertPolicyScope;
use ou_billing::{
    active_monitor_limit_refusal_message, ActiveMonitorLimitKind, ActiveMonitorPlanLimit,
    SubscriptionPlans,
};
use ou_config::EnvSource;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Monitor writes one project's run may make (`MAX_MONITORS_PER_POLICY_SYNC`).
pub const MAX_MONITORS_PER_POLICY_SYNC: usize = 500;

/// Policies one sweep looks at (`MAX_POLICIES_PER_RUN`).
pub const MAX_POLICIES_PER_RUN: i64 = 500;

/// Failures a run keeps (`MAX_RECORDED_FAILURES_PER_RUN`).
const MAX_RECORDED_FAILURES_PER_RUN: usize = 20;

/// The longest name a provisioned monitor takes (`MAX_PROVISIONED_MONITOR_NAME_LENGTH`).
pub const MAX_PROVISIONED_MONITOR_NAME_LENGTH: usize = 88;

/// The one monitor type a policy provisions.
pub const NETWORK_DEVICE_MONITOR_TYPE: &str = "Network Device";

/// What a project whose subscription is unpaid is told (`stopIfPlanRefusesAnotherMonitor`).
pub const UNPAID_SUBSCRIPTION_MESSAGE: &str = "This project's subscription is unpaid, so no monitors can be provisioned. Update the payment method and settle the outstanding invoices, and the next sync will provision them.";

/// The standard plans' variables (`SUBSCRIPTION_PLAN_*`).
const SUBSCRIPTION_PLAN_VARS: [&str; 5] = [
    "SUBSCRIPTION_PLAN_FREE",
    "SUBSCRIPTION_PLAN_BASIC",
    "SUBSCRIPTION_PLAN_GROWTH",
    "SUBSCRIPTION_PLAN_SCALE",
    "SUBSCRIPTION_PLAN_ENTERPRISE",
];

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
        let vars: Vec<(String, String)> = SUBSCRIPTION_PLAN_VARS
            .iter()
            .filter_map(|name| {
                env.get_non_empty(name)
                    .map(|value| (name.to_string(), value))
            })
            .collect();
        Self {
            billing_enabled,
            plans: SubscriptionPlans::from_env(vars),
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

    /// Why `project_id` may not have another monitor, or `None` when it may. `Err` when its
    /// plan could not be read: no plan refusal, a failure of the run.
    pub async fn refusal(&self, pool: &PgPool, project_id: Uuid) -> Result<Option<String>, String> {
        if !self.billing_enabled {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"SELECT "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus", "activeMonitorsLimit"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| {
            format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            )
        })?;
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let plan_id = text("paymentProviderPlanId").filter(|id| !id.is_empty()).ok_or_else(|| {
            "This project has no plan yet, so OneUptime cannot tell what it may use. Choose a plan in Project Settings > Billing and Invoices > Billing.".to_string()
        })?;
        let active = |status: Option<String>| {
            status.as_deref().is_none_or(|status| {
                status.is_empty() || matches!(status, "active" | "trialing" | "past_due")
            })
        };
        if !active(text("paymentProviderSubscriptionStatus"))
            || !active(text("paymentProviderMeteredSubscriptionStatus"))
        {
            return Ok(Some(UNPAID_SUBSCRIPTION_MESSAGE.to_string()));
        }
        let plan = self
            .plans
            .plan_type(&plan_id)
            .map_err(|_| "Plan ID is invalid".to_string())?;
        let project_limit: Option<i64> = row
            .try_get::<Option<i32>, _>("activeMonitorsLimit")
            .ok()
            .flatten()
            .map(i64::from);
        let Some(limit) = lower_limit(project_limit, plan == "Free", self.free_plan_limit) else {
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
        .map(|refusal| {
            format!(
                "{refusal} Alert policies provision the rest of their monitors on the next sync once there is room."
            )
        }))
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
    templates: HashMap<Uuid, Option<PolicyTemplate>>,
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

/// A template a policy provisions from (`getMonitorTemplate`): the project's own Network Device
/// template, with the labels of the project it carries.
#[derive(Debug, Clone)]
struct PolicyTemplate {
    id: Uuid,
    monitor_name: Option<String>,
    monitor_description: Option<String>,
    monitor_steps: Option<Value>,
    monitoring_interval: Option<String>,
    minimum_probe_agreement: Option<i32>,
    custom_fields: Option<Value>,
    label_ids: Vec<Uuid>,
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

/// The name of a device's monitor from a template (`buildDeviceIdentifiableName`): the device,
/// then the template's monitor name, cut at [`MAX_PROVISIONED_MONITOR_NAME_LENGTH`] UTF-16 units
/// without splitting a pair.
pub fn device_monitor_name(
    device_id: Uuid,
    device_name: Option<&str>,
    hostname: Option<&str>,
    template_monitor_name: Option<&str>,
) -> String {
    let identity = device_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| hostname.map(str::trim).filter(|host| !host.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| format!("Network Device {device_id}"));
    let template_name = template_monitor_name.map(str::trim).unwrap_or("");
    let composed = if template_name.is_empty() {
        identity.clone()
    } else {
        format!("{identity} - {template_name}")
    };
    let units: Vec<u16> = composed.encode_utf16().collect();
    let truncated = if units.len() <= MAX_PROVISIONED_MONITOR_NAME_LENGTH {
        composed
    } else {
        let mut cut = &units[..MAX_PROVISIONED_MONITOR_NAME_LENGTH];
        if cut
            .last()
            .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
        {
            cut = &cut[..cut.len() - 1];
        }
        String::from_utf16_lossy(cut)
    };
    let identity_len = identity.encode_utf16().count();
    let truncated_len = truncated.encode_utf16().count();
    if truncated_len > identity_len && truncated_len <= identity_len + 3 {
        return identity;
    }
    truncated
}

async fn load_template(
    pool: &PgPool,
    project_id: Uuid,
    template_id: Uuid,
) -> Result<Option<PolicyTemplate>, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "monitorName", "monitorDescription", "monitorSteps", "monitoringInterval",
                  "minimumProbeAgreement", "customFields"
           FROM "MonitorTemplate"
           WHERE "_id" = $1 AND "projectId" = $2 AND "monitorType" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(template_id)
    .bind(project_id)
    .bind(NETWORK_DEVICE_MONITOR_TYPE)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(row) = row else {
        return Ok(None);
    };
    // Only the labels of the project: a label of another one is no label of this monitor.
    let label_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT l."_id" FROM "MonitorTemplateLabel" tl
           JOIN "Label" l ON l."_id" = tl."labelId"
           WHERE tl."monitorTemplateId" = $1 AND l."projectId" = $2 AND l."deletedAt" IS NULL
           ORDER BY l."_id""#,
    )
    .bind(template_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(Some(PolicyTemplate {
        id: row.try_get("_id").map_err(db)?,
        monitor_name: row.try_get("monitorName").map_err(db)?,
        monitor_description: row.try_get("monitorDescription").map_err(db)?,
        monitor_steps: row.try_get("monitorSteps").map_err(db)?,
        monitoring_interval: row.try_get("monitoringInterval").map_err(db)?,
        minimum_probe_agreement: row.try_get("minimumProbeAgreement").map_err(db)?,
        custom_fields: row.try_get("customFields").map_err(db)?,
        label_ids,
    }))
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

    async fn template(
        &self,
        ctx: &mut PolicyRunContext,
        template_id: Uuid,
    ) -> Result<Option<PolicyTemplate>, DbError> {
        if let Some(template) = ctx.templates.get(&template_id) {
            return Ok(template.clone());
        }
        let template = load_template(self.pool, ctx.project_id, template_id).await?;
        ctx.templates.insert(template_id, template.clone());
        Ok(template)
    }

    /// The project's devices `scope` covers that can be monitored (`buildScopeDeviceQuery`,
    /// `isDeviceProvisionable`).
    async fn covered_devices(
        &self,
        project_id: Uuid,
        raw_scope: Option<&Value>,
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
               ORDER BY d."_id" ASC"#,
        )
        .bind(project_id)
        .bind(&scope.site_ids)
        .bind(&scope.role_ids)
        .bind(&scope.label_ids)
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

    async fn set_paused(
        &self,
        ctx: &mut PolicyRunContext,
        monitor_id: Uuid,
        policy_id: Uuid,
        paused: bool,
    ) -> Result<(), DbError> {
        if !ctx.take_budget() {
            return Ok(());
        }
        let table =
            find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
        let mut data = Map::new();
        data.insert("disableActiveMonitoring".to_string(), Value::Bool(paused));
        let mut update = UpdateBy::new(
            Self::monitor_query(ctx.project_id, monitor_id, policy_id),
            data,
            InteractionProps::root(),
        );
        update.limit = 1;
        match self.service.update_by(table, update).await {
            Ok(_) => ctx.monitors_paused += 1,
            Err(err) => ctx.record_failure(format!(
                "Could not {} policy-owned monitor {monitor_id}: {err}",
                if paused { "pause" } else { "resume" }
            )),
        }
        Ok(())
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
                if self.stop_if_plan_refuses(ctx, true).await {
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

    /// The monitor `template` makes for `device` (`NetworkDeviceMonitorTemplateUtil.buildMonitor`),
    /// stamped with the policy that owns it.
    fn monitor_data(
        &self,
        template: &PolicyTemplate,
        device: &CoveredDevice,
        policy_id: Uuid,
        project_id: Uuid,
    ) -> Result<Map<String, Value>, DbError> {
        let steps = rebind_network_device_monitor_steps(
            template.monitor_steps.as_ref(),
            &device.id.to_string(),
        )
        .map_err(|err| DbError::BadData(err.to_string()))?;
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert(
            "name".to_string(),
            json!(device_monitor_name(
                device.id,
                device.name.as_deref(),
                device.hostname.as_deref(),
                template.monitor_name.as_deref(),
            )),
        );
        if let Some(description) = &template.monitor_description {
            data.insert("description".to_string(), json!(description));
        }
        data.insert(
            "monitorType".to_string(),
            json!(NETWORK_DEVICE_MONITOR_TYPE),
        );
        data.insert("monitorSteps".to_string(), steps);
        if let Some(interval) = &template.monitoring_interval {
            data.insert("monitoringInterval".to_string(), json!(interval));
        }
        if let Some(agreement) = template.minimum_probe_agreement {
            data.insert("minimumProbeAgreement".to_string(), json!(agreement));
        }
        if let Some(fields) = &template.custom_fields {
            data.insert("customFields".to_string(), fields.clone());
        }
        if !template.label_ids.is_empty() {
            data.insert(
                "labels".to_string(),
                Value::Array(
                    template
                        .label_ids
                        .iter()
                        .map(|id| json!({ "_id": id.to_string() }))
                        .collect(),
                ),
            );
        }
        data.insert(
            "monitorTemplateId".to_string(),
            json!(template.id.to_string()),
        );
        data.insert(
            "autoProvisionedNetworkDeviceId".to_string(),
            json!(device.id.to_string()),
        );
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
        let owned: Vec<(Uuid, Option<Uuid>, bool)> = sqlx::query_as(
            r#"SELECT "_id", "autoProvisionedNetworkDeviceId", COALESCE("disableActiveMonitoring", false)
               FROM "Monitor"
               WHERE "projectId" = $1 AND "networkAlertPolicyId" = $2 AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .bind(policy_id)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;

        // A disabled or template-less policy provisions nothing and removes nothing: its
        // monitors wait, paused, until it is enabled again.
        let Some(template_id) = template_id.filter(|_| is_enabled) else {
            for (monitor_id, _, is_paused) in &owned {
                if !is_paused && !ctx.is_truncated {
                    self.set_paused(ctx, *monitor_id, policy_id, true).await?;
                }
            }
            self.stamp(policy_id, None, None).await;
            return Ok(Some(PolicySyncResult {
                monitors_updated: ctx.monitors_paused - paused,
                ..PolicySyncResult::default()
            }));
        };

        let covered = self.covered_devices(project_id, scope.as_ref()).await?;
        let covered_ids: HashSet<Uuid> = covered.iter().map(|device| device.id).collect();
        let mut owned_devices: HashSet<Uuid> = HashSet::new();
        for (monitor_id, device_id, is_paused) in &owned {
            if ctx.is_stopped || ctx.is_truncated {
                break;
            }
            match device_id {
                Some(device_id) if covered_ids.contains(device_id) => {
                    owned_devices.insert(*device_id);
                    if *is_paused {
                        self.set_paused(ctx, *monitor_id, policy_id, false).await?;
                    }
                }
                _ => {
                    self.delete_monitor(
                        ctx,
                        *monitor_id,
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
        self.stamp(
            policy_id,
            error.as_deref(),
            is_complete.then_some(covered.len()),
        )
        .await;
        Ok(Some(PolicySyncResult {
            covered_devices: covered.len(),
            monitors_created: ctx.monitors_created - created,
            monitors_adopted: ctx.monitors_adopted - adopted,
            monitors_updated: ctx.monitors_paused - paused,
            monitors_deleted: ctx.monitors_deleted - deleted,
            error,
        }))
    }

    /// Every policy of `project_id` synced in one run (a device of it changed).
    pub async fn sync_project(&self, project_id: Uuid) -> PolicyRunContext {
        let mut ctx = PolicyRunContext::new(project_id);
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "NetworkAlertPolicy"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(self.pool)
        .await
        .unwrap_or_default();
        for id in ids {
            if ctx.is_stopped || ctx.is_truncated {
                break;
            }
            if let Err(err) = self.sync_policy(id, &mut ctx).await {
                ctx.record_failure(format!("Could not sync policy {id}: {err}"));
            }
        }
        ctx
    }

    /// Deletes every monitor `policy_id` owns, through the monitors' own pipeline
    /// (`deleteMonitorsOwnedByPolicy`): the policy itself was deleted.
    pub async fn delete_monitors_of_policy(&self, policy_id: Uuid) -> u64 {
        let monitors: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "Monitor"
               WHERE "networkAlertPolicyId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_all(self.pool)
        .await
        .unwrap_or_default();
        let mut deleted = 0;
        for (monitor_id, project_id) in monitors {
            let mut ctx = PolicyRunContext::with_budget(project_id, usize::MAX);
            if matches!(
                self.delete_monitor(&mut ctx, monitor_id, policy_id, "its policy was deleted")
                    .await,
                Ok(true)
            ) {
                deleted += 1;
            }
        }
        deleted
    }
}

/// The policies a sweep syncs (`selectPoliciesToSync`): the enabled ones with a template,
/// those never synced first, then the stalest.
pub async fn policies_to_sync(pool: &PgPool) -> Result<Vec<(Uuid, Uuid)>, DbError> {
    let never: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "NetworkAlertPolicy"
           WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE AND "monitorTemplateId" IS NOT NULL
             AND "lastSyncAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT $1"#,
    )
    .bind(MAX_POLICIES_PER_RUN)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let remaining = MAX_POLICIES_PER_RUN - i64::try_from(never.len()).unwrap_or(0);
    if remaining <= 0 {
        return Ok(never);
    }
    let stalest: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "NetworkAlertPolicy"
           WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE AND "monitorTemplateId" IS NOT NULL
             AND "lastSyncAt" IS NOT NULL
           ORDER BY "lastSyncAt" ASC, "_id" ASC LIMIT $1"#,
    )
    .bind(remaining)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(never.into_iter().chain(stalest).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_monitor_is_named_by_its_device_then_its_template() {
        let id = Uuid::from_u128(7);
        assert_eq!(
            device_monitor_name(id, Some(" core-1 "), Some("10.0.0.1"), Some("Health")),
            "core-1 - Health"
        );
        assert_eq!(
            device_monitor_name(id, None, Some("10.0.0.1"), None),
            "10.0.0.1"
        );
        assert_eq!(
            device_monitor_name(id, None, None, Some(" ")),
            format!("Network Device {id}")
        );
        let long = "d".repeat(86);
        // Cut inside the separator: the device's name alone.
        assert_eq!(
            device_monitor_name(id, Some(&long), None, Some("Health")),
            long
        );
        let longer = "d".repeat(80);
        assert_eq!(
            device_monitor_name(id, Some(&longer), None, Some("Health checks")),
            format!("{longer} - Healt")
        );
    }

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
