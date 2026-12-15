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
//! Not there yet, for want of a Rust port: the read replica
//! (`DATABASE_READ_REPLICA_*`): every read goes to the primary.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, BillingSubscription, Invoice,
    InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge,
    MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions, NewCustomer,
    PaymentIntentState, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_config::EnvSource;
use ou_db_pg::{
    AccessChangeRelay, CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate,
    OnUpdate, PermissionRefreshRelay, PgExecutor, PgHookRegistry, PgService, PgServiceConfig,
    RbacEngine, ReadReplicaRouter, RealtimeEventEmitter, SqlxPgExecutor, UpdateBy,
    WorkflowTriggerEmitter,
};
use ou_domain_core::hooks::ProjectBillingConfig;
use ou_model_hooks::{DashboardUrl, ModelHookDeps};
use ou_realtime::{RealtimeBus, RealtimeModelEventEmitter};
use ou_telemetry::{CacheClock, IngestionKeyError, PgBillingProjectAdmission, SystemClock};
use ou_workers::{PgQueueBackend, WorkerQueueBackend};
use ou_workflow::hooks::{ClusterKeySource, WorkflowHookDeps, WorkflowServiceNotice};
use ou_workflow::{PgRunQueue, PgWorkflowTriggerEmitter};
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sqlx::PgPool;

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

/// Pay-as-you-go `402 PaymentRequired` CRUD gate on active (non-`Manual`) `Monitor`
/// rows (`MonitorService.onBeforeCreate` / `onBeforeUpdate`).
#[derive(Debug, Clone)]
struct MonitorPaygHooks {
    admission: Arc<PgBillingProjectAdmission>,
}

impl MonitorPaygHooks {
    fn new(admission: Arc<PgBillingProjectAdmission>) -> Self {
        Self { admission }
    }
}

#[async_trait]
impl ModelHooks for MonitorPaygHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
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
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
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
                for row in &rows {
                    let effective_type = explicit_type
                        .as_deref()
                        .or_else(|| row.get("monitorType").and_then(Value::as_str));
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
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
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
    register_model_hooks_inner(registry, deps, workflow, ProjectBillingConfig::default())
}

fn register_model_hooks_inner(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
    project_billing: ProjectBillingConfig,
) -> Result<(), HookRegistryError> {
    ou_model_hooks::register_model_hooks(registry, deps)?;
    let mut incidents = ou_domain_incidents::hooks::IncidentsHookDeps::new(deps.billing_enabled);
    if let Some(pool) = &deps.postgres {
        incidents = incidents.with_postgres(pool.clone());
    }
    ou_domain_incidents::hooks::register_model_hooks(registry, &incidents)?;
    ou_ai::hooks::register_model_hooks(registry)?;
    ou_notifications::model_hooks::register_model_hooks(registry)?;
    ou_domain_core::hooks::register_model_hooks_with_billing(
        registry,
        deps.permissions.clone(),
        deps.access_changes.clone(),
        project_billing,
    )?;
    registry.register_additional(
        "Project",
        Arc::new(ou_ai::ProjectAiDailyLimitsHooks::new(deps.billing_enabled)),
    )?;
    ou_workflow::hooks::register_model_hooks(registry, workflow)?;
    ou_domain_platform::security_data_hooks::register_model_hooks(
        registry,
        &ou_domain_platform::security_data_hooks::SecurityDataHookDeps::new(
            deps.postgres.clone(),
            None,
        ),
    )?;
    Ok(())
}

