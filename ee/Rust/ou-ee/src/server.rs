//! The Enterprise Edition's module as the server takes it
//! ([`ou_app::enterprise::EnterpriseModule`]): Node's `ee/Server/Index.ts`,
//! which `packages/App/Utils/EnterpriseLoader.ts` hands the App, backed by
//! PostgreSQL, ClickHouse, Valkey, and Stripe.
//!
//! What it gives the server:
//!
//! - `init`: each of Node's 16 areas ([`ENTERPRISE_AREAS`]) in Node's order,
//!   fault-isolated as Node's `runForEveryArea` is (`License`, `WhiteLabel`,
//!   `SessionLength`, `HelpAndSupport` warm their PostgreSQL caches at boot).
//! - `audit_log_recorder`: [`PgAuditLogRecorder`], writing redacted,
//!   retention-stamped `AuditLogV2` rows into ClickHouse whenever a project
//!   is eligible.
//! - `billing_provider`: Stripe ([`StripeBillingProvider`]) on a server
//!   with billing (`BILLING_ENABLED`, exactly `true`), built once.
//! - `routers`: every Enterprise router in [`ENTERPRISE_ROUTERS`], mounted
//!   against PostgreSQL, ClickHouse, Valkey, and Stripe (`EnterpriseMount::Identity`,
//!   `EnterpriseMount::Api`, `EnterpriseMount::AdminHealth`).
//! - `product_branding` / `product_branding_logo` / `help_and_support_settings`:
//!   served from `GlobalConfig`, gated by license entitlement for white-label.
//! - `session_lengths`: [`SessionLengthProvider`] over [`PgSessionLengthStore`].
//! - `register_model_hooks`: `EnterpriseLicense` lifecycle hooks.
//! - `register_worker_jobs`: all **23** Enterprise worker jobs registered via
//!   [`crate::workers::register_enterprise_worker_jobs`].

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::Utc;
use ou_app::datastores::Datastores;
use ou_app::enterprise::{
    EnterpriseContext, EnterpriseError, EnterpriseModule, EnterpriseMount, EnterpriseRouter,
};
use ou_app::licensing::EnterpriseLicensing;
use ou_auth::request_origin::RequestOriginReader;
use ou_auth::session_length::SessionLengthSource;
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings};
use ou_billing::BillingProvider;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::{EnvSource, FreePlanLimits};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{AuditEmitter, HookRegistryError, PgHookRegistry, PgService};
use ou_domain_core::billing_projects::ProjectBillingHooks as CoreProjectBillingHooks;
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_frontend_host::spa::ProductBranding;
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_security::CaptchaVerifier;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use parking_lot::RwLock;
use serde_json::Value;

use crate::backup_api::build_pg_backup_router;
use crate::billing::StripeBillingProvider;
use crate::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    MarketplacePlanChanges, PlanChangeNoticeSettings, VercelHookAccess,
};
use crate::caller::EeAuth;
use crate::cloud_marketplace_adapters::{CloudMarketplaceAdapters, CloudMarketplaceSettings};
use crate::license::{
    EnterpriseFeature, LicenseInputsLoader, LicenseProvider, LicenseServerRateLimiter,
    TrustedLicenseKeyRing,
};
use crate::license_hooks::{
    register_model_hooks_with_marketing, LicenseMarketingSinkCell, PgMarketingEventSink,
};
use crate::marketplace_api::{marketplace_http_client, MARKETPLACE_HTTP_TIMEOUT};
use crate::pg_billing::{
    billing_settings_from_env, build_pg_billing_router, subscription_plans_from_env, BillingMailer,
    EnterpriseBillingProvider, MarketingEventSink, NotificationBillingMailer, PgBillingApiState,
    PgBillingStore, SaasBillingMarketingSink,
};
use crate::pg_governance::{
    build_pg_admin_health_router, build_pg_audit_export_router, build_pg_custom_channel_router,
    build_pg_help_and_support_router, build_pg_session_length_router,
    build_pg_team_compliance_router, build_pg_white_label_router, register_governance_model_hooks,
    PgAuditLogRecorder, PgAuditRecorderCell, PgGovernanceApiState, PgGovernanceStore,
};
use crate::pg_license::{
    build_pg_license_client_router, build_pg_license_server_router, parse_ed25519_signing_key_pem,
    PgEnterpriseLicensing, PgLicenseApiState, PgLicenseStore,
};
use crate::pg_marketplace::{
    build_pg_cloud_marketplace_api_router, NewProjects, PgCloudMarketplaceState, PgMarketplaceStore,
};
use crate::pg_scim::{
    build_pg_scim_api_router, build_pg_scim_identity_router, register_scim_model_hooks,
    PgScimApiState, PgScimStore,
};
use crate::plan_change_notices::{RememberedPlans, SubscriptionNotices};
use crate::session_length::{PgSessionLengthStore, SessionLengthArea, SessionLengthProvider};
use crate::session_length_change::register_session_length_hooks;
use crate::vercel_marketplace_api::VercelMarketplaceApi;
use crate::vercel_marketplace_provider::{build_vercel_marketplace_router, VercelProvider};
use crate::vercel_marketplace_sign_in::build_vercel_sign_in_router;
use crate::watched_table_billing::register_watched_table_count;
use crate::workers::{register_enterprise_worker_jobs, EnterpriseJobContext};
use crate::{EnterpriseAreaHook, EnterpriseAreaRunner, FaultIsolatedReport, ENTERPRISE_AREAS};

/// The module's name (Node's `ENTERPRISE_SERVER_MODULE_NAME`).
pub const ENTERPRISE_SERVER_MODULE_NAME: &str = "oneuptime-enterprise";

