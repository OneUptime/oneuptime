//! The Enterprise Edition's extension point: what Node's `EnterpriseLoader`
//! (`packages/App/Utils/EnterpriseLoader.ts`) hands the server from the
//! Enterprise module (`ee/Server/Index.ts`, whose contract is
//! `packages/Common/Server/Enterprise/EnterpriseServerModule.ts`), in
//! Community types only, so nothing here names anything of `ee/`.
//!
//! An Enterprise build of the server (`ee/Rust`'s `oneuptime-ee`) hands its
//! [`EnterpriseModule`] to [`crate::compose`]; the Community build hands
//! none. The edition decides from it, as Node's loader does, whether the
//! server runs the Enterprise Edition ([`crate::edition`]). Where it does,
//! the server, as Node's does:
//!
//! - registers the module's model hooks with every crate's, in the one
//!   `PgHookRegistry` every `PgService` is built with, and takes its audit
//!   log recorder ([`register_model_hooks`], [`audit_log_recorder`]);
//! - runs its `init` once, after the token signing key is loaded and before
//!   anything else starts (the session checks, the live updates, the
//!   background jobs and the routes), isolated as Node isolates it: the boot
//!   waits for it at most [`INIT_TIMEOUT`], and an error or a timeout is
//!   logged, never fatal ([`init`]);
//! - mounts its routers where Node mounts them ([`EnterpriseMount`]): the
//!   identity routers at `/api/identity` and `/` with the Identity feature
//!   set, the API routers at `/api` with the BaseAPI one, and the admin
//!   health router at `/api/admin/health` for every role. A router the
//!   module cannot serve yet is reported with the store it lacks, as the
//!   feature sets' are ([`mount`]). Its paths never overlap a Community
//!   route, as Node's contract has it;
//! - and asks it what Community code asks the Enterprise Edition: how the
//!   product is branded ([`EnterpriseBranding`]), the billing provider,
//!   where help and support send people, the session lengths sessions
//!   are held to, one source the session checks and the identity routes
//!   share ([`session_lengths`]), and the license, one the license answer
//!   and every other reader share ([`licensing`]). Each answer the module
//!   does not give is the Community Edition's.
//!
//! The project billing hooks (`getProjectBillingHooks`) are the module's
//! model hooks on `Project` for a delete, and [`EnterpriseModule::project_billing_hooks`]
//! for a marketplace-billed project's plan change, which core's plan change tells.
//!
//! Not here yet, each with the port of its area: the module's worker jobs
//! (Node's `registerWorkerJobs`; until then the background jobs report each
//! Enterprise job as unported, and neither schedule nor take it) and the
//! seeding of help and support from the configuration
//! (`seedHelpAndSupportFromConfiguration`).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::router::IdentityAppState;
use ou_auth::session_length::SessionLengthSource;
use ou_base_api::PgAuthResolver;
use ou_billing::BillingProvider;
use ou_config::{AppConfig, EnvSource, FeatureSet};
use ou_db_pg::{AuditEmitter, HookRegistryError, PgHookRegistry};
use ou_domain_core::billing_projects::ProjectBillingHooks;
use ou_frontend_host::spa::{ProductBranding, ProductBrandingProvider};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use serde_json::Value;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::features::{Builder, Composition, Context};
use crate::licensing::EnterpriseLicensing;

/// How long the boot waits for the module's `init` (Node's
/// `DEFAULT_ENTERPRISE_INIT_TIMEOUT_IN_MS`).
pub const INIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Why the module could not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EnterpriseError(pub String);

/// What the module is built on: the server's settings, datastores and keys,
/// as the feature sets are.
#[derive(Debug, Clone, Copy)]
pub struct EnterpriseContext<'a> {
    /// The role and its settings.
    pub config: &'a AppConfig,
    /// The environment.
    pub env: &'a EnvSource,
    /// The datastores.
    pub datastores: &'a Datastores,
    /// The key the installation signs its tokens with.
    pub signing_key: &'a TokenSigningKey,
    /// The config every `PgService` is built from, and the shared service.
    pub database: &'a AppDatabase,
    /// The resolver every router that tells callers apart shares
    /// ([`crate::auth`]). None while the server is composed
    /// ([`Self::of_composition`]), before the resolver exists: a router
    /// that needs it then reports what it lacks rather than panicking.
    pub auth: Option<&'a Arc<PgAuthResolver>>,
    /// The identity routes' state, once the Identity feature set made it: what a sign-in the
    /// module serves - Sign in from Vercel - finds or makes the account and the session with,
    /// under the rules of every other sign-in. None where the role has no identity routes.
    pub identity: Option<&'a Arc<IdentityAppState>>,
}