/// What the model hooks need beside the service, read from `env` and taken
/// from `datastores` once, as Node reads its settings when it starts:
/// whether the server bills its projects (`BILLING_ENABLED`), the app's pool
/// and its Valkey, where the dashboard is (`HTTP_PROTOCOL` and `HOST`), and
/// the relay the hooks announce access changes through, which the
/// composition fills with its session checks' resolver
/// ([`AppDatabase::access_changes`]).
pub fn model_hook_deps(env: &EnvSource, datastores: &Datastores) -> ModelHookDeps {
    ModelHookDeps::new()
        .with_billing_enabled(crate::billing_enabled(env))
        .with_postgres(datastores.postgres.clone())
        .with_dashboard_url(DashboardUrl::from_env(env))
        .with_cache(datastores.app_cache())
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
    realtime_bus: Option<RealtimeBus>,
    access_changes: AccessChangeRelay,
    permissions: PermissionRefreshRelay,
    licensing: LicensingRelay,
    billing_provider: BillingProviderRelay,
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
        let deps = model_hook_deps(env, datastores);
        let billing_enabled = deps.billing_enabled;
        let billing_relay = BillingProviderRelay::new();
        let billing_settings = BillingSettings::new(
            billing_enabled,
            env.get("BILLING_PRIVATE_KEY").unwrap_or_default(),
            env.get("WATCHED_TABLE_STRIPE_PRICE_ID").unwrap_or_default(),
        );
        let subscription_plans = subscription_plans_from_env(env, env_names);
        let billing_provider: Arc<dyn BillingProvider> = Arc::new(billing_relay.clone());
        let project_billing = ProjectBillingConfig {
            billing_enabled,
            billing_settings: billing_settings.clone(),
            subscription_plans: subscription_plans.clone(),
            billing_provider: Some(Arc::clone(&billing_provider)),
            cache: Some(datastores.cache_backend()),
        };
        let mut hooks = PgHookRegistry::new();
        let workflow = workflow_hook_deps(env, &datastores.postgres);
        register_model_hooks_inner(&mut hooks, &deps, &workflow, project_billing)?;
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
            hooks.register_additional("Monitor", Arc::new(MonitorPaygHooks::new(admission)))?;
        }
        enterprise::register_model_hooks(module, &mut hooks)?;
        let realtime_bus = Some(RealtimeBus::with_pubsub(datastores.pubsub_backend()));
        let realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>> =
            realtime_bus.as_ref().map(|bus| {
                Arc::new(RealtimeModelEventEmitter::new(bus)) as Arc<dyn RealtimeEventEmitter>
            });
        let encryption_secret = keys::encryption_secret(env);
        let previous_encryption_secret = env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
        let licensing = LicensingRelay::new();
        let edition_gate = Arc::new(AppEditionWriteGate::new(
            module.is_some(),
            licensing.clone(),
        ));
        let base_config = PgServiceConfig {
            encryption_secret: encryption_secret.clone(),
            previous_encryption_secret: previous_encryption_secret.clone(),
            rbac: RbacEngine::new()
                .with_billing_enabled(billing_enabled)
                .with_edition_gate(edition_gate),
            replica_router: Arc::new(ReadReplicaRouter::new(false)),
            audit_emitter: enterprise::audit_log_recorder(module, datastores),
            workflow_emitter: None,
            realtime_emitter,
            hooks,
        };
        let executor: Arc<dyn PgExecutor> =
            Arc::new(SqlxPgExecutor::new(datastores.postgres.clone(), None));
        // WorkflowLog rows are written through a service whose writes start no
        // workflow (preventing any circular reference while keeping hooks and
        // emitters consistent).
        let runs_service = Arc::new(PgService::new(Arc::clone(&executor), base_config.clone()));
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
        let runs = Arc::new(PgRunQueue::new(
            datastores.postgres.clone(),
            runs_service,
            standing,
            jobs,
        ));
        let workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>> = Some(Arc::new(
            PgWorkflowTriggerEmitter::new(datastores.postgres.clone(), runs),
        ));
        let config = PgServiceConfig {
            workflow_emitter,
            ..base_config
        };
        let service = Arc::new(PgService::new(executor, config.clone()));
        Ok(Self {
            config,
            service,
            realtime_bus,
            access_changes: deps.access_changes,
            permissions: deps.permissions,
            licensing,
            billing_provider: billing_relay,
        })
    }

    /// The config every `PgService` the app builds is built from.
    pub fn config(&self) -> PgServiceConfig {
        self.config.clone()
    }

    /// The `PgService` the app's stores share, on the app's PostgreSQL pool.
    pub fn service(&self) -> Arc<PgService> {
        Arc::clone(&self.service)
    }

    /// The bus the model events go out on, and the `/realtime` socket
    /// listens to: through Valkey, so every replica hears every other.
    /// `None` without a Valkey.
    pub fn realtime_bus(&self) -> Option<RealtimeBus> {
        self.realtime_bus.clone()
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

    /// Installs the server's shared [`BillingProvider`] into the live billing
    /// relay used by `ProjectHooks` and pay-as-you-go CRUD gates.
    pub fn set_billing_provider(&self, provider: Arc<dyn BillingProvider>) {
        self.billing_provider.set(provider);
    }
}