/// The marker a binary carries when the module is in it, as each Enterprise
/// UI plugin's bundle carries `ONEUPTIME_EE_DASHBOARD_PLUGIN_v1`: the image
/// checks (`Scripts/GHA/check_app_image_edition.sh`) look for it in the
/// binary of each edition's image.
pub const SERVER_MODULE_SENTINEL: &str = "ONEUPTIME_EE_SERVER_MODULE_v1";

/// Whether the server runs with billing: `BILLING_ENABLED`, exactly `true`
/// (Node's `IsBillingEnabled`, `parseBooleanEnvVar` with `isExact`).
pub fn is_billing_enabled(env: &EnvSource) -> bool {
    env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new())
}

/// Identifies each mounted Enterprise router in [`ENTERPRISE_ROUTERS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterpriseRouterKind {
    /// SCIM 2.0 Identity router (`/scim/v2/...`, `/status-page-scim/v2/...`, `/scim/oauth/token`).
    ScimIdentity,
    /// SCIM OAuth client secret management API router.
    ScimApi,
    /// Self-hosted License client router (`/global-config/license*`).
    LicenseClient,
    /// Team compliance status router (`/team/compliance-status/:teamId`).
    TeamCompliance,
    /// Cloud License Server & portal router (`/enterprise-license/*`).
    LicenseServer,
    /// Live AdminHealth cluster & query console router.
    AdminHealth,
    /// WhiteLabel branding settings & image router.
    WhiteLabel,
    /// AuditLogExport configuration & run router.
    AuditLogExport,
    /// Enterprise backup settings & run router.
    Backup,
    /// Custom notification channel dispatch router.
    CustomNotificationChannels,
    /// Session length preview router.
    SessionLength,
    /// Help and support settings & links router.
    HelpAndSupport,
    /// Cloud billing webhook, PAYG status, and balance router (`/billing/*`).
    Billing,
    /// Cloud marketplace & Vercel provider API router (`/marketplace/*`).
    CloudMarketplaceApi,
    /// Vercel SSO identity router (`/vercel/sso`).
    CloudMarketplaceIdentity,
}

/// A router of Node's Enterprise module and where Node mounts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnterpriseRouterSpec {
    /// Node's area.
    pub area: &'static str,
    /// Router builder discriminator.
    pub kind: EnterpriseRouterKind,
    /// Where Node mounts it.
    pub mount: EnterpriseMount,
    /// The router and its paths, as the server's report names it.
    pub name: &'static str,
    /// Whether Node mounts it only on a server with billing.
    pub billing_only: bool,
}

/// Node's Enterprise routers, in Node's order (`ENTERPRISE_AREAS`, which is
/// also its mount order). Every router is backed by PostgreSQL/ClickHouse/Valkey.
pub const ENTERPRISE_ROUTERS: &[EnterpriseRouterSpec] = &[
    EnterpriseRouterSpec {
        area: "Identity",
        kind: EnterpriseRouterKind::ScimIdentity,
        mount: EnterpriseMount::Identity,
        name: "ou-ee SCIM 2.0 (Node's Identity area: /scim/v2/:projectScimId/..., /status-page-scim/v2/:statusPageScimId/..., /scim/oauth/token)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "Identity",
        kind: EnterpriseRouterKind::ScimApi,
        mount: EnterpriseMount::Api,
        name: "ou-ee SCIM OAuth client secrets (Node's Identity area: /api/project-scim/..., /api/status-page-scim/...)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "License",
        kind: EnterpriseRouterKind::LicenseClient,
        mount: EnterpriseMount::Api,
        name: "ou-ee license client (Node's License area: /api/global-config/license, /api/global-config/license/refresh)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "TeamCompliance",
        kind: EnterpriseRouterKind::TeamCompliance,
        mount: EnterpriseMount::Api,
        name: "ou-ee team compliance (Node's TeamCompliance area: /api/team/compliance-status/:teamId)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "LicenseServer",
        kind: EnterpriseRouterKind::LicenseServer,
        mount: EnterpriseMount::Api,
        name: "ou-ee license server (Node's LicenseServer area: /api/enterprise-license/..., its instances' and activities' CRUD, /api/enterprise-license-page/...)",
        billing_only: true,
    },
    EnterpriseRouterSpec {
        area: "AdminHealth",
        kind: EnterpriseRouterKind::AdminHealth,
        mount: EnterpriseMount::AdminHealth,
        name: "ou-ee admin health (Node's AdminHealth area: /api/admin/health/overview, /queues, /redis, PostgreSQL's and ClickHouse's, the query console)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "WhiteLabel",
        kind: EnterpriseRouterKind::WhiteLabel,
        mount: EnterpriseMount::Api,
        name: "ou-ee white label (Node's WhiteLabel area: /api/branding/settings and the branding images)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "AuditLogExport",
        kind: EnterpriseRouterKind::AuditLogExport,
        mount: EnterpriseMount::Api,
        name: "ou-ee audit log export (Node's AuditLogExport area: /api/audit-log-export/...)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "Backup",
        kind: EnterpriseRouterKind::Backup,
        mount: EnterpriseMount::Api,
        name: "ou-ee backups (Node's Backup area: /api/backup/...)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "CustomNotificationChannels",
        kind: EnterpriseRouterKind::CustomNotificationChannels,
        mount: EnterpriseMount::Api,
        name: "ou-ee custom notification channels (Node's CustomNotificationChannels area: /api/notification/custom-channel/send)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "SessionLength",
        kind: EnterpriseRouterKind::SessionLength,
        mount: EnterpriseMount::Api,
        name: "ou-ee session lengths (Node's SessionLength area: /api/session-length/preview)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "HelpAndSupport",
        kind: EnterpriseRouterKind::HelpAndSupport,
        mount: EnterpriseMount::Api,
        name: "ou-ee help and support (Node's HelpAndSupport area: /api/global-config/help-and-support, /api/global-config/help-and-support/links)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "Billing",
        kind: EnterpriseRouterKind::Billing,
        mount: EnterpriseMount::Api,
        name: "ou-ee billing (Node's Billing area: /api/billing/webhook, /api/billing/pay-as-you-go-status, /api/billing/customer-balance, /api/billing-payment-methods/setup, /api/billing-payment-methods/set-default, /api/billing-invoices/pay; and /api/billing/pay-by-card)",
        billing_only: false,
    },
    EnterpriseRouterSpec {
        area: "CloudMarketplace",
        kind: EnterpriseRouterKind::CloudMarketplaceApi,
        mount: EnterpriseMount::Api,
        name: "ou-ee cloud marketplaces (Node's CloudMarketplace area: /api/marketplace/aws, azure, google-cloud, purchase and vercel)",
        billing_only: true,
    },
    EnterpriseRouterSpec {
        area: "CloudMarketplace",
        kind: EnterpriseRouterKind::CloudMarketplaceIdentity,
        mount: EnterpriseMount::Identity,
        name: "ou-ee sign-in from Vercel (Node's CloudMarketplace area: /vercel/sso)",
        billing_only: true,
    },
];

