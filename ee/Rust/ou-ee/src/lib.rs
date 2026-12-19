//! OneUptime Enterprise Edition (`ou-ee`) assembly module (`#13753`, `#13754`, `#13755`).
//!
//! Mirrors `ee/Server/Index.ts` (`ENTERPRISE_AREAS` 16-area load-bearing assembly order):
//! `License` -> `Identity` (SCIM) -> `TeamCompliance` -> `AuditLog` -> `LicenseServer`
//! -> `AdminHealth` -> `Workers` -> `WhiteLabel` -> `Marketplace` (self-hosted)
//! -> `AuditLogExport` -> `Backup` -> `CustomNotificationChannels` -> `SessionLength`
//! -> `HelpAndSupport` -> `Billing` -> `CloudMarketplace`.
//!
//! Startup fault isolation: `init()` and `register_worker_jobs()` iterate every area in order;
//! a single area error NEVER halts subsequent areas, and all errors are aggregated and returned.
//! Router hygiene: every mounted `/api` and `/identity` router applies auth/entitlement checks
//! strictly per-route (never a blanket `.layer(...)` intercepting core routes). The one layer
//! ou-ee installs, on its own routes only, is the caller layer (`caller`): it refuses nothing,
//! and gives each route the caller Node's middleware would, from the session or API key.
//!
//! [`server::OneUptimeEnterprise`] is the module the server takes
//! (`ou_app::enterprise::EnterpriseModule`), which `oneuptime-ee` hands it.

pub mod admin_health;
pub mod admin_health_clickhouse;
pub mod admin_query_console;
pub mod audit_export;
pub mod backup_api;
pub mod backup_catalog;
pub mod backup_clickhouse;
pub mod backup_destination;
pub mod backup_engine;
pub mod backup_postgres;
pub mod backup_recorder;
pub mod backup_runner;
pub mod backup_scheduler;
pub mod backup_storage;
pub mod backup_store;
pub mod billing;
pub mod billing_hooks;
pub mod caller;
pub mod cloud_marketplace_adapters;
pub mod cloud_marketplace_apis;
pub mod cloud_marketplace_inbound;
pub mod cloud_marketplace_usage;
pub mod custom_channel_rules;
pub mod governance;
pub mod help_and_support;
pub mod instance_health;
pub mod license;
pub mod license_hooks;
pub mod marketplace;
pub mod marketplace_api;
pub mod marketplace_clients;
pub mod pg_billing;
pub mod pg_governance;
pub mod pg_license;
pub mod pg_marketplace;
pub mod pg_scim;
pub mod plan_change_notices;
pub mod postgres_tools;
pub mod restore_drill;
pub mod restore_preview;
pub mod restore_runner;
pub mod scim;
mod scim_people;
mod scim_routes;
pub mod self_hosted_billing;
pub mod server;
pub mod session_length;
pub mod session_length_change;
mod stripe_api;
mod stripe_calls;
pub mod team_compliance;
pub mod vercel_marketplace_api;
pub mod vercel_marketplace_billing;
pub mod vercel_marketplace_monitors;
pub mod vercel_marketplace_provider;
pub mod vercel_marketplace_sign_in;
pub mod watched_table_billing;
pub mod workers;

use async_trait::async_trait;
use axum::Router;
use billing::{build_billing_router, BillingApiState, BillingProvider, BILLING_WORKER_JOBS};
pub use caller::EeAuth;
use chrono::Utc;
use governance::{
    build_admin_health_router, build_governance_api_router, AuditLogRecorder, GovernanceApiState,
    HelpAndSupportSettings,
};
use license::{
    build_license_client_router, build_license_server_router, LicenseApiState, LicenseProvider,
};
use marketplace::{
    build_cloud_marketplace_api_router, build_cloud_marketplace_identity_router,
    CloudMarketplaceState, CLOUD_MARKETPLACE_JOBS, SELF_HOSTED_MARKETPLACE_JOB,
};
use ou_auth::session_length::SessionLengthSource;
use scim::{build_scim_api_router, build_scim_identity_router, ScimApiState};
use session_length::{SessionLengthArea, SessionLengthProvider};
use std::fmt;
use std::sync::Arc;