impl<'a> EnterpriseContext<'a> {
    /// What the feature sets in `context` are built from.
    pub fn of(context: &Context<'a>) -> Self {
        Self {
            config: context.config,
            env: context.env,
            datastores: context.datastores,
            signing_key: context.signing_key,
            database: context.database,
            auth: Some(context.auth),
            identity: None,
        }
    }

    /// The same, signing people in with the identity routes' `identity` state.
    #[must_use]
    pub fn with_identity(mut self, identity: Option<&'a Arc<IdentityAppState>>) -> Self {
        self.identity = identity;
        self
    }

    /// What `composition`'s feature sets are built from, once the
    /// installation's `signing_key` is loaded, before they are built.
    pub fn of_composition(composition: &'a Composition, signing_key: &'a TokenSigningKey) -> Self {
        Self {
            config: &composition.config,
            env: &composition.env,
            datastores: &composition.datastores,
            signing_key,
            database: &composition.database,
            auth: None,
            identity: None,
        }
    }
}

/// Where Node mounts a router of the Enterprise module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterpriseMount {
    /// `getIdentityRouters`: at `/api/identity` and at `/`, after the core
    /// identity routes, with the Identity feature set.
    Identity,
    /// `getApiRouters`: at `/api`, with the BaseAPI feature set.
    Api,
    /// `getAdminHealthRouter`: at `/api/admin/health`, ahead of the App's
    /// own admin health routes, for every role.
    AdminHealth,
}

impl EnterpriseMount {
    /// The feature set Node mounts it with; `None` for every role.
    pub fn feature_set(self) -> Option<FeatureSet> {
        match self {
            Self::Identity => Some(FeatureSet::Identity),
            Self::Api => Some(FeatureSet::BaseApi),
            Self::AdminHealth => None,
        }
    }

    /// `router`, at the paths Node mounts it at.
    pub fn place(self, router: Router) -> Router {
        match self {
            Self::Identity => Router::new()
                .nest("/api/identity", router.clone())
                .merge(router),
            Self::Api => Router::new().nest("/api", router),
            Self::AdminHealth => Router::new().nest("/api/admin/health", router),
        }
    }
}

/// A router of the Enterprise module: the router, or the store it lacks.
#[derive(Debug)]
pub struct EnterpriseRouter {
    /// Where Node mounts it.
    pub mount: EnterpriseMount,
    /// The router, and the paths it serves, for the report.
    pub name: &'static str,
    /// The router, its paths relative to where it is mounted; or what it
    /// needs before it can be mounted.
    pub router: Result<Router, &'static str>,
}

impl EnterpriseRouter {
    /// `router`, to be mounted at `mount`.
    pub fn mounted(mount: EnterpriseMount, name: &'static str, router: Router) -> Self {
        Self {
            mount,
            name,
            router: Ok(router),
        }
    }

    /// A router that is not mounted yet: it lacks `lacks`.
    pub fn lacks(mount: EnterpriseMount, name: &'static str, lacks: &'static str) -> Self {
        Self {
            mount,
            name,
            router: Err(lacks),
        }
    }
}

/// The Enterprise Edition's module, as an Enterprise build of the server
/// hands it to [`crate::compose`] (Node's `EnterpriseServerModule`). Every
/// method but its name and version has the Community Edition's answer, as
/// Node's optional hooks do.
#[async_trait]
pub trait EnterpriseModule: Send + Sync + fmt::Debug {
    /// Its name (Node's `name`).
    fn name(&self) -> &str;

    /// Its version (Node's `version`).
    fn version(&self) -> &str;

    /// Registers the hooks of the models it extends into `registry`, the one
    /// every `PgService` is built with. Called once, as the server is
    /// composed, before any boot step.
    fn register_model_hooks(&self, registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
        let _ = registry;
        Ok(())
    }

    /// The audit log recorder (Node's `getAuditLogRecorder`), writing on
    /// `datastores`: what every `PgService` tells of the writes to the
    /// models Node's `@EnableAuditLog` marks. Asked once, as the server is
    /// composed.
    fn audit_log_recorder(&self, datastores: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        let _ = datastores;
        None
    }

    /// Node's `init`: readies each Enterprise area on `context`, once, after
    /// the token signing key is loaded and before anything else starts.
    /// [`init`] isolates it. Where Node leaves an `init` that outlasts the
    /// boot's wait running, this one is dropped then: work that should
    /// outlive the wait belongs in a task it spawns.
    async fn init(&self, context: &EnterpriseContext<'_>) -> Result<(), EnterpriseError> {
        let _ = context;
        Ok(())
    }

    /// Its routers (Node's `getIdentityRouters`, `getApiRouters` and
    /// `getAdminHealthRouter`), built on `context`, each mounted where Node
    /// mounts it or reported with the store it lacks ([`mount`]).
    fn routers(&self, context: &EnterpriseContext<'_>) -> Vec<EnterpriseRouter> {
        let _ = context;
        Vec::new()
    }