/// An area of Node's Enterprise module that has no asynchronous boot warmup.
#[derive(Debug, Clone, Copy)]
struct Area(&'static str);

impl EnterpriseAreaHook for Area {
    fn name(&self) -> &'static str {
        self.0
    }
}

#[derive(Debug)]
struct LicenseInitArea {
    provider: Arc<LicenseProvider>,
}

#[async_trait]
impl EnterpriseAreaHook for LicenseInitArea {
    fn name(&self) -> &'static str {
        "License"
    }

    async fn init(&self) -> Result<(), String> {
        self.provider.invalidate();
        let _ = self.provider.get_snapshot(Utc::now()).await;
        Ok(())
    }
}

#[derive(Debug)]
struct WhiteLabelInitArea {
    store: Arc<PgGovernanceStore>,
}

#[async_trait]
impl EnterpriseAreaHook for WhiteLabelInitArea {
    fn name(&self) -> &'static str {
        "WhiteLabel"
    }

    async fn init(&self) -> Result<(), String> {
        let _ = self.store.load_branding().await;
        Ok(())
    }
}

#[derive(Debug)]
struct HelpAndSupportInitArea {
    store: Arc<PgGovernanceStore>,
    env: EnvSource,
}

#[async_trait]
impl EnterpriseAreaHook for HelpAndSupportInitArea {
    fn name(&self) -> &'static str {
        "HelpAndSupport"
    }

    async fn init(&self) -> Result<(), String> {
        self.store.seed_help_and_support_from_env(&self.env).await;
        let _ = self.store.load_help_and_support().await;
        Ok(())
    }
}

/// What Node's `runForEveryArea` makes of `report` for the hook `hook`
/// (`init`): nothing when every area ran, or one error naming each area that
/// failed, and why.
pub fn init_outcome(hook: &str, report: &FaultIsolatedReport) -> Result<(), EnterpriseError> {
    if report.is_ok() {
        return Ok(());
    }
    let failures: Vec<String> = report
        .failures
        .iter()
        .map(|(area, error)| format!("{area}: {error}"))
        .collect();
    Err(EnterpriseError(format!(
        "Enterprise {hook} failed in {} area(s): {}",
        failures.len(),
        failures.join("; ")
    )))
}

/// The OneUptime Enterprise Edition's module, which `oneuptime-enterprise`
/// hands the server.
#[derive(Default)]
pub struct OneUptimeEnterprise {
    /// The one Stripe billing provider of this process, once asked for.
    stripe: OnceLock<Option<Arc<dyn BillingProvider>>>,
    /// The one session length provider of this process, once asked for.
    session_lengths: OnceLock<Arc<SessionLengthProvider>>,
    /// Shared PostgreSQL license store & provider (configured when `init`/routes run).
    license: OnceLock<(Arc<PgLicenseStore>, Arc<LicenseProvider>)>,
    /// Shared `EnterpriseLicensing` / `SeatLimitChecker` adapter.
    licensing_adapter: OnceLock<Arc<PgEnterpriseLicensing>>,
    /// Shared PostgreSQL/ClickHouse governance store.
    governance_store: OnceLock<Arc<PgGovernanceStore>>,
    /// Shared ClickHouse + PG audit log recorder.
    audit_recorder: OnceLock<Arc<PgAuditLogRecorder>>,
    /// Shared audit recorder cell for `Project` update/delete cache-invalidation hooks.
    audit_recorder_cell: Arc<PgAuditRecorderCell>,
    /// Runtime cell shared with registered billing `ModelHooks`.
    billing_hook_runtime: Arc<BillingHookRuntimeCell>,
    /// The plans this server remembers, for whoever changes one.
    remembered_plans: RememberedPlans,
    /// Marketing conversion sink cell shared with `EnterpriseLicense` `ModelHooks` (`#14478`).
    license_marketing: Arc<LicenseMarketingSinkCell>,
    /// Active `ENCRYPTION_SECRET` cell shared with registered SCIM bearer-token `ModelHooks`.
    scim_encryption_secret: Arc<RwLock<String>>,
    /// Optional custom trusted Ed25519 license key ring (defaults to production ring).
    custom_key_ring: Option<TrustedLicenseKeyRing>,
    /// Where Vercel's keys and its API are, when not at Vercel (tests).
    vercel_at: Option<(String, String)>,
    /// Whether this server runs with billing (`BILLING_ENABLED=true`).
    billing_enabled: AtomicBool,
}

impl fmt::Debug for OneUptimeEnterprise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneUptimeEnterprise")
            .field("marker", &SERVER_MODULE_SENTINEL)
            .field("stripe", &self.stripe)
            .field("session_lengths", &self.session_lengths)
            .field("has_license", &self.license.get().is_some())
            .field(
                "has_governance_store",
                &self.governance_store.get().is_some(),
            )
            .field("has_audit_recorder", &self.audit_recorder.get().is_some())
            .finish()
    }
}