/// Exact load-bearing 16-area Enterprise assembly order (`ee/Server/Index.ts`).
/// `License` MUST be first; `Billing` and `CloudMarketplace` MUST be last.
pub const ENTERPRISE_AREAS: &[&str] = &[
    "License",
    "Identity",
    "TeamCompliance",
    "AuditLog",
    "LicenseServer",
    "AdminHealth",
    "Workers",
    "WhiteLabel",
    "Marketplace",
    "AuditLogExport",
    "Backup",
    "CustomNotificationChannels",
    "SessionLength",
    "HelpAndSupport",
    "Billing",
    "CloudMarketplace",
];

/// Individual enterprise area lifecycle hook used by `EnterpriseAreaRegistry`.
#[async_trait]
pub trait EnterpriseAreaHook: Send + Sync + fmt::Debug {
    /// Area name matching `ENTERPRISE_AREAS`.
    fn name(&self) -> &'static str;

    /// Initializes the area during startup.
    async fn init(&self) -> Result<(), String> {
        Ok(())
    }

    /// Registers worker jobs for this area, returning registered `(job_name, kind)` descriptors.
    async fn register_worker_jobs(&self) -> Result<Vec<(&'static str, &'static str)>, String> {
        Ok(Vec::new())
    }
}

/// Aggregated result of running fault-isolated startup or worker registration across all areas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultIsolatedReport {
    /// Names of areas executed in exact order.
    pub executed_areas: Vec<&'static str>,
    /// Worker jobs registered across all healthy areas.
    pub registered_jobs: Vec<(&'static str, &'static str)>,
    /// Collected `(area_name, error_message)` failures (never short-circuited).
    pub failures: Vec<(&'static str, String)>,
}

impl FaultIsolatedReport {
    /// Returns `true` iff zero areas failed.
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Fault-isolated runner executing `EnterpriseAreaHook`s in exact order.
#[derive(Debug, Default)]
pub struct EnterpriseAreaRunner {
    hooks: Vec<Arc<dyn EnterpriseAreaHook>>,
}

impl EnterpriseAreaRunner {
    /// Creates a runner with `hooks`.
    pub fn new(hooks: Vec<Arc<dyn EnterpriseAreaHook>>) -> Self {
        Self { hooks }
    }

    /// Calls `init()` on every hook in order; one failure NEVER stops subsequent hooks.
    pub async fn init_all(&self) -> FaultIsolatedReport {
        let mut report = FaultIsolatedReport::default();
        for hook in &self.hooks {
            report.executed_areas.push(hook.name());
            if let Err(err) = hook.init().await {
                report.failures.push((hook.name(), err));
            }
        }
        report
    }

    /// Puts `hook` in place of the area of its name.
    fn replace(&mut self, hook: Arc<dyn EnterpriseAreaHook>) {
        for slot in &mut self.hooks {
            if slot.name() == hook.name() {
                *slot = Arc::clone(&hook);
            }
        }
    }

    /// Calls `register_worker_jobs()` on every hook in order; one failure NEVER stops subsequent hooks.
    pub async fn register_all_worker_jobs(&self) -> FaultIsolatedReport {
        let mut report = FaultIsolatedReport::default();
        for hook in &self.hooks {
            report.executed_areas.push(hook.name());
            match hook.register_worker_jobs().await {
                Ok(jobs) => report.registered_jobs.extend(jobs),
                Err(err) => report.failures.push((hook.name(), err)),
            }
        }
        report
    }
}

/// Neutral product branding DTO returned to core frontend/email hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnterpriseProductBranding {
    /// Custom installation product name (if renamed).
    pub product_name: Option<String>,
    /// Whether a logo is configured.
    pub has_logo: bool,
    /// Whether a dark logo is configured.
    pub has_dark_logo: bool,
    /// Whether a favicon is configured.
    pub has_favicon: bool,
}

/// Unified Enterprise Edition module contract (`EnterpriseServerModule`).
#[async_trait]
pub trait EnterpriseServerModule: Send + Sync + fmt::Debug {
    /// Initializes all 16 Enterprise areas with fault isolation.
    async fn init(&self) -> FaultIsolatedReport;