    /// How the installation names and shows itself (Node's
    /// `getProductBranding`), or `None` for OneUptime's own branding.
    async fn product_branding(&self) -> Option<ProductBranding> {
        None
    }

    /// The same from what is already in memory, for the text messages, calls and push messages
    /// that ask as they go out: `None` as well while nothing is read.
    fn held_product_branding(&self) -> Option<ProductBranding> {
        None
    }

    /// Whether the installation's license lets it show its own name and logo right now
    /// (Node's `WhiteLabelEntitlement.isWhiteLabelAllowed`). A license may end, or be renewed,
    /// while the server runs, so every email asks again.
    fn is_white_label_allowed(&self) -> bool {
        false
    }

    /// The bytes of the installation's own logo for light backgrounds
    /// (Node's `getProductBrandingLogo`), or `None`.
    fn product_branding_logo(&self) -> Option<Vec<u8>> {
        None
    }

    /// The payment provider core's billing calls go to (Node's
    /// `getBillingProvider`), on the server's `context`, or `None` on a
    /// server without billing.
    fn billing_provider(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn BillingProvider>> {
        let _ = context;
        None
    }

    /// What its marketplace billing does when core changes a project's
    /// billing (Node's `getProjectBillingHooks`): core's plan change tells it
    /// of a marketplace-billed project's new plan. `None`: nothing is told.
    fn project_billing_hooks(&self) -> Option<Arc<dyn ProjectBillingHooks>> {
        None
    }

    /// Where the server sends its people for help (Node's
    /// `getHelpAndSupportSettings`), as Node's `HelpAndSupportSettings`, or
    /// `None` for OneUptime's defaults.
    async fn help_and_support_settings(&self) -> Result<Option<Value>, EnterpriseError> {
        Ok(None)
    }

    /// Drops its copy of the help and support settings, after a write
    /// (Node's `forgetHelpAndSupportSettings`).
    fn forget_help_and_support_settings(&self) {}

    /// The session lengths sessions are held to, on the server's `context`
    /// (Node's `getUserSessionLengths`, and `forgetUserSessionLengths` once
    /// they change), or `None` when no length ends a session, as on the
    /// Community Edition. The server asks for them once for its session
    /// checks and once for its identity routes ([`session_lengths`]): the
    /// module gives the same source each time, so a change either of them
    /// tells is forgotten by both.
    fn session_lengths(
        &self,
        context: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn SessionLengthSource>> {
        let _ = context;
        None
    }

    /// The license, on the server's `context` (Node's `licensing`: the
    /// license snapshot and the seats), or `None`, as on the Community
    /// Edition. The module gives the same one each time it is asked
    /// ([`licensing`]), so what one reader loads, every other reads.
    fn licensing(&self, context: &EnterpriseContext<'_>) -> Option<Arc<dyn EnterpriseLicensing>> {
        let _ = context;
        None
    }

    /// Registers the Enterprise Edition's background worker job executors into
    /// `executors` (Node's `registerWorkerJobs`), using `deps`, `env` and
    /// `datastores`. Default is a no-op (Community Edition).
    fn register_worker_jobs(
        &self,
        executors: &mut DomainExecutorRegistry,
        deps: &ExecutorDeps,
        env: &EnvSource,
        datastores: &Datastores,
    ) {
        let _ = (executors, deps, env, datastores);
    }
}

/// Registers `module`'s Enterprise worker job executors into `executors`;
/// nothing without one.
pub fn register_worker_jobs(
    module: Option<&Arc<dyn EnterpriseModule>>,
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    env: &EnvSource,
    datastores: &Datastores,
) {
    if let Some(module) = module {
        module.register_worker_jobs(executors, deps, env, datastores);
    }
}

/// Registers `module`'s model hooks into `registry`; nothing without one.
pub fn register_model_hooks(
    module: Option<&Arc<dyn EnterpriseModule>>,
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    match module {
        Some(module) => module.register_model_hooks(registry),
        None => Ok(()),
    }
}

/// `module`'s audit log recorder on `datastores`; none without a module.
pub fn audit_log_recorder(
    module: Option<&Arc<dyn EnterpriseModule>>,
    datastores: &Datastores,
) -> Option<Arc<dyn AuditEmitter>> {
    module.and_then(|module| module.audit_log_recorder(datastores))
}

/// The session lengths of `module` on `context`: what the server hands its
/// session checks (`PgAuthResolver::with_session_lengths`) and its identity
/// routes (`IdentityAppState::with_session_lengths`). None without a module:
/// on the Community Edition no length ends a session.
pub fn session_lengths(
    module: Option<&Arc<dyn EnterpriseModule>>,
    context: &EnterpriseContext<'_>,
) -> Option<Arc<dyn SessionLengthSource>> {
    module?.session_lengths(context)
}

/// The license of `module` on `context`: what the license answer
/// (`GET /api/global-config/license`) reads, as every reader of Node's
/// `EnterpriseEdition` does. None without a module: the Community Edition
/// has no license.
pub fn licensing(
    module: Option<&Arc<dyn EnterpriseModule>>,
    context: &EnterpriseContext<'_>,
) -> Option<Arc<dyn EnterpriseLicensing>> {
    module?.licensing(context)
}

/// The payment provider of `module` on `context`: what `ProjectHooks` and
/// pay-as-you-go CRUD gates call on a server with billing enabled. None
/// without a module, or when billing is disabled.
pub fn billing_provider(
    module: Option<&Arc<dyn EnterpriseModule>>,
    context: &EnterpriseContext<'_>,
) -> Option<Arc<dyn BillingProvider>> {
    module?.billing_provider(context)
}

/// The project billing hooks of `module`: what core's plan change tells of a
/// marketplace-billed project's new plan. None without a module: the
/// Community Edition sells through no marketplace.
pub fn project_billing_hooks(
    module: Option<&Arc<dyn EnterpriseModule>>,
) -> Option<Arc<dyn ProjectBillingHooks>> {
    module?.project_billing_hooks()
}

/// Runs `module`'s `init` on `context`, if there is a module, as Node's
/// loader runs it ([`init_within`] [`INIT_TIMEOUT`]).
pub async fn init(
    module: Option<&Arc<dyn EnterpriseModule>>,
    context: &EnterpriseContext<'_>,
) -> Result<(), EnterpriseError> {
    match module {
        Some(module) => init_within(module.as_ref(), context, INIT_TIMEOUT).await,
        None => Ok(()),
    }
}

/// What Node's loader logs when the module's `init` failed, ahead of why.
pub const INIT_FAILED: &str = "The OneUptime Enterprise module failed to initialise; continuing. Enterprise features may be degraded until the next restart: ";

/// Runs `module`'s `init` on `context`, waiting for it at most `limit`, as
/// Node's loader does (`EnterpriseLoader.initialise`): a failure or a
/// timeout is logged, in Node's words, and the boot goes on without it.
pub async fn init_within(
    module: &dyn EnterpriseModule,
    context: &EnterpriseContext<'_>,
    limit: Duration,
) -> Result<(), EnterpriseError> {
    let (name, version, ms) = (module.name(), module.version(), limit.as_millis());
    match tokio::time::timeout(limit, module.init(context)).await {
        Ok(Ok(())) => {
            let loaded = format!("OneUptime Enterprise Edition {version} loaded.");
            tracing::info!(module = name, "{loaded}");
            Ok(())
        }
        Ok(Err(error)) => {
            tracing::error!(module = name, "{INIT_FAILED}{error}");
            Err(error)
        }
        Err(_) => {
            let waited = format!(
                "The OneUptime Enterprise module's init() did not finish within {ms} ms; continuing without waiting for it."
            );
            tracing::error!(module = name, "{waited}");
            Err(EnterpriseError(format!(
                "init() did not finish within {ms} ms"
            )))
        }
    }
}

/// Mounts the routers of the Enterprise module of the edition in `context`,
/// if it runs one, each where Node mounts it when the role mounts that
/// feature set, or reports what it lacks.
pub fn mount(context: &Context<'_>, builder: &mut Builder) {
    let Some(module) = context.edition.module() else {
        return;
    };
    let enabled = |feature_set: Option<FeatureSet>| {
        feature_set.is_none_or(|feature_set| context.config.enabled_features.contains(&feature_set))
    };
    let identity = builder.identity_state();
    for router in module.routers(&EnterpriseContext::of(context).with_identity(identity.as_ref())) {
        let feature_set = router.mount.feature_set();
        if !enabled(feature_set) {
            continue;
        }
        match router.router {
            Ok(served) => builder.mount(feature_set, router.name, router.mount.place(served)),
            Err(lacks) => builder.lacks(feature_set, router.name, lacks),
        }
    }
}

/// The module's product branding, as everything in the server asks for it
/// (`EnterpriseEdition.getProductBranding`): only what a page, a chat message or an email may
/// show of it.
#[derive(Debug, Clone)]
pub struct EnterpriseBranding(pub Arc<dyn EnterpriseModule>);

#[async_trait]
impl ProductBrandingProvider for EnterpriseBranding {
    async fn current_branding(&self) -> Option<ProductBranding> {
        Some(self.0.product_branding().await?.sanitized())
    }
}