impl OneUptimeEnterprise {
    /// Creates an `OneUptimeEnterprise` module trusting `key_ring` for offline
    /// Ed25519 license tokens (used by integration tests with ephemeral signing keys).
    pub fn with_license_key_ring(key_ring: TrustedLicenseKeyRing) -> Self {
        Self {
            custom_key_ring: Some(key_ring),
            ..Self::default()
        }
    }

    /// Creates an `OneUptimeEnterprise` module that reads Vercel's keys from `jwks_url` and calls
    /// its API at `api_url` (used by integration tests with stand-ins for both).
    pub fn with_vercel_at(jwks_url: &str, api_url: &str) -> Self {
        Self {
            vercel_at: Some((jwks_url.to_string(), api_url.to_string())),
            ..Self::default()
        }
    }

    fn session_length_provider_for(&self, datastores: &Datastores) -> &Arc<SessionLengthProvider> {
        self.session_lengths.get_or_init(|| {
            let store = PgSessionLengthStore::new(datastores.postgres.clone());
            Arc::new(SessionLengthProvider::new(Arc::new(store)))
        })
    }

    fn license_parts_for(
        &self,
        datastores: &Datastores,
        env: Option<&EnvSource>,
    ) -> &(Arc<PgLicenseStore>, Arc<LicenseProvider>) {
        let parts = self.license.get_or_init(|| {
            let store = Arc::new(PgLicenseStore::new(datastores.postgres.clone()));
            let key_ring = self
                .custom_key_ring
                .clone()
                .unwrap_or_else(|| TrustedLicenseKeyRing::production().unwrap_or_default());
            let loader: Arc<dyn LicenseInputsLoader> = store.clone();
            let provider = Arc::new(
                LicenseProvider::new(loader, key_ring)
                    .with_billing_enabled(self.billing_enabled.load(Ordering::Relaxed)),
            );
            (store, provider)
        });
        if let Some(env) = env {
            parts.0.configure_from_env(env);
            parts.1.set_billing_enabled(is_billing_enabled(env));
        }
        parts
    }

    fn governance_store_for(&self, datastores: &Datastores) -> &Arc<PgGovernanceStore> {
        self.governance_store.get_or_init(|| {
            let cache = Some(datastores.server_cache());
            Arc::new(PgGovernanceStore::new(
                datastores.postgres.clone(),
                datastores.clickhouse.clone(),
                cache,
            ))
        })
    }

    fn configure_governance_store(
        &self,
        governance: &PgGovernanceStore,
        license: &Arc<LicenseProvider>,
        env: &EnvSource,
    ) {
        let billing = is_billing_enabled(env);
        governance.set_license_provider(Arc::clone(license));
        governance.set_backup_env(env.clone());
        governance.set_webhook_ssrf_policy(PgGovernanceStore::audit_export_ssrf_policy_from_env(
            env, billing,
        ));
    }

    fn audit_recorder_for(
        &self,
        datastores: &Datastores,
        env: Option<&EnvSource>,
    ) -> &Arc<PgAuditLogRecorder> {
        let (_, license) = self.license_parts_for(datastores, env);
        let billing = env
            .map(is_billing_enabled)
            .unwrap_or_else(|| self.billing_enabled.load(Ordering::Relaxed));
        let recorder = self.audit_recorder.get_or_init(|| {
            let rec = Arc::new(PgAuditLogRecorder::new(
                datastores.postgres.clone(),
                datastores.clickhouse.clone(),
                Arc::clone(license),
                billing,
            ));
            self.audit_recorder_cell.set(Arc::clone(&rec));
            rec
        });
        if env.is_some() {
            recorder.set_billing_enabled(billing);
        }
        recorder
    }

    fn stripe_for(
        &self,
        env: &EnvSource,
        datastores: &Datastores,
        pg_service: Arc<PgService>,
        enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    ) -> Option<Arc<dyn BillingProvider>> {
        if !is_billing_enabled(env) {
            return None;
        }
        self.stripe
            .get_or_init(|| {
                let raw = stripe_client(env)?;
                let cache = datastores.cache_backend();
                let public_url = public_url_from_env(env);
                let mailer: Arc<dyn BillingMailer> =
                    Arc::new(NotificationBillingMailer::from_service(
                        pg_service,
                        env,
                        Some(Arc::clone(&cache)),
                        &public_url,
                        enterprise_features,
                    ));
                let enterprise = EnterpriseBillingProvider::new(
                    raw,
                    datastores.postgres.clone(),
                    Some(mailer),
                    public_url,
                );
                Some(Arc::new(enterprise.with_cache(cache)) as Arc<dyn BillingProvider>)
            })
            .clone()
    }

    fn update_scim_encryption_secret(&self, env: &EnvSource) -> (String, Option<String>) {
        let current = env
            .encryption_secret()
            .unwrap_or_else(|| "secret".to_string());
        *self.scim_encryption_secret.write() = current.clone();
        let previous = env.previous_encryption_secret();
        (current, previous)
    }

    /// What answers Vercel and the people it sends here: the server's records, with every table's
    /// hooks, make a resource's status page, and add and take out a project's members, as the
    /// Dashboard does.
    fn vercel_provider(&self, context: &EnterpriseContext<'_>) -> VercelProvider {
        let datastores = context.datastores;
        let plan_changes = MarketplacePlanChanges::new(Arc::clone(&self.billing_hook_runtime));
        let provider = VercelProvider::from_env(
            datastores.postgres.clone(),
            context.env,
            Arc::new(Semaphore::from_backend(datastores.cache.as_deref())),
            datastores.cache_backend(),
        )
        .telling(self.subscription_notices(context.env, datastores))
        .telling_plan_changes(Arc::new(plan_changes), context.database.saas_analytics())
        .with_records(new_projects(context));
        match &self.vercel_at {
            Some((jwks_url, api_url)) => provider.with_vercel_at(jwks_url, api_url),
            None => provider,
        }
    }