    /// Returns the shared `LicenseProvider`.
    fn licensing(&self) -> Arc<LicenseProvider>;

    /// Returns the Enterprise `/identity` router (SCIM + Vercel SSO; per-route auth only).
    fn identity_router(&self) -> Router;

    /// Returns the Enterprise `/api` router (License, Billing, Marketplace, SCIM secrets, Governance; per-route auth only).
    fn api_router(&self) -> Router;

    /// Returns the `/admin-health` router (MasterAdmin per route).
    fn admin_health_router(&self) -> Router;

    /// Registers all Enterprise worker jobs with fault isolation.
    async fn register_worker_jobs(&self) -> FaultIsolatedReport;

    /// Returns the audit log recorder hook.
    fn audit_log_recorder(&self) -> Arc<AuditLogRecorder>;

    /// Returns active installation product branding iff custom branding is currently entitled.
    async fn product_branding(&self) -> Option<EnterpriseProductBranding>;

    /// Returns the active Stripe `BillingProvider` when billing mode is enabled.
    fn billing_provider(&self) -> Option<Arc<dyn BillingProvider>>;

    /// Returns configured Help & Support links iff entitled.
    async fn help_and_support_settings(&self) -> HelpAndSupportSettings;

    /// The session lengths core holds sessions to, and tells when they change
    /// (`getUserSessionLengths`, `forgetUserSessionLengths`); `None` without them, as on the
    /// Community Edition.
    fn session_lengths(&self) -> Option<Arc<dyn SessionLengthSource>>;
}

#[derive(Debug)]
struct StaticAreaHook {
    name: &'static str,
    jobs: Vec<(&'static str, &'static str)>,
}

#[async_trait]
impl EnterpriseAreaHook for StaticAreaHook {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn register_worker_jobs(&self) -> Result<Vec<(&'static str, &'static str)>, String> {
        Ok(self.jobs.clone())
    }
}

/// Concrete assembly of all 16 Enterprise areas.
pub struct DefaultEnterpriseServerModule {
    /// Whether SaaS billing mode is enabled.
    pub is_billing_enabled: bool,
    /// License client & server state.
    pub license_api: Arc<LicenseApiState>,
    /// Billing API state (optional when `!is_billing_enabled`).
    pub billing_api: Option<Arc<BillingApiState>>,
    /// Cloud marketplace API + Vercel state.
    pub cloud_marketplace: Option<Arc<CloudMarketplaceState>>,
    /// SCIM 2.0 state.
    pub scim_api: Arc<ScimApiState>,
    /// Governance & AdminHealth state.
    pub governance_api: Arc<GovernanceApiState>,
    /// What the routers tell their callers apart with.
    pub auth: EeAuth,
    /// The session lengths, when the module holds them ([`Self::with_session_lengths`]).
    session_lengths: Option<SessionLengthProvider>,
    /// Fault-isolated 16-area lifecycle runner.
    runner: EnterpriseAreaRunner,
}

impl fmt::Debug for DefaultEnterpriseServerModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DefaultEnterpriseServerModule")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("areas", &ENTERPRISE_AREAS.len())
            .finish()
    }
}

impl DefaultEnterpriseServerModule {
    /// Constructs a `DefaultEnterpriseServerModule` registering all 16 areas in exact order.
    pub fn new(
        is_billing_enabled: bool,
        license_api: Arc<LicenseApiState>,
        billing_api: Option<Arc<BillingApiState>>,
        cloud_marketplace: Option<Arc<CloudMarketplaceState>>,
        scim_api: Arc<ScimApiState>,
        governance_api: Arc<GovernanceApiState>,
        auth: EeAuth,
    ) -> Self {
        let mut hooks: Vec<Arc<dyn EnterpriseAreaHook>> =
            Vec::with_capacity(ENTERPRISE_AREAS.len());
        for &area in ENTERPRISE_AREAS {
            let jobs: Vec<(&'static str, &'static str)> = match area {
                "Marketplace" if !is_billing_enabled => vec![SELF_HOSTED_MARKETPLACE_JOB],
                "AuditLogExport" => vec![("ExportAuditLogs", "cron")],
                "Billing" if is_billing_enabled => BILLING_WORKER_JOBS.to_vec(),
                "CloudMarketplace" if is_billing_enabled => CLOUD_MARKETPLACE_JOBS.to_vec(),
                _ => Vec::new(),
            };
            hooks.push(Arc::new(StaticAreaHook { name: area, jobs }));
        }
        Self {
            is_billing_enabled,
            license_api,
            billing_api,
            cloud_marketplace,
            scim_api,
            governance_api,
            auth,
            session_lengths: None,
            runner: EnterpriseAreaRunner::new(hooks),
        }
    }

