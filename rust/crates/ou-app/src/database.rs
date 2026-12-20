//! The app's database layer, as Node's services share one `DatabaseService`:
//! one [`PgServiceConfig`] that every `PgService` the app builds is built
//! from (`BaseApiConfig::service_config` included), and one shared
//! [`PgService`] for the stores that take one. The config holds Node's
//! encryption secrets, the RBAC engine with OneUptime's billing gates, the
//! live updates' emitter on the realtime bus (`RealtimeModelEventEmitter`,
//! the bus the `/realtime` socket listens to, through Valkey), and every
//! crate's model hooks in one [`PgHookRegistry`], run where Node's
//! `DatabaseService` runs them (#14041), with what they need beside the
//! service in one [`ModelHookDeps`], read once as Node reads its settings.
//!
//! The audit log emitter is the Enterprise module's audit log recorder
//! ([`crate::enterprise`]), as only Node's Enterprise Edition records the
//! audit log of its `@EnableAuditLog` models: the Community Edition has none.
//! The workflow trigger emitter ([`PgWorkflowTriggerEmitter`]) starts enabled
//! workflows of `@EnableWorkflow` models, writing their `WorkflowLog` rows and
//! queueing their runs on PostgreSQL's `Workflow` job queue.
//!
//! With a PostgreSQL read replica (`DATABASE_READ_REPLICA_*`), the API's
//! counts and the pages and records of the tables that only grow are read
//! from it, while no write in the window could be missed: every write of the
//! config's services, and every change told to open pages, leaves its marks
//! ([`replica_router`]), in Valkey when there is one, so that the writes of
//! every process count. Every other read goes to the primary.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::{ProjectLlm, ProjectLlmRelay};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, BillingSubscription, Invoice,
    InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge,
    MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions, NewCustomer,
    PaymentIntentState, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend};
use ou_code_host::hosts::http::GuardedTransport;
use ou_code_host::linked_pull_requests::{LinkedPullRequestReader, LinkedPullRequestsRelay};
use ou_config::EnvSource;
use ou_db_pg::milestones::{MilestoneAnalyticsSink, ProjectMilestones};
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{
    find_table, AccessChangeRelay, CarryForward, CreateBy, DbError, FailedStatement, HookContext,
    HookRegistryError, InteractionProps, MarkingRealtimeEmitter, ModelEventEmitters, ModelHooks,
    OnCreate, OnUpdate, PermissionRefreshRelay, PgExecutor, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, RbacEngine, ReadReplicaRouter, RealtimeEventEmitter, RehashOnUse,
    SqlxPgExecutor, UpdateBy, WorkflowTriggerEmitter, WorkspaceMessagingRelay,
};
use ou_domain_core::hooks::ProjectBillingConfig;
use ou_domain_core::monitors_parity::MonitorLifecycleHooks;
use ou_domain_core::network_alert_policy_engine::{ActiveMonitorLimitGuard, MonitorPlanCheck};
use ou_domain_core::network_parity::register_network_hooks_with_plans;
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_domain_incidents::call_transcripts::{CallTranscripts, CallTranscriptsRelay};
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_domain_incidents::policy_runs::undelivered_level::{
    UndeliveredLevels, UndeliveredLevelsRelay,
};
use ou_domain_platform::data_security::fix_not_applied_notice::ChannelDispatcherFixEmailSender;
use ou_domain_platform::data_security::fix_verification::LiveDataSecurityFixVerifier;
use ou_domain_platform::data_security::linked_fixes::{
    DataSecurityLinkedFixStarterRelay, DataSecurityLinkedFixes,
};
use ou_domain_platform::security_case_pull_request_follower::ShippedLinkDeploysRelay;
use ou_model_hooks::{
    DashboardUrl, ModelHookDeps, PrivateUserInvitationsRelay, StatusPageSubscriberMessagesRelay,
};
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::playbook_approval::ApprovalSigningKey;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_realtime::{RealtimeBus, RealtimeModelEventEmitter};
use ou_security::{CacheRateLimitStore, ClientIpResolver};
use ou_telemetry::team_label_budget::TeamLabelBudgetHooks;
use ou_telemetry::validation::{
    validate_drop_filter, validate_log_pipeline_processor, validate_log_scrub_rule,
    validate_metric_pipeline_rule, validate_metric_recording_rule_output_name,
    validate_telemetry_retention_days, validate_trace_scrub_rule, DropFilterValidationCandidate,
    MetricPipelineRuleValidationCandidate, ScrubRuleValidationCandidate,
};
use ou_telemetry::{CacheClock, IngestionKeyError, PgBillingProjectAdmission, SystemClock};
use ou_workers::user_notifications::ChannelDispatcher;
use ou_workers::{PgQueueBackend, WorkerQueueBackend};
use ou_workflow::hooks::{ClusterKeySource, WorkflowHookDeps, WorkflowServiceNotice};
use ou_workflow::{PgRunQueue, PgWorkflowTriggerEmitter};
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::datastores::Datastores;
use crate::enterprise::{self, EnterpriseModule};
use crate::keys;
use crate::licensing::{AppEditionWriteGate, EnterpriseLicensing, LicensingRelay};

const STANDARD_SUBSCRIPTION_PLAN_VARS: [&str; 5] = [
    "SUBSCRIPTION_PLAN_FREE",
    "SUBSCRIPTION_PLAN_BASIC",
    "SUBSCRIPTION_PLAN_GROWTH",
    "SUBSCRIPTION_PLAN_SCALE",
    "SUBSCRIPTION_PLAN_ENTERPRISE",
];

fn subscription_plans_from_env(env: &EnvSource, env_names: &[String]) -> SubscriptionPlans {
    let mut seen: HashSet<String> = HashSet::new();
    let mut vars: Vec<(String, String)> = Vec::new();
    for key in STANDARD_SUBSCRIPTION_PLAN_VARS {
        if let Some(val) = env.get_non_empty(key) {
            seen.insert(key.to_string());
            vars.push((key.to_string(), val));
        }
    }
    for name in env_names {
        if name.starts_with("SUBSCRIPTION_PLAN_") && seen.insert(name.clone()) {
            if let Some(val) = env.get_non_empty(name) {
                vars.push((name.clone(), val));
            }
        }
    }
    SubscriptionPlans::from_env(vars)
}

/// Late-bound holder for the server's shared [`BillingProvider`], populated once
/// `EnterpriseModule` initializes during boot (same pattern as [`LicensingRelay`],
/// [`AccessChangeRelay`], and [`PermissionRefreshRelay`]).
///
/// Before a provider is installed, every [`BillingProvider`] call returns
/// [`BillingError::NotEnabled`].
#[derive(Debug, Clone, Default)]
pub struct BillingProviderRelay {
    inner: Arc<RwLock<Option<Arc<dyn BillingProvider>>>>,
}

impl BillingProviderRelay {
    /// Creates an empty relay awaiting Enterprise boot wiring.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs the live [`BillingProvider`] backing all billing hooks and gates.
    pub fn set(&self, provider: Arc<dyn BillingProvider>) {
        *self.inner.write() = Some(provider);
    }

    fn provider(&self) -> Result<Arc<dyn BillingProvider>, BillingError> {
        self.inner
            .read()
            .as_ref()
            .cloned()
            .ok_or(BillingError::NotEnabled)
    }
}

#[async_trait]
impl BillingProvider for BillingProviderRelay {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        self.provider()?.create_customer(customer).await
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        self.provider()?.subscribe_to_plan(request).await
    }

    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        self.provider()?.subscribe_to_metered_plan(request).await
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        self.provider()?.is_promo_code_valid(promo_code).await
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.provider()?
            .change_plan(subscription_id, current_items, new_plan_price_id)
            .await
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .change_quantity(subscription_id, quantity, plan_price_id)
            .await
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        self.provider()?
            .add_or_update_metered_pricing(subscription_id, plan, quantity, options)
            .await
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        self.provider()?.pay_invoice(invoice_id).await
    }

    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        self.provider()?
            .extend_trial(subscription_id, trial_days, now_unix_secs)
            .await
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.provider()?.cancel_subscription(subscription_id).await
    }

    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        self.provider()?.get_customer_balance(customer_id).await
    }

    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        self.provider()?
            .get_subscription_items(subscription_id)
            .await
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.provider()?.get_subscription(subscription_id).await
    }

    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        self.provider()?
            .get_subscription_status(subscription_id)
            .await
    }

    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        self.provider()?
            .list_subscription_statuses(starting_after, limit)
            .await
    }

    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        self.provider()?.get_payment_methods(customer_id).await
    }

    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.provider()?.has_payment_methods(customer_id).await
    }

    async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        self.provider()?
            .metered_billing_start(customer_id, now)
            .await
    }

    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .set_default_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .make_payment_method_default(customer_id, payment_method_id)
            .await
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        self.provider()?
            .sync_subscription_payment_methods_with_customer_default(customer_id)
            .await
    }

    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .delete_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError> {
        self.provider()?.get_setup_intent_secret(customer_id).await
    }

    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        self.provider()?.get_invoices(customer_id).await
    }

    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.provider()?.get_invoice(customer_id, invoice_id).await
    }

    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.provider()?.void_invoice(invoice_id).await
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.provider()?
            .generate_invoice_and_charge_customer(charge)
            .await
    }

    async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.provider()?
            .pay_invoice_with_options(customer_id, invoice_id, can_surface_authentication_prompt)
            .await
    }

    async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        self.provider()?.get_payment_intent(payment_intent_id).await
    }

    async fn should_send_invoices_by_email(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.provider()?
            .should_send_invoices_by_email(customer_id)
            .await
    }

    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        self.provider()?
            .generate_invoice_and_charge_customer_with_email(charge, email)
            .await
    }

    async fn record_marketplace_balance_recharge(
        &self,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<String, BillingError> {
        self.provider()?
            .record_marketplace_balance_recharge(recharge)
            .await
    }
}