    /// Who hears here that a project's subscription changed.
    fn subscription_notices(
        &self,
        env: &EnvSource,
        datastores: &Datastores,
    ) -> SubscriptionNotices {
        SubscriptionNotices {
            plans: self.remembered_plans.clone(),
            ..SubscriptionNotices::from_env(env, Some(datastores.cache_backend()))
        }
    }

    fn update_billing_hook_runtime(
        &self,
        env: &EnvSource,
        datastores: &Datastores,
        pg_service: Arc<PgService>,
        enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    ) {
        let billing = is_billing_enabled(env);
        let cache = Some(datastores.cache_backend());
        let semaphore = Arc::new(Semaphore::from_backend(datastores.cache.as_deref()));
        let provider = self.stripe_for(
            env,
            datastores,
            Arc::clone(&pg_service),
            enterprise_features.clone(),
        );
        self.billing_hook_runtime.set(BillingHookRuntime {
            is_billing_enabled: billing,
            pool: Some(datastores.postgres.clone()),
            provider,
            cache,
            semaphore,
            plans: subscription_plans_from_env(env),
            billing_settings: billing_settings_from_env(env),
            marketplace_adapters: Arc::new(CloudMarketplaceAdapters::from_settings(
                &CloudMarketplaceSettings::from_env(env),
            )),
            notices: self.subscription_notices(env, datastores),
            // A Vercel resource whose project is deleted is deleted on Vercel with its
            // installation's token, as Node did whenever billing is on.
            vercel: Some(Arc::new(VercelHookAccess {
                api: VercelMarketplaceApi::new(marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT)),
                encryption_secret: env.encryption_secret_or_default(),
                previous_encryption_secret: env.previous_encryption_secret(),
            })),
        });
        // The app's model hooks say what is wrong with these settings.
        self.billing_hook_runtime
            .set_free_plan_limits(FreePlanLimits::from_env(env, &mut Vec::new()));
        // A plan change's owners are emailed.
        let public_url = public_url_from_env(env);
        self.billing_hook_runtime
            .set_plan_change_notices(PlanChangeNoticeSettings {
                mailer: Some(Arc::new(NotificationBillingMailer::from_service(
                    pg_service,
                    env,
                    Some(datastores.cache_backend()),
                    &public_url,
                    enterprise_features,
                ))),
                dashboard_url: format!("{public_url}/dashboard"),
            });
    }
}

#[async_trait]
impl EnterpriseModule for OneUptimeEnterprise {
    fn name(&self) -> &str {
        ENTERPRISE_SERVER_MODULE_NAME
    }

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn register_model_hooks(&self, registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
        register_model_hooks_with_marketing(registry, Arc::clone(&self.license_marketing))?;
        register_billing_model_hooks(registry, Arc::clone(&self.billing_hook_runtime))?;
        register_governance_model_hooks(registry, Arc::clone(&self.audit_recorder_cell))?;
        register_session_length_hooks(registry)?;
        register_scim_model_hooks(registry, Arc::clone(&self.scim_encryption_secret))
    }

    fn audit_log_recorder(&self, datastores: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        let recorder = self.audit_recorder_for(datastores, None);
        Some(Arc::clone(recorder) as Arc<dyn AuditEmitter>)
    }

    async fn init(&self, context: &EnterpriseContext<'_>) -> Result<(), EnterpriseError> {
        let billing = is_billing_enabled(context.env);
        self.billing_enabled.store(billing, Ordering::Relaxed);
        self.license_marketing
            .set(Arc::new(PgMarketingEventSink::new(
                context.datastores.postgres.clone(),
            )));
        self.update_billing_hook_runtime(
            context.env,
            context.datastores,
            context.database.service(),
            Some(context.database.enterprise_features()),
        );
        let _ = self.update_scim_encryption_secret(context.env);
        let (_, license) = self.license_parts_for(context.datastores, Some(context.env));
        let _ = self.audit_recorder_for(context.datastores, Some(context.env));
        let governance = self.governance_store_for(context.datastores);
        self.configure_governance_store(governance, license, context.env);

        let areas = ENTERPRISE_AREAS
            .iter()
            .map(|&area| Arc::new(Area(area)) as Arc<dyn EnterpriseAreaHook>)
            .collect();
        let mut runner = EnterpriseAreaRunner::new(areas);
        runner.replace(Arc::new(LicenseInitArea {
            provider: Arc::clone(license),
        }));
        runner.replace(Arc::new(WhiteLabelInitArea {
            store: Arc::clone(governance),
        }));
        let lengths =
            SessionLengthProvider::clone(self.session_length_provider_for(context.datastores));
        runner.replace(Arc::new(SessionLengthArea::new(lengths)));
        runner.replace(Arc::new(HelpAndSupportInitArea {
            store: Arc::clone(governance),
            env: context.env.clone(),
        }));
        init_outcome("init", &runner.init_all().await)
    }