    /// The module holding sessions to the lengths `provider` holds: its `SessionLength` area
    /// reads them at boot, and core asks them of it ([`EnterpriseServerModule::session_lengths`]).
    pub fn with_session_lengths(mut self, provider: SessionLengthProvider) -> Self {
        self.runner
            .replace(Arc::new(SessionLengthArea::new(provider.clone())));
        self.session_lengths = Some(provider);
        self
    }
}

#[async_trait]
impl EnterpriseServerModule for DefaultEnterpriseServerModule {
    async fn init(&self) -> FaultIsolatedReport {
        self.runner.init_all().await
    }

    fn licensing(&self) -> Arc<LicenseProvider> {
        Arc::clone(&self.license_api.provider)
    }

    fn identity_router(&self) -> Router {
        let mut router = build_scim_identity_router(Arc::clone(&self.scim_api));
        if let Some(ref cm) = self.cloud_marketplace {
            router = router.merge(build_cloud_marketplace_identity_router(Arc::clone(cm)));
        }
        router
    }

    fn api_router(&self) -> Router {
        let mut router =
            build_license_client_router(Arc::clone(&self.license_api), self.auth.clone())
                .merge(build_license_server_router(
                    Arc::clone(&self.license_api),
                    self.auth.clone(),
                ))
                .merge(build_scim_api_router(
                    Arc::clone(&self.scim_api),
                    self.auth.clone(),
                ))
                .merge(build_governance_api_router(
                    Arc::clone(&self.governance_api),
                    self.auth.clone(),
                ));
        if let Some(ref bill) = self.billing_api {
            router = router.merge(build_billing_router(Arc::clone(bill), self.auth.clone()));
        }
        if let Some(ref cm) = self.cloud_marketplace {
            router = router.merge(build_cloud_marketplace_api_router(
                Arc::clone(cm),
                self.auth.clone(),
            ));
        }
        router
    }

    fn admin_health_router(&self) -> Router {
        build_admin_health_router(Arc::clone(&self.governance_api), self.auth.clone())
    }

    async fn register_worker_jobs(&self) -> FaultIsolatedReport {
        self.runner.register_all_worker_jobs().await
    }

    fn audit_log_recorder(&self) -> Arc<AuditLogRecorder> {
        Arc::clone(&self.governance_api.audit_recorder)
    }

    async fn product_branding(&self) -> Option<EnterpriseProductBranding> {
        if !self
            .license_api
            .provider
            .is_white_label_allowed(self.is_billing_enabled, Utc::now())
            .await
        {
            return None;
        }
        let b = self.governance_api.branding.read();
        Some(EnterpriseProductBranding {
            product_name: b.product_name.clone(),
            has_logo: b.logo_data_url.is_some(),
            has_dark_logo: b.dark_logo_data_url.is_some(),
            has_favicon: b.favicon_data_url.is_some(),
        })
    }

    fn billing_provider(&self) -> Option<Arc<dyn BillingProvider>> {
        if !self.is_billing_enabled {
            return None;
        }
        self.billing_api.as_ref().map(|b| Arc::clone(&b.provider))
    }

    async fn help_and_support_settings(&self) -> HelpAndSupportSettings {
        if !self
            .license_api
            .provider
            .is_feature_active(license::EnterpriseFeature::HelpAndSupport, Utc::now())
            .await
        {
            return HelpAndSupportSettings::default();
        }
        self.governance_api.help_and_support.read().clone()
    }

    fn session_lengths(&self) -> Option<Arc<dyn SessionLengthSource>> {
        self.session_lengths
            .clone()
            .map(|provider| Arc::new(provider) as Arc<dyn SessionLengthSource>)
    }
}