fn ingestion_key_error_to_db_error(err: IngestionKeyError) -> DbError {
    match err {
        IngestionKeyError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        IngestionKeyError::ProjectBlocked(msg) => DbError::Forbidden(msg),
        IngestionKeyError::Unavailable(msg) => DbError::ServiceUnavailable(msg),
    }
}

/// Pay-as-you-go `402 PaymentRequired` CRUD gate on `TelemetryIngestionKey`
/// (`TelemetryIngestionKeyService.onBeforeCreate` / `onBeforeUpdate`).
#[derive(Debug, Clone)]
struct TelemetryIngestionKeyPaygHooks {
    admission: Arc<PgBillingProjectAdmission>,
}

impl TelemetryIngestionKeyPaygHooks {
    fn new(admission: Arc<PgBillingProjectAdmission>) -> Self {
        Self { admission }
    }
}

#[async_trait]
impl ModelHooks for TelemetryIngestionKeyPaygHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        let project_id = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| {
                create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            })
            .ok_or_else(|| {
                DbError::BadData(
                    "ProjectId required to create a telemetry ingestion key.".to_string(),
                )
            })?;
        self.admission
            .require_live(&project_id)
            .await
            .map_err(ingestion_key_error_to_db_error)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            let select: Map<String, Value> = [
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]
            .into_iter()
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let mut checked_projects: HashSet<String> = HashSet::new();
            for row in &rows {
                let project_id = row
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
                    .ok_or_else(|| {
                        DbError::BadData(
                            "ProjectId required to enable a telemetry ingestion key.".to_string(),
                        )
                    })?;
                if checked_projects.insert(project_id.to_ascii_lowercase()) {
                    self.admission
                        .require_live(&project_id)
                        .await
                        .map_err(ingestion_key_error_to_db_error)?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Pay-as-you-go `402 PaymentRequired`, unpaid subscription, and active-monitor plan limit CRUD
/// gates on active (non-`Manual`) `Monitor` rows (`MonitorService.onBeforeCreate` /
/// `getCreateLimit` / `onBeforeUpdate` / `assertRoomForMonitorsMadeActive`).
#[derive(Debug, Clone)]
struct MonitorPaygHooks {
    admission: Arc<PgBillingProjectAdmission>,
    monitor_plans: MonitorPlanCheck,
}

impl MonitorPaygHooks {
    fn new(admission: Arc<PgBillingProjectAdmission>, monitor_plans: MonitorPlanCheck) -> Self {
        Self {
            admission,
            monitor_plans,
        }
    }

    fn parse_project_uuid(pid: &str) -> Result<Uuid, DbError> {
        Uuid::parse_str(pid.trim()).map_err(|_| {
            DbError::BadData("Invalid project ID: a project's ID is a UUID.".to_string())
        })
    }
}

#[async_trait]
impl ModelHooks for MonitorPaygHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            let is_manual =
                create_by.data.get("monitorType").and_then(Value::as_str) == Some("Manual");
            if !is_manual {
                if let Some(pid) = create_by.props.normalized_tenant_id().or_else(|| {
                    create_by
                        .data
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                }) {
                    self.admission
                        .require_live(&pid)
                        .await
                        .map_err(ingestion_key_error_to_db_error)?;
                    if let Some(pool) = ctx.service.primary_pool() {
                        let project_uuid = Self::parse_project_uuid(&pid)?;
                        self.monitor_plans
                            .assert_create_allowed(pool, project_uuid)
                            .await?;
                    }
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if on_create.create_by.props.ignore_hooks {
            return Ok(());
        }
        let is_manual = on_create
            .create_by
            .data
            .get("monitorType")
            .and_then(Value::as_str)
            == Some("Manual");
        if is_manual {
            return Ok(());
        }
        let Some(pid) = on_create
            .create_by
            .props
            .normalized_tenant_id()
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            })
        else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let project_uuid = Self::parse_project_uuid(&pid)?;
        if let Some(guard) = self
            .monitor_plans
            .lock_and_assert_room(pool, project_uuid, 1)
            .await?
        {
            on_create.carry_forward = CarryForward::new(guard);
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(guard) = on_create.carry_forward.take::<ActiveMonitorLimitGuard>() {
            guard.release().await;
        }
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        if let Some(guard) =
            on_create.and_then(|carry| carry.carry_forward.take::<ActiveMonitorLimitGuard>())
        {
            guard.release().await;
        }
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut guards: Vec<ActiveMonitorLimitGuard> = Vec::new();
        if !update_by.props.ignore_hooks {
            let explicit_type: Option<String> = update_by
                .data
                .get("monitorType")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let sets_non_manual_type = explicit_type.as_deref().is_some_and(|t| t != "Manual");
            let enables_active =
                update_by.data.get("disableActiveMonitoring") == Some(&Value::Bool(false));
            let unarchives = update_by.data.get("isArchived") == Some(&Value::Bool(false));

            if sets_non_manual_type || enables_active || unarchives {
                let select: Map<String, Value> = [
                    ("_id".to_string(), Value::Bool(true)),
                    ("projectId".to_string(), Value::Bool(true)),
                    ("monitorType".to_string(), Value::Bool(true)),
                ]
                .into_iter()
                .collect();
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                let mut checked_projects: HashSet<String> = HashSet::new();
                let mut made_active_by_project: BTreeMap<Uuid, usize> = BTreeMap::new();
                for row in &rows {
                    let stored_type = row.get("monitorType").and_then(Value::as_str);
                    let effective_type = explicit_type.as_deref().or(stored_type);
                    if effective_type == Some("Manual") {
                        continue;
                    }
                    let project_id = row
                        .get("projectId")
                        .and_then(ou_db_pg::relation_id::read)
                        .ok_or_else(|| {
                            DbError::BadData("ProjectId required to enable monitoring.".to_string())
                        })?;
                    if checked_projects.insert(project_id.to_ascii_lowercase()) {
                        self.admission
                            .require_live(&project_id)
                            .await
                            .map_err(ingestion_key_error_to_db_error)?;
                    }
                    if sets_non_manual_type && stored_type == Some("Manual") {
                        let project_uuid = Self::parse_project_uuid(&project_id)?;
                        *made_active_by_project.entry(project_uuid).or_insert(0) += 1;
                    }
                }
                if !made_active_by_project.is_empty() {
                    if let Some(pool) = ctx.service.primary_pool() {
                        for (project_uuid, adding) in made_active_by_project {
                            match self
                                .monitor_plans
                                .lock_and_assert_room(pool, project_uuid, adding)
                                .await
                            {
                                Ok(Some(guard)) => guards.push(guard),
                                Ok(None) => {}
                                Err(err) => {
                                    for guard in guards {
                                        guard.release().await;
                                    }
                                    return Err(err);
                                }
                            }
                        }
                    }
                }
            }
        }
        if guards.is_empty() {
            Ok(OnUpdate::new(update_by))
        } else {
            Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(guards),
            ))
        }
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(guards) = on_update
            .carry_forward
            .take::<Vec<ActiveMonitorLimitGuard>>()
        {
            for guard in guards {
                guard.release().await;
            }
        }
        Ok(())
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
        if let Some(guards) =
            on_update.and_then(|carry| carry.carry_forward.take::<Vec<ActiveMonitorLimitGuard>>())
        {
            for guard in guards {
                guard.release().await;
            }
        }
    }
}

/// Resource tables carrying per-resource telemetry retention columns
/// (`retainTelemetryDataForDays` / `telemetryRetentionConfig`).
pub const TELEMETRY_RETENTION_RESOURCE_TABLES: &[&str] = &[
    "CephCluster",
    "CloudResource",
    "DatabaseServer",
    "DockerHost",
    "DockerSwarmCluster",
    "Host",
    "IoTFleet",
    "KubernetesCluster",
    "OpenStackCloud",
    "PodmanHost",
    "ProxmoxCluster",
    "RumApplication",
    "ServerlessFunction",
    "Service",
    "StorageArray",
    "VMwareVCenter",
    "XcpNgPool",
];

fn row_opt_str<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => obj.get("value").and_then(Value::as_str),
        _ => None,
    }
}