    fn routers(&self, context: &EnterpriseContext<'_>) -> Vec<EnterpriseRouter> {
        let billing = is_billing_enabled(context.env);
        self.billing_enabled.store(billing, Ordering::Relaxed);
        self.license_marketing
            .set(Arc::new(PgMarketingEventSink::new(
                context.datastores.postgres.clone(),
            )));
        self.update_billing_hook_runtime(
            context.env,
            context.datastores,
            context.database.service(),
            Some(context.database.enterprise_features()),
        );
        let auth = resolve_auth(context);
        self.remembered_plans.kept_by(Arc::clone(&auth));
        let auth = EeAuth::new(auth);
        let (license_store, license_provider) =
            self.license_parts_for(context.datastores, Some(context.env));
        let governance_store = self.governance_store_for(context.datastores);
        self.configure_governance_store(governance_store, license_provider, context.env);

        let public_url = public_url_from_env(context.env);
        let shared_cache = Some(context.datastores.cache_backend());
        let shared_mailer: Arc<dyn BillingMailer> =
            Arc::new(NotificationBillingMailer::from_service(
                context.database.service(),
                context.env,
                shared_cache,
                &public_url,
                Some(context.database.enterprise_features()),
            ));
        license_store.set_mailer(Some(Arc::clone(&shared_mailer)), &public_url);
        governance_store.set_mailer(Some(shared_mailer));

        let (scim_secret, scim_prev_secret) = self.update_scim_encryption_secret(context.env);
        let scim_state = Arc::new(PgScimApiState {
            license: Arc::clone(license_provider),
            token_signing_key: context.signing_key.clone(),
            public_url,
            store: Arc::new(
                PgScimStore::new(
                    context.datastores.postgres.clone(),
                    context.database.service(),
                    billing,
                )
                .with_encryption_secrets(scim_secret, scim_prev_secret),
            ),
        });

        let counted_in = context.datastores.app_cache();
        let rate_limiter = Arc::new(LicenseServerRateLimiter::from_env(counted_in, context.env));
        let license_signing_key = parse_license_signing_key_logged(context.env, billing);
        let license_state = Arc::new(PgLicenseApiState {
            is_billing_enabled: billing,
            store: Arc::clone(license_store),
            provider: Arc::clone(license_provider),
            signing_key: license_signing_key,
            rate_limiter,
            captcha: CaptchaVerifier::from_env(context.env),
            request_origins: RequestOriginReader::from_env(context.env),
        });

        let gov_state = Arc::new(PgGovernanceApiState {
            is_billing_enabled: billing,
            license: Arc::clone(license_provider),
            internal_service_secret: context
                .env
                .get_non_empty("ONEUPTIME_SECRET")
                .unwrap_or_default(),
            store: Arc::clone(governance_store),
        });

        let notices = self.subscription_notices(context.env, context.datastores);
        let mut marketplace = PgCloudMarketplaceState::from_env(
            PgMarketplaceStore::new(context.datastores.postgres.clone()).telling(notices.clone()),
            context.env,
        );
        // A purchase is completed one at a time across the server's pods.
        marketplace.semaphore =
            Arc::new(Semaphore::from_backend(context.datastores.cache.as_deref()));
        marketplace.cache = Some(context.datastores.cache_backend());
        marketplace.new_projects = new_projects(context);
        let marketplace_state = Arc::new(marketplace);

        let mut out = Vec::new();
        for spec in ENTERPRISE_ROUTERS
            .iter()
            .filter(|spec| billing || !spec.billing_only)
        {
            let router = match spec.kind {
                EnterpriseRouterKind::ScimIdentity => {
                    build_pg_scim_identity_router(Arc::clone(&scim_state))
                }
                EnterpriseRouterKind::ScimApi => {
                    build_pg_scim_api_router(Arc::clone(&scim_state), auth.clone())
                }
                EnterpriseRouterKind::LicenseClient => {
                    build_pg_license_client_router(Arc::clone(&license_state), auth.clone())
                }
                EnterpriseRouterKind::TeamCompliance => {
                    build_pg_team_compliance_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::LicenseServer => {
                    build_pg_license_server_router(Arc::clone(&license_state), auth.clone())
                }
                EnterpriseRouterKind::AdminHealth => {
                    build_pg_admin_health_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::WhiteLabel => {
                    build_pg_white_label_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::AuditLogExport => {
                    build_pg_audit_export_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::Backup => {
                    build_pg_backup_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::CustomNotificationChannels => {
                    build_pg_custom_channel_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::SessionLength => {
                    build_pg_session_length_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::HelpAndSupport => {
                    build_pg_help_and_support_router(Arc::clone(&gov_state), auth.clone())
                }
                EnterpriseRouterKind::Billing => {
                    let cache = Some(context.datastores.cache_backend());
                    let semaphore =
                        Arc::new(Semaphore::from_backend(context.datastores.cache.as_deref()));
                    let dashboard_url = public_url_from_env(context.env);
                    let mailer: Arc<dyn BillingMailer> =
                        Arc::new(NotificationBillingMailer::from_service(
                            context.database.service(),
                            context.env,
                            cache.clone(),
                            &dashboard_url,
                            Some(context.database.enterprise_features()),
                        ));
                    let stripe = self.stripe_for(
                        context.env,
                        context.datastores,
                        context.database.service(),
                        Some(context.database.enterprise_features()),
                    );
                    let plans = subscription_plans_from_env(context.env);
                    let marketing_sink: Arc<dyn MarketingEventSink> =
                        Arc::new(SaasBillingMarketingSink::new(
                            context.datastores.postgres.clone(),
                            plans.clone(),
                            stripe_client(context.env),
                            Arc::new(SaasAnalytics::from_env(context.env, true)),
                        ));
                    let billing_state = Arc::new(
                        PgBillingApiState::new(
                            billing,
                            context
                                .env
                                .get_non_empty("BILLING_WEBHOOK_SECRET")
                                .unwrap_or_default(),
                            stripe,
                            Arc::new(
                                PgBillingStore::new(context.datastores.postgres.clone())
                                    .telling(notices.clone()),
                            ),
                        )
                        .with_pg_service(context.database.service())
                        .with_cache(cache)
                        .with_semaphore(semaphore)
                        .with_plans(plans)
                        .with_billing_settings(billing_settings_from_env(context.env))
                        .with_mailer(Some(mailer))
                        .with_marketing_events(marketing_sink)
                        .with_dashboard_url(dashboard_url)
                        .with_token_signing_key(context.signing_key.clone()),
                    );
                    build_pg_billing_router(billing_state, auth.clone())
                }
                EnterpriseRouterKind::CloudMarketplaceApi => build_pg_cloud_marketplace_api_router(
                    Arc::clone(&marketplace_state),
                    auth.clone(),
                )
                .merge(build_vercel_marketplace_router(Arc::new(
                    self.vercel_provider(context),
                ))),
                // Sign-in from Vercel finds or makes the account and the session as the
                // identity routes do.
                EnterpriseRouterKind::CloudMarketplaceIdentity => build_vercel_sign_in_router(
                    Arc::new(self.vercel_provider(context)),
                    context.identity.cloned(),
                ),
            };
            out.push(EnterpriseRouter::mounted(spec.mount, spec.name, router));
        }
        out
    }

    async fn product_branding(&self) -> Option<ProductBranding> {
        let store = self.governance_store.get()?;
        let (_, license) = self.license.get()?;
        let is_allowed = license
            .is_white_label_allowed(license.is_billing_enabled(), Utc::now())
            .await;
        is_allowed.then(|| {
            store
                .held_branding()
                .map(|branding| branding.product_branding())
                .unwrap_or_default()
        })
    }

    fn held_product_branding(&self) -> Option<ProductBranding> {
        let store = self
            .governance_store
            .get()
            .filter(|_| self.is_white_label_allowed())?;
        Some(store.held_branding()?.product_branding())
    }

    fn product_branding_logo(&self) -> Option<Vec<u8>> {
        let store = self
            .governance_store
            .get()
            .filter(|_| self.is_white_label_allowed())?;
        let branding = store.held_branding()?;
        branding.logo.as_ref().map(|logo| logo.bytes.clone())
    }

    fn is_white_label_allowed(&self) -> bool {
        self.license.get().is_some_and(|(_, license)| {
            license.is_white_label_allowed_cached(license.is_billing_enabled(), Utc::now())
        })
    }

    fn billing_provider(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn BillingProvider>> {
        self.update_billing_hook_runtime(
            context.env,
            context.datastores,
            context.database.service(),
            Some(context.database.enterprise_features()),
        );
        self.stripe_for(
            context.env,
            context.datastores,
            context.database.service(),
            Some(context.database.enterprise_features()),
        )
    }

    fn project_billing_hooks(&self) -> Option<Arc<dyn CoreProjectBillingHooks>> {
        Some(Arc::new(MarketplacePlanChanges::new(Arc::clone(
            &self.billing_hook_runtime,
        ))))
    }

    async fn help_and_support_settings(&self) -> Result<Option<Value>, EnterpriseError> {
        let (Some(store), Some((_, license))) = (self.governance_store.get(), self.license.get())
        else {
            return Ok(None);
        };
        if !license
            .is_feature_active(EnterpriseFeature::HelpAndSupport, Utc::now())
            .await
        {
            return Ok(None);
        }
        Ok(store.load_help_and_support().await)
    }

    fn forget_help_and_support_settings(&self) {
        if let Some(store) = self.governance_store.get() {
            store.forget_help_and_support();
        }
    }

    fn session_lengths(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn SessionLengthSource>> {
        let lengths: Arc<dyn SessionLengthSource> =
            self.session_length_provider_for(context.datastores).clone();
        Some(lengths)
    }

    fn licensing(&self, context: &EnterpriseContext<'_>) -> Option<Arc<dyn EnterpriseLicensing>> {
        let (store, provider) = self.license_parts_for(context.datastores, Some(context.env));
        let adapter = self.licensing_adapter.get_or_init(|| {
            Arc::new(PgEnterpriseLicensing::new(
                Arc::clone(store),
                Arc::clone(provider),
            ))
        });
        Some(Arc::clone(adapter) as Arc<dyn EnterpriseLicensing>)
    }

    fn register_worker_jobs(
        &self,
        executors: &mut DomainExecutorRegistry,
        deps: &ExecutorDeps,
        env: &EnvSource,
        datastores: &Datastores,
    ) {
        let billing = is_billing_enabled(env);
        self.billing_enabled.store(billing, Ordering::Relaxed);
        let enterprise_features = Some(Arc::clone(&deps.enterprise_features));
        self.update_billing_hook_runtime(
            env,
            datastores,
            Arc::clone(&deps.service),
            enterprise_features.clone(),
        );
        let (_, license) = self.license_parts_for(datastores, Some(env));
        let session_lengths = self.session_length_provider_for(datastores);
        let audit_recorder = self.audit_recorder_for(datastores, Some(env));
        let governance_store = self.governance_store_for(datastores);
        self.configure_governance_store(governance_store, license, env);
        let billing_provider = self.stripe_for(
            env,
            datastores,
            Arc::clone(&deps.service),
            enterprise_features.clone(),
        );
        let tables_provider = billing_provider.clone();
        let cache = Some(datastores.cache_backend());
        let tables_cache = cache.clone();
        let lock = Some(datastores.distributed_lock());
        let semaphore = Arc::new(Semaphore::from_backend(datastores.cache.as_deref()));
        let dashboard_url = public_url_from_env(env);
        let mailer: Arc<dyn BillingMailer> = Arc::new(NotificationBillingMailer::from_service(
            Arc::clone(&deps.service),
            env,
            cache.clone(),
            &dashboard_url,
            enterprise_features,
        ));

        let job_ctx = Arc::new(
            EnterpriseJobContext::new(
                datastores.postgres.clone(),
                lock,
                env.clone(),
                Arc::clone(license),
                Arc::clone(session_lengths),
                Arc::clone(audit_recorder),
                Arc::clone(governance_store),
                billing_provider,
            )
            .with_records(Arc::clone(&deps.service))
            .with_cache(cache)
            .with_clickhouse(datastores.clickhouse.clone())
            .with_semaphore(semaphore)
            .with_billing_mailer(Some(mailer))
            .telling(self.subscription_notices(env, datastores))
            .with_dashboard_url(dashboard_url),
        );
        register_enterprise_worker_jobs(executors, job_ctx);
        // The daily count of Data Observability's watched tables, with their cost told to Stripe
        // (`WatchedTableMeteredPlan.reportCost`): the community server's count, handed the report.
        register_watched_table_count(executors, deps, env, tables_provider, tables_cache);
    }
}

fn resolve_auth(context: &EnterpriseContext<'_>) -> Arc<dyn AuthResolver> {
    match context.auth {
        Some(auth) => Arc::clone(auth) as Arc<dyn AuthResolver>,
        None => Arc::new(PgAuthResolver::with_signing_key(
            context.datastores.postgres.clone(),
            PgAuthSettings::default(),
            context.signing_key.active_key().to_string(),
        )),
    }
}

/// What completes a project made for a marketplace purchase on this server, and who hears of it.
fn new_projects(context: &EnterpriseContext<'_>) -> NewProjects {
    let setting = |name: &str| context.env.get_non_empty(name);
    NewProjects {
        records: context.database.service(),
        permissions: context.database.permissions(),
        operator_slack: OperatorSlackWebhooks::from_lookup(setting),
        analytics: context.database.saas_analytics(),
    }
}

fn public_url_from_env(env: &EnvSource) -> String {
    let host = env
        .get_non_empty("HOST")
        .unwrap_or_else(|| "localhost".to_string());
    format!("{}://{host}", env.http_protocol())
}

/// Stripe, with `BILLING_PRIVATE_KEY` (Node's `BillingPrivateKey`, empty when
/// unset), or nothing, said in the log, when its HTTP client cannot be built.
fn stripe_client(env: &EnvSource) -> Option<Arc<StripeBillingProvider>> {
    let key = env.get("BILLING_PRIVATE_KEY").unwrap_or_default();
    let provider = or_logged(StripeBillingProvider::new(key, None), STRIPE_NOT_BUILT)?;
    Some(Arc::new(provider))
}

/// `result`'s value, or nothing, with `what` and why said in the log.
pub(crate) fn or_logged<T, E: fmt::Display>(
    result: Result<T, E>,
    what: impl fmt::Display,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!(%error, "{what}");
            None
        }
    }
}

/// What the log says when Stripe's HTTP client cannot be built.
const STRIPE_NOT_BUILT: &str =
    "Stripe's client was not built: billing calls fail until the next restart";

const INVALID_LICENSE_SIGNING_KEY: &str = "ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY could not be parsed as an Ed25519 PKCS#8 private key; license token signing will fail until fixed";
const UNSET_LICENSE_SIGNING_KEY: &str = "ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is unset in billing mode; Enterprise license token signing will fail until configured";

fn parse_license_signing_key_logged(
    env: &EnvSource,
    billing: bool,
) -> Option<Arc<aws_lc_rs::signature::Ed25519KeyPair>> {
    match env.get_non_empty("ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY") {
        Some(raw) => match parse_ed25519_signing_key_pem(&raw) {
            Some(kp) => Some(Arc::new(kp)),
            None => {
                tracing::error!("{INVALID_LICENSE_SIGNING_KEY}");
                None
            }
        },
        None => {
            if billing {
                tracing::error!("{UNSET_LICENSE_SIGNING_KEY}");
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::restore_runner::clear_cached_permissions;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;
    use ou_cache::CacheBackend;
    use std::time::Duration;
    use uuid::Uuid;

    /// The links of billing emails start with the address people reach the server at: `https`
    /// where `HTTP_PROTOCOL` says exactly that, else `http` (#17390).
    #[test]
    fn a_billing_email_links_to_where_people_reach_the_server() {
        for (protocol, link) in [
            (None, "http://oneuptime.example.com"),
            (Some(""), "http://oneuptime.example.com"),
            (Some("http"), "http://oneuptime.example.com"),
            (Some("https"), "https://oneuptime.example.com"),
            (Some("HTTPS"), "http://oneuptime.example.com"),
        ] {
            let mut env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
            if let Some(protocol) = protocol {
                env.set("HTTP_PROTOCOL", protocol);
            }
            assert_eq!(public_url_from_env(&env), link, "{protocol:?}");
        }
    }

    #[test]
    fn what_cannot_be_built_is_nothing_and_said_in_the_log(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            or_logged::<u8, _>(Err("no TLS backend"), STRIPE_NOT_BUILT),
            None
        );
        assert_eq!(or_logged::<u8, &str>(Ok(7), STRIPE_NOT_BUILT), Some(7));
        let empty = EnvSource::new();
        assert!(parse_license_signing_key_logged(&empty, false).is_none());
        assert!(parse_license_signing_key_logged(&empty, true).is_none());
        let bad = EnvSource::from_pairs([("ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY", "not-a-pem")]);
        assert!(parse_license_signing_key_logged(&bad, true).is_none());
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng)?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(pkcs8.as_ref())
        );
        let good = EnvSource::from_pairs([("ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY", pem)]);
        assert!(parse_license_signing_key_logged(&good, true).is_some());
        Ok(())
    }

    /// Without Valkey, what a restore clears is in the server's own memory, where the sign-ins
    /// keep it (#17587).
    #[tokio::test]
    async fn a_restore_clears_the_permissions_the_server_keeps_itself(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([("BLOB_STORE_BACKEND", "memory")]);
        let datastores = Datastores::connect(&env, Duration::ZERO).await?;
        assert!(datastores.cache.is_none());
        let kept = datastores.app_cache();
        let key = format!("user-{}", Uuid::new_v4());
        kept.set(&key, "{}".to_string(), Duration::from_secs(60))
            .await?;

        let module = OneUptimeEnterprise::default();
        let store = module.governance_store_for(&datastores);
        let cleared = clear_cached_permissions(store.cache().ok_or("no cache")?, "").await?;
        assert_eq!(cleared, "Cleared 1 cached permission.");
        assert_eq!(kept.get(&key).await?, None);
        Ok(())
    }
}