fn row_opt_f64(row: &PgRow, key: &str) -> Option<f64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn row_opt_i64(row: &PgRow, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn extract_string_array(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect(),
        Some(Value::String(s)) => serde_json::from_str::<Vec<String>>(s).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn merged_row(existing: &PgRow, patch: &PgRow) -> PgRow {
    let mut merged = existing.clone();
    for (k, v) in patch {
        merged.insert(k.clone(), v.clone());
    }
    merged
}

fn validate_scrub_rule_row(row: &PgRow, is_trace: bool) -> Result<(), DbError> {
    let pattern_type = row_opt_str(row, "patternType").unwrap_or_default();
    let custom_regex = row_opt_str(row, "customRegex");
    let fields_to_scrub = row_opt_str(row, "fieldsToScrub");
    let scrub_action = row_opt_str(row, "scrubAction");
    let attribute_keys = extract_string_array(row.get("attributeKeys"));
    let candidate = ScrubRuleValidationCandidate {
        pattern_type,
        custom_regex,
        fields_to_scrub,
        attribute_keys: &attribute_keys,
        scrub_action,
    };
    let result = if is_trace {
        validate_trace_scrub_rule(&candidate)
    } else {
        validate_log_scrub_rule(&candidate)
    };
    result.map_err(|err| DbError::BadData(err.to_string()))
}

/// Save-time validation hook for `LogScrubRule` and `TraceScrubRule` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy)]
struct TelemetryScrubRuleValidationHooks {
    is_trace: bool,
}

#[async_trait]
impl ModelHooks for TelemetryScrubRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            validate_scrub_rule_row(&create_by.data, self.is_trace)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const FIELDS: [&str; 5] = [
            "patternType",
            "customRegex",
            "fieldsToScrub",
            "attributeKeys",
            "scrubAction",
        ];
        if !update_by.props.ignore_hooks && FIELDS.iter().any(|k| update_by.data.contains_key(*k)) {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("patternType", Value::Bool(true)),
                ("customRegex", Value::Bool(true)),
                ("fieldsToScrub", Value::Bool(true)),
                ("attributeKeys", Value::Bool(true)),
                ("scrubAction", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                validate_scrub_rule_row(&candidate, self.is_trace)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

fn validate_drop_filter_row(row: &PgRow) -> Result<(), DbError> {
    let filter_query = row_opt_str(row, "filterQuery").unwrap_or_default();
    let action = row_opt_str(row, "action").unwrap_or_default();
    let sample_percentage = row_opt_f64(row, "samplePercentage");
    let candidate = DropFilterValidationCandidate {
        filter_query,
        action,
        sample_percentage,
    };
    validate_drop_filter(&candidate).map_err(|err| DbError::BadData(err.to_string()))
}

/// Save-time validation hook for `LogDropFilter` and `TraceDropFilter` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
struct TelemetryDropFilterValidationHooks;

#[async_trait]
impl ModelHooks for TelemetryDropFilterValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            validate_drop_filter_row(&create_by.data)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const FIELDS: [&str; 3] = ["filterQuery", "action", "samplePercentage"];
        if !update_by.props.ignore_hooks && FIELDS.iter().any(|k| update_by.data.contains_key(*k)) {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("filterQuery", Value::Bool(true)),
                ("action", Value::Bool(true)),
                ("samplePercentage", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                validate_drop_filter_row(&candidate)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Save-time validation hook for `LogPipelineProcessor` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
struct LogPipelineProcessorValidationHooks;

#[async_trait]
impl ModelHooks for LogPipelineProcessorValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            let processor_type = row_opt_str(&create_by.data, "processorType").unwrap_or_default();
            validate_log_pipeline_processor(processor_type, create_by.data.get("configuration"))
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && (update_by.data.contains_key("processorType")
                || update_by.data.contains_key("configuration"))
        {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("processorType", Value::Bool(true)),
                ("configuration", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                let processor_type = row_opt_str(&candidate, "processorType").unwrap_or_default();
                validate_log_pipeline_processor(processor_type, candidate.get("configuration"))
                    .map_err(|err| DbError::BadData(err.to_string()))?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

fn extract_metric_rule_regex_patterns(row: &PgRow) -> Vec<String> {
    let mut patterns = Vec::new();
    let parsed_filters: Option<Value> = match row.get("filters") {
        Some(Value::Array(_)) => row.get("filters").cloned(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        _ => None,
    };
    if let Some(Value::Array(items)) = parsed_filters {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let cond = obj
                .get("conditionType")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if cond.eq_ignore_ascii_case("Matches Regex")
                || cond.eq_ignore_ascii_case("Does Not Match Regex")
                || cond.eq_ignore_ascii_case("MatchesPattern")
            {
                let pat = obj
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                patterns.push(pat);
            }
        }
    }
    patterns
}

fn validate_metric_pipeline_rule_row(row: &PgRow) -> Result<(), DbError> {
    let rule_type = row_opt_str(row, "ruleType").unwrap_or_default();
    let filter_regex_patterns = extract_metric_rule_regex_patterns(row);
    let rename_to_metric_name =
        row_opt_str(row, "renameToKey").or_else(|| row_opt_str(row, "renameToMetricName"));
    let sample_percentage = row_opt_f64(row, "samplePercentage");
    let candidate = MetricPipelineRuleValidationCandidate {
        rule_type,
        filter_regex_patterns: &filter_regex_patterns,
        rename_to_metric_name,
        sample_percentage,
    };
    validate_metric_pipeline_rule(&candidate).map_err(|err| DbError::BadData(err.to_string()))
}

/// Save-time validation hook for `MetricPipelineRule` (`#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
struct MetricPipelineRuleValidationHooks;

#[async_trait]
impl ModelHooks for MetricPipelineRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            validate_metric_pipeline_rule_row(&create_by.data)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const FIELDS: [&str; 4] = ["ruleType", "filters", "renameToKey", "samplePercentage"];
        if !update_by.props.ignore_hooks && FIELDS.iter().any(|k| update_by.data.contains_key(*k)) {
            let select: Map<String, Value> = [
                ("_id", Value::Bool(true)),
                ("ruleType", Value::Bool(true)),
                ("filters", Value::Bool(true)),
                ("renameToKey", Value::Bool(true)),
                ("samplePercentage", Value::Bool(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in &rows {
                let candidate = merged_row(row, &update_by.data);
                validate_metric_pipeline_rule_row(&candidate)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Save-time validation hook for the `outputMetricName` of `MetricRecordingRule`,
/// `LogRecordingRule` and `TraceRecordingRule` (`#14435` / `#14439`): all three write into the
/// metric store, past the ingest that refuses OneUptime's own metric names.
#[derive(Debug, Clone, Copy, Default)]
struct RecordingRuleValidationHooks;

#[async_trait]
impl ModelHooks for RecordingRuleValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks {
            if let Some(raw) = create_by.data.get("outputMetricName") {
                if !raw.is_null() {
                    let name = raw.as_str().unwrap_or_default();
                    let normalized = validate_metric_recording_rule_output_name(name)
                        .map_err(|err| DbError::BadData(err.to_string()))?;
                    create_by
                        .data
                        .insert("outputMetricName".to_string(), Value::String(normalized));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks {
            if let Some(raw) = update_by.data.get("outputMetricName") {
                // `assertOutputMetricNameNotCleared`: a rule always writes somewhere.
                let name = raw.as_str().unwrap_or_default();
                if name.trim().is_empty() {
                    return Err(DbError::BadData(
                        "A recording rule needs an output metric name. Enter the name of the metric it writes."
                            .to_string(),
                    ));
                }
                let normalized = validate_metric_recording_rule_output_name(name)
                    .map_err(|err| DbError::BadData(err.to_string()))?;
                update_by
                    .data
                    .insert("outputMetricName".to_string(), Value::String(normalized));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

fn collect_retention_config_days(val: &Value, out: &mut Vec<i64>) -> Result<(), DbError> {
    match val {
        Value::Null => Ok(()),
        Value::Number(n) => {
            let days = n
                .as_i64()
                .or_else(|| {
                    n.as_f64()
                        .filter(|f| f.is_finite() && f.fract() == 0.0)
                        .map(|f| f as i64)
                })
                .ok_or_else(|| {
                    DbError::BadData("Telemetry retention days must be a whole number.".to_string())
                })?;
            out.push(days);
            Ok(())
        }
        Value::Object(map) => {
            for child in map.values() {
                collect_retention_config_days(child, out)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn load_retention_limits_for_project(
    ctx: HookContext<'_>,
    project_id: Option<&str>,
    is_root: bool,
) -> (Option<i64>, Option<i64>) {
    if is_root {
        return (None, None);
    }
    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;

    let mut server_max: Option<i64> = None;
    if let Some(gc_table) = find_table("GlobalConfig") {
        let sel = Map::from_iter([("maxTelemetryRetentionInDays".to_string(), Value::Bool(true))]);
        if let Ok(found) = ctx
            .service
            .find_by(
                gc_table,
                Map::new(),
                Some(&sel),
                None,
                0,
                1,
                &root_no_hooks,
                false,
            )
            .await
        {
            server_max = found
                .rows
                .first()
                .and_then(|r| row_opt_i64(r, "maxTelemetryRetentionInDays"));
        }
    }

    let mut project_override_max: Option<i64> = None;
    if let (Some(pid), Some(proj_table)) = (project_id, find_table("Project")) {
        let query = Map::from_iter([("_id".to_string(), Value::String(pid.to_string()))]);
        let sel = Map::from_iter([("maxTelemetryRetentionInDays".to_string(), Value::Bool(true))]);
        if let Ok(found) = ctx
            .service
            .find_by(
                proj_table,
                query,
                Some(&sel),
                None,
                0,
                1,
                &root_no_hooks,
                false,
            )
            .await
        {
            project_override_max = found
                .rows
                .first()
                .and_then(|r| row_opt_i64(r, "maxTelemetryRetentionInDays"));
        }
    }

    (project_override_max, server_max)
}

fn validate_resource_retention_patch(
    data: &PgRow,
    project_override_max: Option<i64>,
    server_max: Option<i64>,
) -> Result<(), DbError> {
    if let Some(raw) = data.get("retainTelemetryDataForDays") {
        if !raw.is_null() {
            let days = row_opt_i64(data, "retainTelemetryDataForDays").ok_or_else(|| {
                DbError::BadData(
                    "retainTelemetryDataForDays must be a whole number of days.".to_string(),
                )
            })?;
            validate_telemetry_retention_days(days, project_override_max, server_max)
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
    }
    if let Some(cfg) = data.get("telemetryRetentionConfig") {
        if !cfg.is_null() {
            let mut days_list = Vec::new();
            collect_retention_config_days(cfg, &mut days_list)?;
            for days in days_list {
                validate_telemetry_retention_days(days, project_override_max, server_max)
                    .map_err(|err| DbError::BadData(err.to_string()))?;
            }
        }
    }
    Ok(())
}

/// Save-time validation hook for resource telemetry retention overrides
/// (`retainTelemetryDataForDays` and `telemetryRetentionConfig`, `#14435` / `#14439`).
#[derive(Debug, Clone, Copy, Default)]
struct TelemetryRetentionValidationHooks;

#[async_trait]
impl ModelHooks for TelemetryRetentionValidationHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.ignore_hooks
            && (create_by.data.contains_key("retainTelemetryDataForDays")
                || create_by.data.contains_key("telemetryRetentionConfig"))
        {
            let project_id = create_by.props.normalized_tenant_id().or_else(|| {
                create_by
                    .data
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read)
            });
            let (project_override_max, server_max) = load_retention_limits_for_project(
                ctx,
                project_id.as_deref(),
                create_by.props.is_root,
            )
            .await;
            validate_resource_retention_patch(&create_by.data, project_override_max, server_max)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.ignore_hooks
            && (update_by.data.contains_key("retainTelemetryDataForDays")
                || update_by.data.contains_key("telemetryRetentionConfig"))
        {
            let tenant_pid = update_by.props.normalized_tenant_id();
            if let Some(pid) = tenant_pid {
                let (project_override_max, server_max) = load_retention_limits_for_project(
                    ctx,
                    Some(pid.as_str()),
                    update_by.props.is_root,
                )
                .await;
                validate_resource_retention_patch(
                    &update_by.data,
                    project_override_max,
                    server_max,
                )?;
            } else if update_by.props.is_root {
                validate_resource_retention_patch(&update_by.data, None, None)?;
            } else {
                let select: Map<String, Value> = [
                    ("_id".to_string(), Value::Bool(true)),
                    ("projectId".to_string(), Value::Bool(true)),
                ]
                .into_iter()
                .collect();
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                let mut checked_projects: HashSet<String> = HashSet::new();
                for row in &rows {
                    let pid = row.get("projectId").and_then(ou_db_pg::relation_id::read);
                    let key = pid.as_deref().unwrap_or_default().to_ascii_lowercase();
                    if checked_projects.insert(key) {
                        let (project_override_max, server_max) =
                            load_retention_limits_for_project(ctx, pid.as_deref(), false).await;
                        validate_resource_retention_patch(
                            &update_by.data,
                            project_override_max,
                            server_max,
                        )?;
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers save-time telemetry rule, filter, processor, recording rule, and
/// resource retention validation hooks via `register_additional` (`#14435` / `#14439`).
pub fn register_telemetry_validation_hooks(
    registry: &mut PgHookRegistry,
    pool: Option<PgPool>,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "TelemetryIngestionTeamLabelBudget",
        Arc::new(TeamLabelBudgetHooks::new(pool)),
    )?;
    registry.register_additional(
        "LogScrubRule",
        Arc::new(TelemetryScrubRuleValidationHooks { is_trace: false }),
    )?;
    registry.register_additional(
        "TraceScrubRule",
        Arc::new(TelemetryScrubRuleValidationHooks { is_trace: true }),
    )?;
    let drop_hooks: Arc<dyn ModelHooks> = Arc::new(TelemetryDropFilterValidationHooks);
    registry.register_additional("LogDropFilter", Arc::clone(&drop_hooks))?;
    registry.register_additional("TraceDropFilter", drop_hooks)?;
    registry.register_additional(
        "LogPipelineProcessor",
        Arc::new(LogPipelineProcessorValidationHooks),
    )?;
    registry.register_additional(
        "MetricPipelineRule",
        Arc::new(MetricPipelineRuleValidationHooks),
    )?;
    for table in [
        "MetricRecordingRule",
        "LogRecordingRule",
        "TraceRecordingRule",
    ] {
        registry.register_additional(table, Arc::new(RecordingRuleValidationHooks))?;
    }
    let retention_hooks: Arc<dyn ModelHooks> = Arc::new(TelemetryRetentionValidationHooks);
    for table in TELEMETRY_RETENTION_RESOURCE_TABLES {
        registry.register_additional(table, Arc::clone(&retention_hooks))?;
    }
    Ok(())
}

/// Registers every crate's model hooks into `registry`, the one the app
/// hands every `PgService`, with `deps`, what they need beside the service:
/// whether the server bills its projects (only then do a plan's limits
/// hold), and the pool the services' own statements run in (a new incident
/// or alert takes its project's next number there, and without one is
/// refused), among the rest. A crate that ports its models' hooks adds its
/// line here; a crate without any yet registers nothing. The workflow models'
/// hooks take `workflow`, what they need beside the service.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
) -> Result<(), HookRegistryError> {
    register_model_hooks_inner(
        registry,
        deps,
        workflow,
        ProjectBillingConfig::default(),
        (keys::DEFAULT_ENCRYPTION_SECRET, None),
        MonitorPlanCheck::off(),
        &HookRelays::default(),
    )
}

/// What the incidents' and on-call models' hooks reach that is built after them: the app puts
/// each here once it has it.
#[derive(Debug, Clone, Default)]
struct HookRelays {
    /// The project's AI service.
    project_llm: ProjectLlmRelay,
    /// What tells a change of who is on call at once.
    schedule_change_teller: ScheduleChangeTellerRelay,
    /// What moves a run on from a level whose every page was reported undelivered.
    undelivered_levels: UndeliveredLevelsRelay,
    /// The work on incidents' call transcripts, which takes back what was posted of a deleted
    /// call's transcript.
    call_transcripts: CallTranscriptsRelay,
    /// What reads a pull request linked to a security case.
    linked_pull_requests: LinkedPullRequestsRelay,
    /// What finds the deploy that shipped a pull request linked to a security case.
    linked_fix_deploys: ShippedLinkDeploysRelay,
    /// What starts following a pull request linked to a Data Security issue once it is kept.
    data_security_linked_fixes: DataSecurityLinkedFixStarterRelay,
    /// What answers a key pressed on another telephony provider's call (the notification
    /// stores ask it; the incidents domain fills it).
    keypad_answers: ou_notifications::on_call_answers::OnCallKeypadAnswersRelay,
    /// What tells a record's feed when an on-call run starts, leaves waiting, or ends from a
    /// crate outside `ou-domain-incidents` (`ou-notifications`, `ou-monitor`, `ou-ai`).
    on_call_run_feed: OnCallRunFeedRelay,
    /// OneUptime Cloud's probe addresses (`IP_WHITELIST`), which no block may touch.
    ip_whitelist: String,
    /// OneUptime's own host (`HOST`) and the host status pages point their DNS at
    /// (`STATUS_PAGE_CNAME_RECORD`), which no block of a domain may touch.
    oneuptime_hosts: (String, String),
    /// Public & team message rate limits for `TeamMember` invitations.
    message_limits: Option<Arc<MessageLimits>>,
}

fn register_model_hooks_inner(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
    project_billing: ProjectBillingConfig,
    (encryption_secret, previous_encryption_secret): (&str, Option<String>),
    monitor_plans: MonitorPlanCheck,
    relays: &HookRelays,
) -> Result<(), HookRegistryError> {
    ou_model_hooks::register_model_hooks(registry, deps)?;
    let mut incidents = ou_domain_incidents::hooks::IncidentsHookDeps::new(deps.billing_enabled)
        .with_encryption_secret(encryption_secret)
        .with_workspace_messaging(deps.workspace_messaging.clone())
        .with_previous_encryption_secret(previous_encryption_secret.clone())
        .with_dashboard_url(deps.dashboard_url.clone())
        .with_project_llm(relays.project_llm.clone())
        .with_schedule_change_teller(relays.schedule_change_teller.clone())
        .with_undelivered_levels(relays.undelivered_levels.clone())
        .with_call_transcripts(relays.call_transcripts.clone());
    if let Some(pool) = &deps.postgres {
        incidents = incidents.with_postgres(pool.clone());
    }
    if let Some(cache) = &deps.cache {
        incidents = incidents.with_cache(Arc::clone(cache) as Arc<dyn CacheBackend>);
    }
    ou_domain_incidents::hooks::register_model_hooks(registry, &incidents)?;
    ou_ai::hooks::register_model_hooks(registry, &deps.server_products)?;
    ou_notifications::model_hooks::register_model_hooks(registry)?;
    ou_domain_core::hooks::register_model_hooks_with_billing_and_limits(
        registry,
        deps.permissions.clone(),
        deps.access_changes.clone(),
        project_billing,
        relays.message_limits.clone(),
    )?;
    // A network alert policy's monitors are held to the project's plan, as Node's engine holds them.
    register_network_hooks_with_plans(registry, Arc::new(monitor_plans))?;
    // Network rules, hidden map nodes and site status history; infrastructure tables.
    ou_domain_core::network_rules::register_network_rule_hooks(registry)?;
    // Probes are told of the work these tables ask for through the app's Valkey.
    let probe_cache = deps
        .cache
        .clone()
        .map(|cache| cache as Arc<dyn ou_cache::CacheBackend>);
    ou_domain_core::infra_hooks::register_infra_hooks(registry, probe_cache.clone())?;
    ou_domain_core::probe_work_hooks::register_probe_work_hooks(registry, probe_cache)?;
    ou_domain_platform::network_address_names::register_network_address_name_hooks(registry)?;
    // `ou_model_hooks` owns the primary `"Monitor"` hook slot; attach
    // `MonitorLifecycleHooks` via `register_additional` so both run in order.
    registry.register_additional("Monitor", Arc::new(MonitorLifecycleHooks))?;
    // A monitor's status, changed under the lock a result's status change takes: the
    // server's Valkey, or this process's own where none is set.
    let status_locks = match &deps.cache {
        Some(cache) => Arc::clone(cache) as Arc<dyn DistributedLock>,
        None => Arc::new(LocalCacheBackend::new(1_000)) as Arc<dyn DistributedLock>,
    };
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        registry,
        status_locks,
        deps.dashboard_url.clone(),
    )?;
    // After the mark that its monitoring was turned off or on: what still pauses it speaks last.
    if let Some(pool) = &deps.postgres {
        ou_domain_incidents::hooks::register_monitor_pause_hooks(registry, pool)?;
    }
    registry.register_additional(
        "Project",
        Arc::new(ou_ai::ProjectAiDailyLimitsHooks::new(deps.billing_enabled)),
    )?;
    ou_workflow::hooks::register_model_hooks(registry, workflow)?;
    // The app's Valkey too, where Node's `GlobalCache` keeps what the other processes read: a
    // blocklist's request for a whole pass, a probe told its Data Security work is due.
    let mut security_data_deps =
        ou_domain_platform::security_data_hooks::SecurityDataHookDeps::new(
            deps.postgres.clone(),
            deps.cache
                .clone()
                .map(|cache| cache as Arc<dyn ou_cache::CacheBackend>),
        )
        .with_dashboard_url(deps.dashboard_url.clone())
        // A pull request linked to a security case is read through the reader the server fills
        // once its database service is built.
        .with_linked_pull_requests(Arc::new(relays.linked_pull_requests.clone()))
        // One linked merged already is followed to its deploy at once, through the finder the
        // server fills once its database service is built.
        .with_linked_fix_deploys(Arc::new(relays.linked_fix_deploys.clone()))
        // A pull request linked to a Data Security issue starts following immediately: leak
        // baseline taken at once, already-merged fix checked at once.
        .with_data_security_linked_fixes(Arc::new(relays.data_security_linked_fixes.clone()))
        .with_encryption_secrets(encryption_secret, previous_encryption_secret);
    // A block is held to everything the project protects, OneUptime Cloud's probes among it.
    if let Some(pool) = deps.postgres.clone() {
        security_data_deps = security_data_deps.with_protected_addresses(Arc::new(
            ou_domain_platform::security_protected_addresses::ProtectedAddresses::new(
                pool,
                relays.ip_whitelist.clone(),
                ou_http_kit::ssrf::SsrfPolicy::default(),
            )
            .with_oneuptime_hosts(
                relays.oneuptime_hosts.0.clone(),
                relays.oneuptime_hosts.1.clone(),
            ),
        ));
    }
    ou_domain_platform::security_data_hooks::register_model_hooks(registry, &security_data_deps)?;
    ou_domain_security::register_model_hooks(
        registry,
        deps.postgres.clone(),
        Arc::new(deps.workspace_messaging.clone()),
    )?;
    ou_auth::sso_hooks::register_sso_model_hooks(registry)?;
    ou_auth::sso_provider_writes::register_sign_in_rule_announcements(
        registry,
        &deps.access_changes,
    )?;
    ou_auth::session_audit::register_session_audit_hooks(registry)?;
    register_telemetry_validation_hooks(registry, deps.postgres.clone())?;
    // Collector Configs: checked before they can reach a host, and versioned.
    ou_ingest::host_collector::register_model_hooks(registry)?;
    Ok(())
}

/// What finds the deploy that shipped a pull request linked to a security case
/// (`FixProductionVerifier.findDeployContainingFix`): the project's recorded changes, a later
/// commit than the merge told by its host's compare - GitHub's as the OneUptime GitHub App, when
/// this server is configured with one; GitLab's, Forgejo's and Gitea's through each repository's
/// connection and the egress guard.
pub(crate) fn linked_fix_deploys(
    env: &EnvSource,
    service: &Arc<PgService>,
    datastores: &Datastores,
) -> FixProductionVerifier {
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut Vec::new());
    let verifier = FixProductionVerifier::new(
        datastores.postgres.clone(),
        Arc::clone(service),
        datastores.clickhouse.clone(),
    )
    .with_code_hosts(CodeHosts::guarded(Arc::clone(service), block_private));
    match crate::features::github_app(env) {
        Some(app) => verifier.with_github_app(Arc::new(app)),
        None => verifier,
    }
}

/// Live Data Security fix verifier (`TelemetryLeak` and `StoreConfiguration` checks, linked fixes,
/// hourly leak re-watch, and `DataSecurityFixNotAppliedNotice` emails).
pub(crate) fn data_security_fix_verifier(
    env: &EnvSource,
    service: &Arc<PgService>,
    datastores: &Datastores,
    realtime: &Arc<dyn RealtimeEventEmitter>,
    public_base_url: &str,
) -> Arc<LiveDataSecurityFixVerifier> {
    let cache = datastores.cache_backend();
    let mail = Arc::new(crate::mail::mail_service_from_parts(
        env,
        Arc::clone(service),
        Some(Arc::clone(&cache)),
        public_base_url,
    ));
    let dispatcher = ChannelDispatcher::new(
        datastores.postgres.clone(),
        Some(mail),
        env,
        crate::billing_enabled(env),
        public_base_url,
    )
    .with_cache(cache);
    Arc::new(
        LiveDataSecurityFixVerifier::new(datastores.postgres.clone(), DashboardUrl::from_env(env))
            .with_email_sender(Arc::new(ChannelDispatcherFixEmailSender::new(dispatcher)))
            .with_realtime(Arc::clone(realtime)),
    )
}

/// Follower and starter for pull requests linked to Data Security issues
/// (`DataSecurityLinkedFixes`): takes telemetry-leak baselines on link, checks already-merged
/// links immediately, and follows open links on their code hosts every 15 minutes.
pub(crate) fn data_security_linked_fixes(
    env: &EnvSource,
    service: &Arc<PgService>,
    datastores: &Datastores,
    realtime: &Arc<dyn RealtimeEventEmitter>,
    public_base_url: &str,
) -> DataSecurityLinkedFixes {
    let ds_verifier =
        data_security_fix_verifier(env, service, datastores, realtime, public_base_url);
    let verifier = linked_fix_deploys(env, service, datastores).with_data_security(ds_verifier);
    DataSecurityLinkedFixes::new(
        datastores.postgres.clone(),
        Arc::clone(service),
        Arc::new(verifier),
    )
    .with_reader(Arc::new(linked_pull_request_reader(env, service)))
    .with_realtime(Arc::clone(realtime))
}

/// What reads a pull request linked to a security case (`LinkedPullRequestReader`): GitHub's as
/// the OneUptime GitHub App, when this server is configured with one; GitLab's, Forgejo's and
/// Gitea's through each repository's connection and the egress guard (`DataSourceEgressGuard`).
pub(crate) fn linked_pull_request_reader(
    env: &EnvSource,
    service: &Arc<PgService>,
) -> LinkedPullRequestReader {
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut Vec::new());
    let reader = LinkedPullRequestReader::new(
        Arc::clone(service),
        Arc::new(GuardedTransport::new(block_private)),
    );
    match crate::features::github_app(env) {
        Some(app) => reader.with_github_app(Arc::new(app)),
        None => reader,
    }
}

/// Which of the API's reads PostgreSQL's read replica may serve
/// (`DATABASE_READ_REPLICA_HOST`), by the marks every write leaves: in Valkey,
/// so that the writes of every process count, as Node's marks did; without
/// Valkey, in this process, the one process of a single-node install. Without
/// a replica, none.
fn replica_router(datastores: &Datastores) -> ReadReplicaRouter {
    match &datastores.read_replica {
        Some(replica) => {
            let router = ReadReplicaRouter::new(true).with_stats(Arc::clone(replica.stats()));
            match &datastores.cache {
                Some(valkey) => router.with_marks(Arc::clone(valkey) as Arc<dyn CacheBackend>),
                None => router,
            }
        }
        None => ReadReplicaRouter::new(false),
    }
}

/// What the model hooks need beside the service, read from `env` and taken
/// from `datastores` once, as Node reads its settings when it starts:
/// whether the server bills its projects (`BILLING_ENABLED`), the app's pool
/// and its Valkey, where the dashboard is (`HTTP_PROTOCOL` and `HOST`), what
/// a source map (`SOURCE_MAP_*`) and a project on the Free plan
/// (`ALLOWED_*_IN_FREE_PLAN`) are held to, and the relay the hooks announce
/// access changes through, which the composition fills with its session
/// checks' resolver ([`AppDatabase::access_changes`]).
pub fn model_hook_deps(env: &EnvSource, datastores: &Datastores) -> ModelHookDeps {
    let mut warnings = Vec::new();
    let free_plan = ou_config::FreePlanLimits::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    // The source map upload routes say what is wrong with these settings.
    let source_map_limits = ou_config::SourceMapLimits::from_env(env, &mut Vec::new());
    ModelHookDeps::new()
        .with_billing_enabled(crate::billing_enabled(env))
        .with_postgres(datastores.postgres.clone())
        .with_dashboard_url(DashboardUrl::from_env(env))
        .with_cache(datastores.app_cache())
        .with_source_map_limits(source_map_limits)
        .with_free_plan_limits(free_plan)
        .with_app_version(env.app_version())
        .with_server_products(ou_db_pg::server_products::ServerProductsSource::from_env(
            env,
            &mut Vec::new(),
        ))
}

/// What the workflow models' hooks need: the app's database, and notices
/// to the workflow service in this app (Node's `WorkflowHostname`,
/// `SERVER_APP_HOSTNAME:APP_PORT`), presenting the installation's cluster
/// key, read on the first notice (`getInstallationClusterKey`).
pub fn workflow_hook_deps(env: &EnvSource, postgres: &PgPool) -> WorkflowHookDeps {
    let host = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .unwrap_or_else(|| "localhost".to_string());
    let app = format!(
        "http://{host}:{}",
        env.parse_port("APP_PORT", 80, &mut Vec::new())
    );
    let (env, pool) = (env.clone(), postgres.clone());
    let key_source: ClusterKeySource = Arc::new(move || {
        let (env, pool) = (env.clone(), pool.clone());
        Box::pin(async move {
            let secret = env.get_non_empty("ONEUPTIME_SECRET");
            let configured = secret.filter(|s| !ou_config::setup::is_shipped_secret_value(Some(s)));
            if let Some(secret) = configured {
                return Ok(secret);
            }
            let signing_key = keys::token_signing_key(&pool, &env).await?;
            let label = ou_security::INSTALLATION_CLUSTER_KEY_LABEL;
            Ok(hex::encode(signing_key.derive_key(label)))
        })
    });
    WorkflowHookDeps::new(
        postgres.clone(),
        WorkflowServiceNotice::new(app, key_source),
    )
}

/// The app's database layer: the config every `PgService` is built from,
/// and the service the app's stores share.
#[derive(Debug, Clone)]
pub struct AppDatabase {
    config: PgServiceConfig,
    service: Arc<PgService>,
    emitters: ModelEventEmitters,
    realtime_bus: Option<RealtimeBus>,
    realtime_model_emitter: Option<Arc<RealtimeModelEventEmitter>>,
    access_changes: AccessChangeRelay,
    permissions: PermissionRefreshRelay,
    licensing: LicensingRelay,
    enterprise_features: Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures>,
    billing_provider: BillingProviderRelay,
    workspace_messaging: WorkspaceMessagingRelay,
    /// What counts and sends a new private user's invitation: filled once the identity routes,
    /// whose mail and counts it uses, are built.
    private_user_invitations: PrivateUserInvitationsRelay,
    /// What sends a status page subscriber created through the API its confirmation or welcome:
    /// filled once the status page domain is built.
    status_page_subscriber_messages: StatusPageSubscriberMessagesRelay,
    relays: HookRelays,
    /// The key a playbook step's approval buttons are signed under, once the installation's token
    /// signing key is loaded.
    approval_signing_key: ApprovalSigningKey,
    trial_gate: Arc<dyn TrialFeatureGate>,
    /// Pay-as-you-go billing's admission of a project, where billing is on.
    payg_admission: Option<Arc<PgBillingProjectAdmission>>,
    /// Server-side product analytics (PostHog), outbound marketing events, and GA4 Measurement Protocol (`#14695`, `#15568`).
    saas_analytics: Arc<SaasAnalytics>,
    /// Per-project activation milestone recorder shared across PG hooks, ClickHouse ingest,
    /// identity invitations, on-call execution, and subscribers (`#14805`).
    milestones: Arc<ProjectMilestones>,
    /// Process-wide `RehashOnUse` tracker shared by credential verifiers during
    /// `ENCRYPTION_SECRET` rotation.
    rehash_on_use: Arc<RehashOnUse>,
}

impl AppDatabase {
    /// The database layer on `datastores`, set up from `env` as Node's
    /// `DatabaseService` is: `ENCRYPTION_SECRET` for the encrypted and hashed
    /// columns, with `ENCRYPTION_SECRET_PREVIOUS` read too during a rotation,
    /// model changes published on the realtime bus when there is a Valkey,
    /// every crate's model hooks, and the permission checks of an install
    /// that bills its projects or not, as Node reads `BILLING_ENABLED`.
    pub fn new(env: &EnvSource, datastores: &Datastores) -> Result<Self, HookRegistryError> {
        Self::with_enterprise(env, datastores, None)
    }

    /// The same, with the hooks and the audit log recorder of the
    /// Enterprise Edition's `module`, where the server runs one
    /// ([`crate::enterprise`]).
    pub fn with_enterprise(
        env: &EnvSource,
        datastores: &Datastores,
        module: Option<&Arc<dyn EnterpriseModule>>,
    ) -> Result<Self, HookRegistryError> {
        Self::with_enterprise_env(env, &[], datastores, module)
    }

    /// The same, with the environment variable names `env_names` so
    /// `SUBSCRIPTION_PLAN_*` plan limits are enforced when workflow triggers
    /// evaluate a project's plan on a server with billing enabled.
    pub fn with_enterprise_env(
        env: &EnvSource,
        env_names: &[String],
        datastores: &Datastores,
        module: Option<&Arc<dyn EnterpriseModule>>,
    ) -> Result<Self, HookRegistryError> {
        // The hooks post to the workspaces through the relay the engine fills once the service
        // it reads is built, below.
        let workspace_messaging = WorkspaceMessagingRelay::new();
        let private_user_invitations = PrivateUserInvitationsRelay::new();
        let status_page_subscriber_messages = StatusPageSubscriberMessagesRelay::new();
        let deps = model_hook_deps(env, datastores)
            .with_workspace_messaging(workspace_messaging.clone())
            .with_private_user_invitations(private_user_invitations.clone())
            .with_status_page_subscriber_messages(status_page_subscriber_messages.clone());
        let billing_enabled = deps.billing_enabled;
        let billing_relay = BillingProviderRelay::new();
        let billing_settings = BillingSettings::new(
            billing_enabled,
            env.get("BILLING_PRIVATE_KEY").unwrap_or_default(),
            env.get("WATCHED_TABLE_STRIPE_PRICE_ID").unwrap_or_default(),
        );
        let subscription_plans = subscription_plans_from_env(env, env_names);
        let billing_provider: Arc<dyn BillingProvider> = Arc::new(billing_relay.clone());
        let saas_analytics = Arc::new(SaasAnalytics::from_env(env, module.is_some()));
        let project_billing = ProjectBillingConfig {
            billing_enabled,
            billing_settings: billing_settings.clone(),
            subscription_plans: subscription_plans.clone(),
            billing_provider: Some(Arc::clone(&billing_provider)),
            cache: Some(datastores.cache_backend()),
            pool: Some(datastores.postgres.clone()),
            saas_analytics: Arc::clone(&saas_analytics),
            operator_slack: OperatorSlackWebhooks::from_lookup(|name| env.get_non_empty(name)),
        };
        let encryption_secret = keys::encryption_secret(env);
        let previous_encryption_secret = env.previous_encryption_secret();
        let rehash_on_use = Arc::new(RehashOnUse::new(
            datastores.postgres.clone(),
            &encryption_secret,
            previous_encryption_secret.as_deref(),
        ));
        let mut hooks = PgHookRegistry::new();
        let workflow = workflow_hook_deps(env, &datastores.postgres);
        let message_limits = Arc::new(MessageLimits::new(
            Arc::new(CacheRateLimitStore::new(datastores.app_cache())),
            MessageLimitConfig::from_env(env),
            ClientIpResolver::from_env(env),
        ));
        let relays = HookRelays {
            ip_whitelist: env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
            oneuptime_hosts: (
                env.get_non_empty("HOST").unwrap_or_default(),
                env.get_non_empty("STATUS_PAGE_CNAME_RECORD")
                    .unwrap_or_default(),
            ),
            message_limits: Some(message_limits),
            ..HookRelays::default()
        };
        let monitor_plans = MonitorPlanCheck::from_env(env, billing_enabled);
        register_model_hooks_inner(
            &mut hooks,
            &deps,
            &workflow,
            project_billing,
            (&encryption_secret, previous_encryption_secret.clone()),
            monitor_plans.clone(),
            &relays,
        )?;
        // What a trial without a card is held back from (`ou_db_pg::trial_features`):
        // nothing on a self-hosted server.
        let mut trial_gate: Arc<dyn TrialFeatureGate> = Arc::new(NothingHeldBack);
        let mut payg_admission = None;
        if billing_enabled {
            let billing_service = Arc::new(BillingService::new(
                billing_settings,
                Some(billing_provider),
            ));
            let admission = Arc::new(PgBillingProjectAdmission::new(
                datastores.postgres.clone(),
                true,
                subscription_plans,
                Some(billing_service),
                Some(datastores.cache_backend()),
                Arc::new(SystemClock) as Arc<dyn CacheClock>,
            ));
            hooks.register_additional(
                "TelemetryIngestionKey",
                Arc::new(TelemetryIngestionKeyPaygHooks::new(Arc::clone(&admission))),
            )?;
            hooks.register_additional(
                "Monitor",
                Arc::new(MonitorPaygHooks::new(Arc::clone(&admission), monitor_plans)),
            )?;
            payg_admission = Some(Arc::clone(&admission));
            trial_gate = admission as Arc<dyn TrialFeatureGate>;
            crate::trial_features::register_trial_feature_hooks(&mut hooks, &trial_gate)?;
        }
        enterprise::register_model_hooks(module, &mut hooks)?;
        let bus = RealtimeBus::with_pubsub(datastores.pubsub_backend());
        let realtime_model_emitter = Arc::new(RealtimeModelEventEmitter::new(&bus));
        let realtime_emitter: Arc<dyn RealtimeEventEmitter> =
            Arc::clone(&realtime_model_emitter) as Arc<dyn RealtimeEventEmitter>;
        let realtime_bus = Some(bus);
        let licensing = LicensingRelay::new();
        let enterprise_features =
            crate::licensing::server_features(module.is_some(), billing_enabled, licensing.clone());
        let edition_gate = Arc::new(AppEditionWriteGate::new(
            module.is_some(),
            licensing.clone(),
        ));
        let replica_router = Arc::new(replica_router(datastores));
        let base_config = PgServiceConfig {
            encryption_secret: encryption_secret.clone(),
            previous_encryption_secret: previous_encryption_secret.clone(),
            rbac: RbacEngine::new()
                .with_billing_enabled(billing_enabled)
                .with_edition_gate(edition_gate),
            replica_router: Arc::clone(&replica_router),
            audit_emitter: enterprise::audit_log_recorder(module, datastores),
            workflow_emitter: None,
            realtime_emitter: Some(Arc::clone(&realtime_emitter)),
            hooks,
        };
        let executor: Arc<dyn PgExecutor> = Arc::new(SqlxPgExecutor::with_waiters(
            datastores.postgres.clone(),
            datastores.read_replica.clone(),
            datastores.postgres_waiters.clone(),
        ));
        let analytics: Option<Arc<dyn MilestoneAnalyticsSink>> =
            crate::milestones::PostHogMilestoneAnalytics::from_env(
                env,
                billing_enabled,
                module.is_some(),
            )
            .map(|sink| Arc::new(sink) as Arc<dyn MilestoneAnalyticsSink>);
        let milestones = Arc::new(ProjectMilestones::new(
            datastores.postgres.clone(),
            deps.access_changes.clone(),
            analytics,
        ));
        {
            let ch_milestones = Arc::clone(&milestones);
            datastores.clickhouse.set_insert_observer(Arc::new(
                move |table: &str, bytes: &[u8]| {
                    ch_milestones.note_clickhouse_insert(table, bytes);
                },
            ));
        }
        // WorkflowLog rows are written through a service whose writes start no
        // workflow (preventing any circular reference while keeping hooks and
        // emitters consistent).
        let runs_service = Arc::new(
            PgService::new(Arc::clone(&executor), base_config.clone())
                .with_access_changes(deps.access_changes.clone())
                .with_milestones(Arc::clone(&milestones)),
        );
        let standing_settings = PgAuthSettings {
            encryption_secret: Some(encryption_secret),
            previous_encryption_secret,
            billing_enabled,
            subscription_plans: SubscriptionPlan::from_env(crate::env_vars(env, env_names)),
            mcp_oauth_enabled: false,
            enterprise_edition: module.is_some(),
        };
        let standing_resolver = PgAuthResolver::with_signing_key(
            datastores.postgres.clone(),
            standing_settings,
            String::new(),
        )
        .with_shared_cache(datastores.cache_backend());
        let standing: Arc<dyn AuthResolver> = Arc::new(standing_resolver);
        let jobs: Arc<dyn WorkerQueueBackend> =
            Arc::new(PgQueueBackend::new(datastores.postgres.clone()));
        let quota_cache = ou_workflow::WorkflowQuotaCache::new(
            datastores.cache_backend(),
            datastores.atomic_cache(),
            ou_workflow::workflow_quota_cache_ttl(env),
        );
        let runs = Arc::new(
            PgRunQueue::new(datastores.postgres.clone(), runs_service, standing, jobs)
                .with_quota_cache(quota_cache),
        );
        let workflow_emitter: Arc<dyn WorkflowTriggerEmitter> = Arc::new(
            PgWorkflowTriggerEmitter::new(datastores.postgres.clone(), runs),
        );
        // What is written round the service and told to open pages marks its table for the
        // read replica's routing as it is told; the service marks its own writes.
        let emitters = ModelEventEmitters {
            audit: base_config.audit_emitter.clone(),
            workflow: Arc::clone(&workflow_emitter),
            realtime: MarkingRealtimeEmitter::wrap(realtime_emitter, replica_router),
        };
        let config = PgServiceConfig {
            workflow_emitter: Some(workflow_emitter),
            ..base_config
        };
        let service = Arc::new(
            PgService::new(executor, config.clone())
                .with_access_changes(deps.access_changes.clone())
                .with_milestones(Arc::clone(&milestones)),
        );
        let http_protocol = env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "http".to_string());
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let public_base_url = format!("{http_protocol}://{host}");
        let approval_signing_key = ApprovalSigningKey::default();
        let approval_protected = Arc::new(
            ou_domain_platform::security_protected_addresses::ProtectedAddresses::new(
                datastores.postgres.clone(),
                relays.ip_whitelist.clone(),
                ou_http_kit::ssrf::SsrfPolicy::default(),
            )
            .with_oneuptime_hosts(
                relays.oneuptime_hosts.0.clone(),
                relays.oneuptime_hosts.1.clone(),
            ),
        );
        let approval_evidence = Arc::new(
            ou_domain_platform::security_playbook_decision::PlatformPlaybookApprovalEvidenceReader::new(
                Some(datastores.clickhouse.clone()),
                approval_protected,
            ),
        );
        let live_workspace_messaging = LiveWorkspaceMessaging::new(
            datastores.postgres.clone(),
            Arc::clone(&service),
            public_base_url.clone(),
        )
        .with_approval_signing_key(approval_signing_key.clone())
        .with_playbook_approval_evidence(approval_evidence);
        workspace_messaging.fill(Arc::new(live_workspace_messaging));
        relays
            .linked_pull_requests
            .fill(Arc::new(linked_pull_request_reader(env, &service)));
        relays
            .linked_fix_deploys
            .fill(Arc::new(linked_fix_deploys(env, &service, datastores)));
        relays
            .data_security_linked_fixes
            .fill(Arc::new(data_security_linked_fixes(
                env,
                &service,
                datastores,
                &emitters.realtime,
                &public_base_url,
            )));
        Ok(Self {
            config,
            service,
            emitters,
            realtime_bus,
            realtime_model_emitter: Some(realtime_model_emitter),
            access_changes: deps.access_changes,
            permissions: deps.permissions,
            licensing,
            enterprise_features,
            billing_provider: billing_relay,
            workspace_messaging,
            private_user_invitations,
            status_page_subscriber_messages,
            relays,
            approval_signing_key,
            trial_gate,
            payg_admission,
            saas_analytics,
            milestones,
            rehash_on_use,
        })
    }

    /// Process-wide [`RehashOnUse`] tracker for `ENCRYPTION_SECRET` key rotation.
    pub fn rehash_on_use(&self) -> Arc<RehashOnUse> {
        Arc::clone(&self.rehash_on_use)
    }

    /// Shared server-side product analytics, outbound marketing event dispatcher, and
    /// Google Analytics Measurement Protocol client (`#14695`, `#15568`).
    pub fn saas_analytics(&self) -> Arc<SaasAnalytics> {
        Arc::clone(&self.saas_analytics)
    }

    /// The shared [`ProjectMilestones`] recorder wired to Postgres, `AccessChangeRelay`,
    /// ClickHouse ingest, and optional PostHog analytics (`#14805`).
    pub fn milestones(&self) -> Arc<ProjectMilestones> {
        Arc::clone(&self.milestones)
    }

    /// The admission every ingest path holds a project to (`ProjectAdmission`): a project a
    /// master admin blocked is refused, then pay-as-you-go billing is asked where billing is on.
    pub fn project_admission(
        &self,
        pool: sqlx::PgPool,
    ) -> ou_telemetry::ingestion_keys::ProjectAdmission {
        match &self.payg_admission {
            Some(admission) => Arc::clone(admission).into_project_admission(),
            None => ou_telemetry::ingestion_keys::ProjectAdmission::new(
                pool,
                Arc::new(ou_telemetry::ingestion_keys::BillingDisabled),
                Arc::new(SystemClock) as Arc<dyn CacheClock>,
            ),
        }
    }

    /// How a project's way to pay is read where billing is on (`PayAsYouGoBillingService
    /// .canUsePayAsYouGo`): `None` on a server without billing.
    pub fn payg_admission(&self) -> Option<Arc<PgBillingProjectAdmission>> {
        self.payg_admission.clone()
    }

    /// Whether a project may run what is billed as it is used, as a monitor's create asks
    /// (`PayAsYouGoBillingService`): on OneUptime Cloud only; none on a self-hosted server.
    pub fn pay_as_you_go(&self) -> Option<Arc<dyn ou_telemetry::ingestion_keys::PayAsYouGo>> {
        self.payg_admission.as_ref().map(|admission| {
            Arc::clone(admission) as Arc<dyn ou_telemetry::ingestion_keys::PayAsYouGo>
        })
    }

    /// What a trial without a card is held back from (`ou_db_pg::trial_features`):
    /// on OneUptime Cloud, the features that connect out or run code until the
    /// project pays; nothing on a self-hosted server.
    pub fn trial_gate(&self) -> Arc<dyn TrialFeatureGate> {
        Arc::clone(&self.trial_gate)
    }

    /// The config every `PgService` the app builds is built from.
    pub fn config(&self) -> PgServiceConfig {
        self.config.clone()
    }

    /// The `PgService` the app's stores share, on the app's PostgreSQL pool.
    pub fn service(&self) -> Arc<PgService> {
        Arc::clone(&self.service)
    }

    /// What the app's writes tell beyond their own table - the audit log
    /// (Enterprise Edition), the workflows listening for them, the pages
    /// open on the record - for a store that writes without the shared
    /// service and must tell the same.
    pub fn emitters(&self) -> ModelEventEmitters {
        self.emitters.clone()
    }

    /// The bus the model events go out on, and the `/realtime` socket
    /// listens to: through Valkey, so every replica hears every other.
    /// `None` without a Valkey.
    pub fn realtime_bus(&self) -> Option<RealtimeBus> {
        self.realtime_bus.clone()
    }

    /// The shared realtime model-event emitter on [`Self::realtime_bus`], also used for
    /// ClickHouse analytics model creates (`ExceptionItemV3`, #14120).
    pub fn realtime_model_emitter(&self) -> Option<Arc<RealtimeModelEventEmitter>> {
        self.realtime_model_emitter.clone()
    }

    /// The relay the model hooks announce the access changes they make
    /// through (Node's `RealtimeAccessChanges`): the composition fills it
    /// with its session checks' resolver once that is built, which tells this
    /// server and the others; an announcement before that is said in the log.
    pub fn access_changes(&self) -> AccessChangeRelay {
        self.access_changes.clone()
    }

    /// The relay the model hooks refresh and invalidate cached user/project
    /// permission snapshots through: filled by the composition once the shared
    /// `PgAuthResolver` is built.
    pub fn permissions(&self) -> PermissionRefreshRelay {
        self.permissions.clone()
    }

    /// Installs the server's shared [`EnterpriseLicensing`] provider into the
    /// live edition write gate (`AppEditionWriteGate`) used by `RbacEngine`.
    pub fn set_licensing(&self, licensing: Arc<dyn EnterpriseLicensing>) {
        self.licensing.set(licensing);
    }

    /// The relay the server's license is read through once the Enterprise
    /// module has booted: what the edition write gate reads, and what tells
    /// Community code whether an Enterprise feature works now
    /// ([`crate::licensing::LicensedFeatures`]).
    pub fn licensing(&self) -> LicensingRelay {
        self.licensing.clone()
    }

    /// Which Enterprise Edition features are currently active on this server
    /// (`CommunityEditionFeatures` on Community Edition, [`crate::licensing::LicensedFeatures`]
    /// reading the live license relay on Enterprise Edition, `#14825`).
    pub fn enterprise_features(
        &self,
    ) -> Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures> {
        Arc::clone(&self.enterprise_features)
    }

    /// Installs the server's shared [`BillingProvider`] into the live billing
    /// relay used by `ProjectHooks` and pay-as-you-go CRUD gates.
    pub fn set_billing_provider(&self, provider: Arc<dyn BillingProvider>) {
        self.billing_provider.set(provider);
    }

    /// Hands the project's AI service to the model hooks: a new incident's or alert's
    /// automatic investigation asks it whether today's AI budget still lets one be queued.
    pub fn set_project_llm(&self, llm: Arc<dyn ProjectLlm>) {
        self.relays.project_llm.set(llm);
    }

    /// Hands what tells a change of who is on call to the model hooks: a user override's write
    /// tells through it at once whoever it puts on call.
    pub fn set_schedule_change_teller(&self, teller: Arc<ScheduleChangeTeller>) {
        self.relays.schedule_change_teller.fill(teller);
    }

    /// What answers a key pressed on the call of an on-call page that another provider than
    /// Twilio placed: the notification stores hold it, and the incidents domain fills it once it
    /// is built, so the key is answered as one pressed on Twilio's call is.
    pub fn keypad_answers(&self) -> ou_notifications::on_call_answers::OnCallKeypadAnswersRelay {
        self.relays.keypad_answers.clone()
    }

    /// What tells a record's feed about an on-call run from crates outside `ou-domain-incidents`
    /// (`ou-notifications`, `ou-monitor`, `ou-ai`, and worker follow-ups): filled by the
    /// incidents domain or worker bootstrap with the shared [`ou_domain_incidents::paging_feed::PagingFeed`].
    pub fn on_call_run_feed(&self) -> OnCallRunFeedRelay {
        self.relays.on_call_run_feed.clone()
    }

    /// Hands what moves an on-call run on from a level whose every page was reported
    /// undelivered to the model hooks, which ask it as a page's notification fails.
    pub fn set_undelivered_levels(&self, levels: Arc<UndeliveredLevels>) {
        self.relays.undelivered_levels.fill(levels);
    }

    /// Hands the work on incidents' call transcripts to the model hooks: an incident's call that
    /// is deleted takes back through it what OneUptime AI read in its transcript, wherever it was
    /// posted. The first one handed over stays.
    pub fn set_call_transcripts(&self, transcripts: CallTranscripts) {
        self.relays.call_transcripts.fill(transcripts);
    }

    /// Signs a playbook step's approval buttons, in the messages the workspace engine posts, under
    /// the installation's token signing key (`TokenSigningKey.get`), now that it is loaded.
    pub fn set_approval_signing_key(&self, token_signing_key: &str) {
        self.approval_signing_key.set(token_signing_key);
    }

    /// The shared [`WorkspaceMessagingRelay`] filled with [`LiveWorkspaceMessaging`]
    /// backed by PostgreSQL and the shared [`PgService`] (`#14450`).
    pub fn workspace_messaging(&self) -> WorkspaceMessagingRelay {
        self.workspace_messaging.clone()
    }

    /// Where the private users' hooks find what counts and sends their invitations, for the
    /// identity routes to fill.
    pub fn private_user_invitations(&self) -> PrivateUserInvitationsRelay {
        self.private_user_invitations.clone()
    }

    /// Where the status page subscribers' hooks find what sends a new subscriber its
    /// confirmation or welcome, for the status page domain to fill.
    pub fn status_page_subscriber_messages(&self) -> StatusPageSubscriberMessagesRelay {
        self.status_page_subscriber_messages.clone()
    }
}
