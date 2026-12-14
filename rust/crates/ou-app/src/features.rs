//! Each feature set's routers, at Node's paths, in Node's order
//! (`packages/App/Index.ts`): one function per feature set in
//! [`FEATURE_SETS`], each mounting what has real stores and naming, for the
//! rest, the store it lacks. When a crate gains its PostgreSQL store, its
//! feature set's function builds the state on it and mounts the router in
//! place of the [`Builder::lacks`] line.
//!
//! They are mounted by the boot's last step ([`Routes::step`]), once the
//! schema migrations have run and the installation's token signing key is
//! loaded, as Node mounts them after `loadTokenSigningKey`: the identity
//! routes sign with it, and the cluster key is derived from it.
//!
//! Node tries its routers in the order it registered them, and a request
//! none takes falls to the frontends and then to `addDefaultRoutes`' 404.
//! Here the routers are merged, the frontends answer what none of them
//! takes (a route that has the path but not the method included, as
//! Express calls `next()` there), and [`crate::http::not_found`] what the
//! frontends do not.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Request};
use axum::response::Response;
use axum::routing::{get, get_service};
use axum::{Json, Router};
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::pg_store::PgIdentityStore;
use ou_base_api::{AuthResolver, BaseApiConfig, BaseApiRouter, PgAuthResolver};
use ou_codegen::openapi::{OpenApiHttpState, OpenApiVersion};
use ou_config::{AppConfig, EnvSource, FeatureSet};
use ou_db_pg::SqlxPgExecutor;
use ou_frontend_host::api_reference::ApiReferenceEngine;
use ou_frontend_host::docs::{load_docs_locales, DocsContentStore, DocsEngine, DocsNavGroup};
use ou_frontend_host::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use ou_frontend_host::spa::InstallScriptHost;
use ou_runtime::StartupGate;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, RateLimitStore,
    WrongClusterKeyLimit,
};
use ou_workers::{
    build_metrics_router, PgQueueBackend, QueueBacklogProvider, WorkerConfig, WorkerQueueBacklog,
    WorkerRuntime,
};
use serde_json::{json, Value};
use tokio::sync::{watch, OnceCell};
use tower::ServiceExt;

use crate::assets::VendorAssets;
use crate::boot::BootStep;
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::EnterpriseContext;
use crate::frontend::admin::AdminPageAccess;
use crate::frontend::env::FrontendEnvironment;
use crate::frontend::{FirstAccount, FrontendHost, FrontendSettings, PublicPages};
use crate::licensing::{LicenseResponseSettings, LicenseRoute};
use crate::not_served::{self, NOT_SERVED};
use crate::{auth, http, identity, ingest, keys, probes, realtime, workers, AppFiles};

/// What the feature sets are built from.
#[derive(Debug)]
pub struct Context<'a> {
    /// The role and its settings.
    pub config: &'a AppConfig,
    /// The environment.
    pub env: &'a EnvSource,
    /// The names in the environment.
    pub env_names: &'a [String],
    /// Where the image keeps the files the app serves.
    pub files: &'a AppFiles,
    /// The datastores.
    pub datastores: &'a Datastores,
    /// The key the installation signs its tokens with.
    pub signing_key: &'a TokenSigningKey,
    /// The config every `PgService` is built from, and the service the
    /// stores share.
    pub database: &'a AppDatabase,
    /// The edition the server runs.
    pub edition: &'a Edition,
    /// Who a request is: the one resolver every router that tells callers
    /// apart shares.
    pub auth: &'a Arc<PgAuthResolver>,
    /// The background jobs, running, for a role that runs them on a Valkey.
    pub workers: Option<&'a Arc<WorkerRuntime>>,
    /// The `/realtime` socket's routes, listening to the bus, with a Valkey.
    pub realtime: Option<&'a Router>,
}

/// What the feature sets are built from, kept until the boot mounts them.
#[derive(Debug, Clone)]
pub struct Composition {
    /// The role and its settings.
    pub config: AppConfig,
    /// The environment.
    pub env: EnvSource,
    /// The names in the environment.
    pub env_names: Vec<String>,
    /// Where the image keeps the files the app serves.
    pub files: AppFiles,
    /// The datastores.
    pub datastores: Datastores,
    /// The config every `PgService` is built from, and the shared service.
    pub database: AppDatabase,
    /// The edition the server runs, decided as it booted.
    pub edition: Edition,
    /// The runtime's gate, which the binary turns to `ShuttingDown` as the
    /// server begins to shut down: the background jobs stop at it.
    pub gate: StartupGate,
    /// What the boot's tries started.
    pub started: Started,
}

/// What the boot's tries started, kept across them: a try that fails after
/// one of these started does not start it again, as Node's boot is one try.
#[derive(Debug, Clone, Default)]
pub struct Started {
    /// The Enterprise module's `init`, run (Node's `EnterpriseLoader.load`).
    enterprise: OnceCell<()>,
    /// The resolver, hearing the access changes other servers announce.
    auth: OnceCell<Arc<PgAuthResolver>>,
    /// The `/realtime` socket's routes, hearing the bus; `None` without one.
    realtime: OnceCell<Option<Router>>,
    /// The background jobs, running; `None` for a role without them, or
    /// without a Valkey.
    workers: OnceCell<Option<Arc<WorkerRuntime>>>,
}

impl Composition {
    /// The feature sets' routers, with the installation's signing key and
    /// the resolver that signs with it; the `/realtime` socket; and the
    /// background jobs, started for a role that runs them.
    pub async fn mount(&self) -> Result<(Router, FeatureMounts), String> {
        let signing_key = keys::token_signing_key(&self.datastores.postgres, &self.env).await?;
        let hooked = self.database.config().hooks.table_names();
        tracing::info!(tables = ?hooked, "the models' hooks are registered");
        workers::ensure_queue(&self.datastores.postgres).await?;
        // Node's EnterpriseLoader.load: the Enterprise module readies itself
        // once, before the session checks, the live updates, the background
        // jobs and the routes start.
        let module = self.edition.module();
        let enterprise = EnterpriseContext::of_composition(self, &signing_key);
        self.started
            .enterprise
            .get_or_init(|| async {
                crate::enterprise::init(module, &enterprise).await.ok();
            })
            .await;
        let session_lengths = crate::enterprise::session_lengths(module, &enterprise);
        let auth = self
            .started
            .auth
            .get_or_try_init(|| async {
                let settings = auth::auth_settings(&self.env, &self.env_names, &self.edition);
                let (postgres, valkey) = (
                    self.datastores.postgres.clone(),
                    self.datastores.cache.clone(),
                );
                let resolver = auth::resolver(
                    settings,
                    postgres,
                    valkey,
                    &signing_key,
                    session_lengths.clone(),
                )
                .await?;
                // The models' hooks announce the access changes they make
                // through it, as Node's services announce theirs.
                self.database.access_changes().relay_to(resolver.clone());
                Ok::<_, String>(resolver)
            })
            .await?;
        let realtime = self
            .started
            .realtime
            .get_or_try_init(|| async {
                match self.database.realtime_bus() {
                    Some(bus) => realtime::router_with_session_lengths(
                        self,
                        &signing_key,
                        auth,
                        bus,
                        session_lengths.clone(),
                    )
                    .await
                    .map(Some),
                    None => Ok(None),
                }
            })
            .await?;
        let background_jobs = self
            .started
            .workers
            .get_or_try_init(|| async {
                match self.datastores.cache.clone() {
                    Some(valkey) if self.config.enabled_features.contains(&FeatureSet::Workers) => {
                        workers::start_with_auth(self, valkey, auth.clone())
                            .await
                            .map(|jobs| Some(jobs.runtime))
                    }
                    _ => Ok(None),
                }
            })
            .await?;
        Ok(mount(&Context {
            config: &self.config,
            env: &self.env,
            env_names: &self.env_names,
            files: &self.files,
            datastores: &self.datastores,
            signing_key: &signing_key,
            database: &self.database,
            edition: &self.edition,
            auth,
            workers: background_jobs.as_ref(),
            realtime: realtime.as_ref(),
        }))
    }
}

/// The feature sets' routes, once the boot has mounted them.
#[derive(Debug, Clone)]
pub struct Routes {
    mounted: watch::Sender<Option<(Router, Arc<FeatureMounts>)>>,
}

impl Default for Routes {
    fn default() -> Self {
        Self {
            mounted: watch::Sender::new(None),
        }
    }
}

impl Routes {
    /// The boot step that mounts `composition`'s feature sets here.
    pub fn step(&self, composition: Composition) -> BootStep {
        let routes = self.clone();
        let composition = Arc::new(composition);
        BootStep::new("the token signing key and the routes", move || {
            let routes = routes.clone();
            let composition = Arc::clone(&composition);
            async move {
                let (router, mounts) = composition.mount().await?;
                mounts.log();
                let report = format!(
                    "{} routers mounted, {} not yet",
                    mounts.mounted.len(),
                    mounts.not_mounted.len()
                );
                routes
                    .mounted
                    .send_replace(Some((router, Arc::new(mounts))));
                Ok(report)
            }
        })
    }

    /// What was mounted, and what was not, once the boot has mounted them.
    pub fn mounts(&self) -> Option<Arc<FeatureMounts>> {
        self.mounted
            .borrow()
            .as_ref()
            .map(|(_, mounts)| Arc::clone(mounts))
    }

    /// What was mounted, once the boot has mounted them or `limit` passes.
    pub async fn mounted_within(&self, limit: Duration) -> Option<Arc<FeatureMounts>> {
        let mut mounted = self.mounted.subscribe();
        let _ = tokio::time::timeout(limit, mounted.wait_for(Option::is_some)).await;
        self.mounts()
    }

    /// A router that hands every request to the mounted routes; until they
    /// are mounted (the boot gate in front of it holds requests until then)
    /// it answers 503.
    pub fn router(&self) -> Router {
        let mounted = self.mounted.subscribe();
        let forward = move |request: Request| {
            let router = mounted.borrow().as_ref().map(|(router, _)| router.clone());
            async move {
                match router {
                    Some(router) => match router.oneshot(request).await {
                        Ok(response) => response,
                        Err(never) => match never {},
                    },
                    None => http::not_ready(),
                }
            }
        };
        Router::new()
            .fallback(forward.clone())
            .method_not_allowed_fallback(forward)
    }
}

/// A router a feature set mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    /// Its feature set, or `None` for what Node mounts for every role.
    pub feature_set: Option<FeatureSet>,
    /// The router, and the paths it serves.
    pub router: &'static str,
}

/// A router a feature set cannot mount yet, and the store it lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotMounted {
    /// Its feature set, or `None` for what Node mounts for every role.
    pub feature_set: Option<FeatureSet>,
    /// The router, and the paths Node serves it at.
    pub router: &'static str,
    /// What it needs before it can be mounted: the store it lacks.
    pub lacks: &'static str,
}

/// What a role mounted, and what it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureMounts {
    /// The routers mounted, in Node's order.
    pub mounted: Vec<Mounted>,
    /// The routers not mounted, with the stores they lack.
    pub not_mounted: Vec<NotMounted>,
    /// What else `/api/runtime-info` says: the background jobs' queues, and
    /// the jobs they cannot run yet.
    pub runtime_info: serde_json::Map<String, Value>,
}

/// What the log says of a router a feature set cannot mount yet.
const NOT_MOUNTED: &str = "not mounted: it lacks a real store";

fn feature_set_name(feature_set: Option<FeatureSet>) -> &'static str {
    feature_set.map_or("every role", FeatureSet::as_str)
}

impl FeatureMounts {
    /// Says in the log what was mounted, and what was not and why.
    pub fn log(&self) {
        for mounted in &self.mounted {
            let (feature_set, router) = (feature_set_name(mounted.feature_set), mounted.router);
            tracing::info!(feature_set, router, "mounted");
        }
        for not_mounted in &self.not_mounted {
            let feature_set = feature_set_name(not_mounted.feature_set);
            let (router, lacks) = (not_mounted.router, not_mounted.lacks);
            tracing::warn!(feature_set, router, lacks, "{}", NOT_MOUNTED);
        }
    }

    /// The same, for `/api/runtime-info`.
    pub fn to_json(&self) -> Value {
        let mut body = self.runtime_info.clone();
        body.insert(
            "mounted".to_string(),
            json!(self
                .mounted
                .iter()
                .map(|m| json!({
                    "featureSet": feature_set_name(m.feature_set),
                    "router": m.router,
                }))
                .collect::<Vec<_>>()),
        );
        body.insert(
            "notMounted".to_string(),
            json!(self
                .not_mounted
                .iter()
                .map(|n| json!({
                    "featureSet": feature_set_name(n.feature_set),
                    "router": n.router,
                    "lacks": n.lacks,
                }))
                .collect::<Vec<_>>()),
        );
        Value::Object(body)
    }
}

/// The routers mounted so far, and the report.
#[derive(Debug, Default)]
pub struct Builder {
    routes: Router,
    frontend: Option<Arc<FrontendHost>>,
    report: FeatureMounts,
}

impl Builder {
    /// Mounts `router` for `feature_set`.
    pub fn mount(&mut self, feature_set: Option<FeatureSet>, name: &'static str, router: Router) {
        self.routes = std::mem::take(&mut self.routes).merge(router);
        self.report.mounted.push(Mounted {
            feature_set,
            router: name,
        });
    }

    /// Mounts what `built` holds for `feature_set` as `router`; when it
    /// could not be built, logs why and notes that `router` lacks `lacks`.
    pub fn mount_built<E: std::fmt::Display>(
        &mut self,
        feature_set: Option<FeatureSet>,
        router: &'static str,
        built: Result<Router, E>,
        lacks: &'static str,
    ) {
        match built {
            Ok(built) => self.mount(feature_set, router, built),
            Err(error) => {
                tracing::error!(%error, router, "a router cannot be built");
                self.lacks(feature_set, router, lacks);
            }
        }
    }

    /// Adds `info`'s fields to what `/api/runtime-info` says: an object's
    /// fields, and nothing for anything else.
    pub fn runtime_info(&mut self, info: Value) {
        let fields = serde_json::from_value::<serde_json::Map<String, Value>>(info);
        self.report.runtime_info.extend(fields.unwrap_or_default());
    }

    /// Notes that `router` is not mounted: it lacks `lacks`.
    pub fn lacks(
        &mut self,
        feature_set: Option<FeatureSet>,
        router: &'static str,
        lacks: &'static str,
    ) {
        self.report.not_mounted.push(NotMounted {
            feature_set,
            router,
            lacks,
        });
    }

    /// The routers, the frontends behind them and the 404 behind those.
    fn finish(self) -> (Router, FeatureMounts) {
        let frontend = self.frontend;
        let fallback = move |request: Request| {
            let frontend = frontend.clone();
            async move { answer_unrouted(frontend.as_deref(), request).await }
        };
        let router = self
            .routes
            .fallback(fallback.clone())
            .method_not_allowed_fallback(fallback);
        (router, self.report)
    }
}

/// What no router takes: a frontend's, or Node's 404.
async fn answer_unrouted(frontend: Option<&FrontendHost>, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    if let Some(frontend) = frontend {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        if let Some(response) = frontend
            .answer(&parts.method, &parts.uri, &parts.headers, peer)
            .await
        {
            return response;
        }
    }
    http::not_found(&parts.method, &parts.uri)
}

/// A feature set's mounting.
pub type MountFn = fn(&Context<'_>, &mut Builder);

/// The feature sets, in Node's order, each with its mounting.
pub const FEATURE_SETS: &[(FeatureSet, MountFn)] = &[
    (FeatureSet::Identity, identity),
    (FeatureSet::Notification, notification),
    (FeatureSet::BaseApi, base_api),
    (FeatureSet::Mcp, mcp),
    (FeatureSet::Frontend, frontend),
    (FeatureSet::Docs, docs),
    (FeatureSet::Install, install),
    (FeatureSet::ApiReference, api_reference),
    (FeatureSet::Workers, workers),
    (FeatureSet::Telemetry, telemetry),
    (FeatureSet::Workflow, workflow),
    (FeatureSet::Runbook, runbook),
];

/// Mounts what Node mounts for every role, then each feature set the role
/// enables, in Node's order, then the Enterprise module's routers.
pub fn mount(context: &Context<'_>) -> (Router, FeatureMounts) {
    let mut builder = Builder::default();
    every_role(context, &mut builder);
    for (feature_set, mount) in FEATURE_SETS {
        if context.config.enabled_features.contains(feature_set) {
            mount(context, &mut builder);
        }
    }
    crate::enterprise::mount(context, &mut builder);
    builder.finish()
}

/// `/api/runtime-info`: the role, its feature sets, and what they mounted
/// (empty lists, and `mounted: false`, until the boot has mounted them).
pub fn runtime_info(routes: Routes, config: &AppConfig) -> Router {
    let role = config.role.as_str();
    let features: Vec<&'static str> = config.enabled_features.iter().map(|f| f.as_str()).collect();
    Router::new().route(
        "/api/runtime-info",
        get(move || {
            let mounts = routes.mounts();
            let mut body = mounts.as_deref().cloned().unwrap_or_default().to_json();
            body["routesMounted"] = json!(mounts.is_some());
            body["role"] = json!(role);
            body["features"] = json!(features);
            async move { Json(body) }
        }),
    )
}

/// The app's version, as Node's `AppVersion` reads it.
fn app_version(env: &EnvSource) -> String {
    env.get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// What `packages/App/Index.ts` and `StartServer` mount whatever the role.
fn every_role(context: &Context<'_>, builder: &mut Builder) {
    builder.mount(
        None,
        "ou_app::assets::VendorAssets (/oneuptime-assets: fonts, highlighter, Tailwind, brand images, mermaid)",
        VendorAssets::new(context.files.common()).into_router(),
    );
    builder.mount(
        None,
        QUEUE_SIZE_ROUTER,
        queue_size_route("/metrics/queue-size", queue_backlog(context)),
    );
    builder.lacks(
        None,
        "the App's own APIs: /metrics/probe-scheduling, /api/admin/health, /api/admin/log-level, /api/admin/configuration, /api/admin/self-monitoring",
        "a Rust port (of ProbeSchedulingFleetMetrics, for the first), and a master-admin session reader on ou-auth's PostgreSQL IdentityStore (#13896)",
    );
    admin(context, builder);
    match context.realtime {
        Some(socket) => builder.mount(None, REALTIME_ROUTER, socket.clone()),
        None => builder.lacks(
            None,
            REALTIME_ROUTER,
            "a Valkey (VALKEY_HOST): the live updates reach every replica through it",
        ),
    }
}

/// The root queue size's name in the report.
const QUEUE_SIZE_ROUTER: &str = "ou_workers::build_metrics_router (/metrics/queue-size: the backlog of the queues this process takes jobs from, WORKER_QUEUES or its role's, as Node's AppMetricsAPI counts it for KEDA) on the PostgreSQL job queue";

/// The backlog of the queues this process takes jobs from: the background
/// jobs' own count where they run, and else the same count read from the
/// queue. Both leave out the queues that insert into ClickHouse while
/// ClickHouse pushes back, which a key in Valkey says, as Node's
/// `AppQueueService.getQueueBacklogSize` does.
fn queue_backlog(context: &Context<'_>) -> Arc<dyn QueueBacklogProvider> {
    match context.workers {
        Some(runtime) => Arc::clone(runtime) as Arc<dyn QueueBacklogProvider>,
        None => Arc::new(WorkerQueueBacklog::new(
            Arc::new(PgQueueBackend::new(context.datastores.postgres.clone())),
            WorkerConfig::from_env(context.env).worker_queues.queues,
            context
                .datastores
                .cache
                .clone()
                .map(|valkey| valkey as Arc<dyn ou_cache::CacheBackend>),
        )),
    }
}

/// `path`, answering GET with `provider`'s backlog as
/// `ou_workers::build_metrics_router` answers it. Any other method is left
/// to the routes behind it, as Express's `router.get` leaves it.
fn queue_size_route(path: &'static str, provider: Arc<dyn QueueBacklogProvider>) -> Router {
    Router::new().route(path, get_service(build_metrics_router(provider)))
}

/// The `/realtime` socket's name in the report.
const REALTIME_ROUTER: &str = "ou_realtime::RealtimeServer (/realtime/socket: the dashboard's live updates and the postmortems' shared documents, every replica hearing every other through Valkey)";

/// The routes `ou_admin` serves, in the report.
const ADMIN_ROUTER: &str = "ou_admin::build_admin_router (/api/ingress/certificates behind the cluster key, /api/status-page/custom-domain-allowed, /status/health) on PostgreSQL";

/// What the Node app serves whatever its role for the ingress and the
/// monitors outside the installation (`IngressCertificates`,
/// `CustomDomainAllowed`, `StatusHealth`): the wrong cluster keys and the
/// custom domains' asks are counted in Valkey, as Node counts them in Redis.
fn admin(context: &Context<'_>, builder: &mut Builder) {
    let Some(valkey) = context.datastores.cache.clone() else {
        builder.lacks(
            None,
            ADMIN_ROUTER,
            "a Valkey (VALKEY_HOST): the wrong cluster keys and the custom domains' asks are counted there, the same for every replica",
        );
        return;
    };
    let env = context.env;
    let client_ip = ClientIpResolver::from_env(env);
    let limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(valkey));
    let cluster_key = ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::clone(&limits))),
        client_ip,
    );
    let state = AdminState::new(
        context.datastores.postgres.clone(),
        AdminSettings {
            host: context.config.host.clone(),
            encryption: EncryptionSecrets::new(
                keys::encryption_secret(env),
                env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
            ),
        },
        AdminServices {
            cluster_key: Arc::new(cluster_key),
            rate_limit_store: Some(limits),
            client_ip,
            installation_health: None,
        },
    );
    builder.mount(None, ADMIN_ROUTER, build_admin_router(state));
    builder.lacks(
        None,
        "OneUptime Health's findings, which /status/health sums up in a word",
        "a Rust port of the installation's health findings (ou_admin::status_health::InstallationHealthFindings): until then it answers unknown",
    );
}

/// The identity router's name in the report.
const IDENTITY_ROUTER: &str = "ou_auth::router::build_identity_router on PgIdentityStore (/api/identity and /, /status-page, /api/identity/status-page, /api/dashboard/private-user, /api/form/private-user, /api/user-webauthn)";

fn identity(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Identity);
    match context.datastores.cache.clone() {
        None => builder.lacks(
            feature_set,
            IDENTITY_ROUTER,
            "a Valkey (VALKEY_HOST): the passkey challenges and the sign-in attempt counts are kept there, the same for every replica",
        ),
        Some(valkey) => {
            let mailer = crate::mail::account_mailer(
                context.config,
                context.env,
                context.database,
                Some(Arc::clone(&valkey)),
            );
            builder.mount_built(
                feature_set,
                IDENTITY_ROUTER,
                crate::identity::router(
                    context.config,
                    context.env,
                    context.signing_key,
                    context.datastores.postgres.clone(),
                    valkey,
                    crate::enterprise::session_lengths(
                        context.edition.module(),
                        &EnterpriseContext::of(context),
                    ),
                    Arc::clone(context.auth),
                    mailer,
                ),
                "a HOST a passkey's relying party can be named for",
            )
        }
    }
}

fn notification(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Notification),
        "ou_notifications::router::notification_router (/api/notification, the providers' webhooks)",
        "the WhatsApp delivery statuses Node keeps in WhatsAppLog (NotificationRouterState keeps them in a HashMap) and a shared rate-limit store (only InMemoryRateLimitStore exists)",
    );
}

/// The CRUD routes this server does not serve yet, in the report.
const NOT_SERVED_ROUTES: &str =
    "ou_base_api::BaseApiRouter's routes for the tables and operations ou_app::not_served::NOT_SERVED names";

/// The CRUD API's name in the report.
const BASE_API_ROUTER: &str = "ou_base_api::BaseApiRouter (every model's CRUD under /api) on PostgreSQL, telling callers apart with the shared PgAuthResolver";

/// The license answer's name in the report.
const LICENSE_ROUTER: &str = "ou_app::licensing::router (GET /api/global-config/license: the license, whole to a master admin, as Node's GlobalConfigAPI answers it) on the Enterprise module's license, or the Community Edition's none, telling callers apart with the shared PgAuthResolver";

/// The core domain routes' name in the report.
const CORE_ROUTER: &str = "ou_domain_core::build_router (projects, monitors, teams, users, global config, files, domains, probes, network inventory and /ip-whitelist) on PgCoreStore, its challenges, reauthentication, rate limits, locks and GitHub connect states in Valkey, telling callers apart with the shared PgAuthResolver";

/// The incidents, alerts and on-call routes' name in the report.
const INCIDENTS_ROUTER: &str = "ou_domain_incidents::build_router (incidents, alerts, on-call, who is told; under /api) on PgIncidentsStore, PgOnCallStore and PgTwilioAccounts, telling callers apart with the shared PgAuthResolver";

/// The platform's routes' name in the report.
const PLATFORM_ROUTER: &str = "ou_domain_platform::build_api_router (status pages, dashboards, forms, workspaces, security and data; under /api, the feeds left to the frontends) on PgPlatformStore, its rate limits in Valkey, telling callers apart with the shared PgAuthResolver";

/// The analytics API's name in the report.
const ANALYTICS_ROUTER: &str = "ou_analytics_api::analytics_router (the ClickHouse models' API, telemetry, PromQL and LogQL; under /api) on ClickHouse, telling callers apart with the shared PgAuthResolver";

fn base_api(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::BaseApi);
    let openapi = OpenApiHttpState::new(
        app_version(context.env),
        format!("{}/api", context.config.base_url()),
        OpenApiVersion::V3_1,
    );
    builder.mount(
        feature_set,
        "ou_codegen::openapi::OpenApiHttpState (/api/openapi/spec)",
        Arc::new(openapi).into_router(),
    );
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let prefix = "/api";
    let crud = BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(
            context.datastores.postgres.clone(),
            None,
        )),
        auth_resolver: Arc::clone(&resolver),
        service_config: context.database.config(),
        hooks: HashMap::new(),
        markdown_files_resolver: Some(Arc::new(ou_base_api::PgMarkdownFilesResolver::new(
            context.datastores.postgres.clone(),
        ))),
        mount_prefix: prefix.to_string(),
    };
    builder.mount(
        feature_set,
        BASE_API_ROUTER,
        not_served::refuse(BaseApiRouter::build(crud), prefix, NOT_SERVED),
    );
    builder.lacks(
        feature_set,
        NOT_SERVED_ROUTES,
        "this server serving those tables as Node does: until it does, their routes answer that they are not served yet",
    );
    builder.mount(
        feature_set,
        LICENSE_ROUTER,
        crate::licensing::router(LicenseRoute {
            resolver: Arc::clone(&resolver),
            service: context.database.service(),
            is_enterprise: context.edition.is_enterprise(),
            licensing: crate::enterprise::licensing(
                context.edition.module(),
                &EnterpriseContext::of(context),
            ),
            settings: LicenseResponseSettings::from_env(context.env),
        }),
    );
    builder.mount_built(
        feature_set,
        INCIDENTS_ROUTER,
        crate::incidents::router(context, Arc::clone(&resolver)),
        "its token signing key, set once as the server starts",
    );
    ai(context, builder, Arc::clone(&resolver));
    match context.datastores.cache.clone() {
        Some(valkey) => builder.mount(
            feature_set,
            PLATFORM_ROUTER,
            not_served_yet(crate::platform::router(
                context,
                Arc::clone(&resolver),
                valkey,
            )),
        ),
        None => builder.lacks(
            feature_set,
            PLATFORM_ROUTER,
            "a Valkey (VALKEY_HOST): the forms', calendar feeds' and public dashboards' rate limits are counted there, the same for every replica, as Node counts them in Redis",
        ),
    }
    match context.datastores.cache.clone() {
        Some(valkey) => builder.mount(
            feature_set,
            CORE_ROUTER,
            crate::core_domain::router(context, Arc::clone(&resolver), valkey),
        ),
        None => builder.lacks(
            feature_set,
            CORE_ROUTER,
            "a Valkey (VALKEY_HOST): the reauthentication prompts, WebAuthn challenges, attempt counts, monitor locks and GitHub connect states are kept there, the same for every replica",
        ),
    }
    analytics(context, builder, resolver);
    for (router, lacks) in [
        (
            "the on-call pages, setup reminders and holiday calendar refreshes the incidents routes send (test pages, paging ladders)",
            "an ou_domain_incidents NotificationDispatcher that sends them (#14048): RecordingNotificationDispatcher sends nothing, answers that each page was delivered, and keeps each in memory",
        ),
        (
            "the AI drafts, call summaries and code tasks of the incidents routes",
            "an ou_domain_incidents AiDraftProvider on the projects' LLM providers (#14087): ReferenceAiDraftProvider answers a fixed text",
        ),
        (
            "the incident video calls' transcripts from Zoom, Google Meet and Teams",
            "an ou_domain_incidents TranscriptProvider that reads them (#14087): ReferenceTranscriptProvider answers that none is ready",
        ),
        (
            "the products a server admin switched off (Admin Dashboard > Settings > Products), on the incidents routes",
            "a reader of the server's product switches (#14090): every product is on",
        ),
        (
            "the platform's data source connectors, video call sign-in and tool importers, and the platform routes not ported yet",
            "ports of them (#14135, #14134, #14136): each refuses, saying this server does not serve it yet",
        ),
    ] {
        builder.lacks(feature_set, router, lacks);
    }
}

/// `router`, under `/api`, with its routes under the paths of the tables
/// this server does not serve yet, whole or in part, answering so
/// ([`not_served::refuse_under`]).
fn not_served_yet(router: Router) -> Router {
    not_served::refuse_under(router, "/api", NOT_SERVED)
}

/// The AI routes' name in the report.
const AI_ROUTER: &str = "ou_ai::build_router (AI daily usage, AI credits, the global and chat LLM providers, investigation rules' retired route; under /api) on PgAiStore, its day's counters and recharge lock in Valkey, telling callers apart with the shared PgAuthResolver";

/// What charging for AI credits lacks when no payment provider is configured.
const AI_CHARGES_LACK: &str = "an ou_ai::billing::AiCreditCharger: this edition has no payment provider to charge (requires Enterprise Edition with BILLING_ENABLED=true)";

/// The AI routes on PostgreSQL, as Node's `AIService` and `AIBillingService`
/// keep them: today's AI usage counted in Valkey under Node's keys, and AI
/// credits recharged under Node's lock via the Enterprise module's
/// `BillingProvider` when present. Without a Valkey, every check sums the AI
/// Logs, and Auto Recharge does not run (there is no lock).
fn ai(context: &Context<'_>, builder: &mut Builder, resolver: Arc<dyn AuthResolver>) {
    let feature_set = Some(FeatureSet::BaseApi);
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(
        context.datastores.postgres.clone(),
        context.database.service(),
    ));
    let (counter, guard) = match context.datastores.cache.clone() {
        Some(valkey) => (
            ou_ai::daily_usage::AiDailyUsageCounter::on_valkey(valkey.client().clone()),
            ou_ai::billing::RechargeGuard::new(valkey.clone(), valkey),
        ),
        None => (
            ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
            ou_ai::billing::RechargeGuard::without_valkey(),
        ),
    };
    let billing_enabled = crate::billing_enabled(context.env);
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        counter,
        billing_enabled,
    );
    let enterprise = EnterpriseContext::of(context);
    let charger: Option<Arc<dyn ou_ai::billing::AiCreditCharger>> = context
        .edition
        .module()
        .and_then(|module| module.billing_provider(&enterprise))
        .map(|provider| {
            Arc::new(crate::ai_billing::BillingProviderAiCreditCharger::new(
                provider,
            )) as Arc<dyn ou_ai::billing::AiCreditCharger>
        });
    let has_charger = charger.is_some();
    let billing = ou_ai::billing::AiBilling::new(store.clone(), guard, billing_enabled, charger);
    let state = ou_ai::api::AiApiState::new(resolver, store.clone(), store, usage, billing);
    builder.mount(
        feature_set,
        AI_ROUTER,
        // None of today's AI routes is under such a table's path.
        not_served_yet(Router::new().nest("/api", ou_ai::build_router(Arc::new(state)))),
    );
    if !has_charger {
        builder.lacks(
            feature_set,
            "AI credits charged to a payment method (POST /api/ai/recharge, Auto Recharge)",
            AI_CHARGES_LACK,
        );
    }
    builder.lacks(
        feature_set,
        "the rest of the AI pipeline routes (Ask AI chat, investigations, insights, auto remediation, code fixes, the external MCP and LLM provider tests)",
        "their PostgreSQL stores (#13951): ou_ai::pipelines keeps their records in memory",
    );
}

/// The ClickHouse models' API, its aggregates cached in Valkey as Node
/// caches them in Redis (`SnappedWindowCache`). Under /api, where Node's
/// BaseAPI mounts TelemetryAPI, the analytics models, PrometheusAPI and
/// LokiAPI.
fn analytics(context: &Context<'_>, builder: &mut Builder, resolver: Arc<dyn AuthResolver>) {
    let feature_set = Some(FeatureSet::BaseApi);
    let Some(valkey) = context.datastores.cache.clone() else {
        builder.lacks(
            feature_set,
            ANALYTICS_ROUTER,
            "a Valkey (VALKEY_HOST): the aggregates' cache is kept there, the same for every replica, as Node keeps it in Redis",
        );
        return;
    };
    let scopes = PgResourceScopeStore::new(context.datastores.postgres.clone());
    let callers = AuthenticatedCallers::new(resolver, Arc::new(scopes));
    let state = AnalyticsApiState::new(context.datastores.clickhouse.clone(), Arc::new(callers))
        .with_cache(SnappedWindowCache::new(valkey));
    // None of the analytics routes is under such a table's path.
    builder.mount(
        feature_set,
        ANALYTICS_ROUTER,
        not_served_yet(Router::new().nest("/api", analytics_router(Arc::new(state)))),
    );
}

fn mcp(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Mcp),
        "ou_mcp::build_router (/mcp)",
        "a PostgreSQL McpToolBackend and ApiKeyVerifier: only InMemoryMcpBackend and InMemoryApiKeyVerifier exist",
    );
}

/// Whether the pages load Google Tag Manager (Node's `GoogleTagManagerEnabled`): only
/// where billing is on, and `GOOGLE_TAG_MANAGER_ENABLED` does not turn it off.
fn google_tag_manager(env: &EnvSource) -> bool {
    crate::billing_enabled(env)
        && env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, &mut Vec::new())
}

/// What the log says of a frontend whose page the image lacks.
const PAGE_NOT_IN_IMAGE: &str =
    "the frontend's rendered page is not in the image: its addresses answer 404";

fn frontend(context: &Context<'_>, builder: &mut Builder) {
    let env = context.env;
    let billing_enabled = crate::billing_enabled(env);
    let settings = FrontendSettings {
        app_root: context.files.app(),
        host: context.config.host.clone(),
        billing_enabled,
        tag_manager: google_tag_manager(env),
    };
    let postgres = context.datastores.postgres.clone();
    let auth = identity::auth_config(context.config, env, context.signing_key);
    let sessions = Arc::new(PgIdentityStore::new(postgres.clone(), &auth));
    let resolver = PgFrontendResolver::new(
        postgres.clone(),
        Arc::clone(context.auth),
        PgFrontendSettings {
            billing_enabled,
            host: context.config.host.clone(),
        },
    );
    let session_lengths = crate::enterprise::session_lengths(
        context.edition.module(),
        &EnterpriseContext::of(context),
    );
    let host = FrontendHost::new(
        settings,
        FrontendEnvironment::new(env, context.env_names, postgres.clone())
            .with_edition(env, context.edition),
        FirstAccount::new(postgres, billing_enabled),
        AdminPageAccess::new(sessions, context.signing_key.clone())
            .with_session_lengths(session_lengths),
        PublicPages {
            resolver: Arc::new(resolver),
            client_ip: ClientIpResolver::from_env(env),
        },
    );
    for frontend in host.missing_pages().iter().map(|missing| missing.folder()) {
        tracing::error!(frontend, "{}", PAGE_NOT_IN_IMAGE);
    }
    builder.frontend = Some(Arc::new(host));
    builder.report.mounted.push(Mounted {
        feature_set: Some(FeatureSet::Frontend),
        router: "ou_app::frontend::FrontendHost on PgFrontendResolver (/accounts, /dashboard, /admin, /status-page, /public-dashboard with each page's own data, their env.js and files, the root PWA files, the Dashboard at the root, and the public dashboards, forms and status pages on hosts of their own)",
    });
    for (router, lacks) in [
        (
            "status pages' RSS and maintenance calendar feeds (/rss, /maintenance.ics, and under /status-page/<id>)",
            "a Rust port of the lists a status page shows (StatusPageAPI.getRssShownLists) and of Node's feed renderers: until then they answer 404",
        ),
        (
            "status pages' and public dashboards' llms.txt (/llms.txt, /status-page/<id>/llms.txt, /public-dashboard/<id>/llms.txt)",
            "Rust ports of Node's handleLlmsTxt and handlePublicDashboardLlmsTxt: until then they answer 404",
        ),
        (
            "Tailwind's runtime on a status page whose own code writes classes the compiled stylesheet lacks",
            "a Rust port of statusPageLoadsTailwindRuntime: until then every status page links the compiled stylesheet",
        ),
    ] {
        builder.lacks(Some(FeatureSet::Frontend), router, lacks);
    }
}

/// Where the image keeps the docs' sidebar, written from Node's `Nav.ts`
/// when the image is built.
pub const DOCS_NAV_FILE: &str = "FeatureSet/Docs/nav.json";

fn docs(context: &Context<'_>, builder: &mut Builder) {
    let docs = context.files.app().join("FeatureSet").join("Docs");
    let nav = std::fs::read_to_string(context.files.app().join(DOCS_NAV_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<DocsNavGroup>>(&raw).ok());
    let Some(nav) = nav else {
        builder.lacks(
            Some(FeatureSet::Docs),
            "ou_frontend_host::docs::DocsEngine (/docs)",
            "the docs' sidebar (FeatureSet/Docs/nav.json, written from Nav.ts when the image is built)",
        );
        return;
    };
    let mut engine = DocsEngine::new(
        context.config.base_url(),
        nav,
        DocsContentStore {
            content_root: Some(docs.join("Content")),
            static_root: Some(docs.join("Static")),
            memory_pages: Default::default(),
        },
        Default::default(),
        Default::default(),
        load_docs_locales(&docs.join("Locales")),
    )
    .with_tailwind_directory(&docs.join("build").join("tailwind"));
    engine.google_tag_manager = google_tag_manager(context.env);
    builder.mount(
        Some(FeatureSet::Docs),
        "ou_frontend_host::docs::DocsEngine (/docs)",
        Arc::new(engine).into_router(),
    );
}

fn install(context: &Context<'_>, builder: &mut Builder) {
    let host = InstallScriptHost::load_from_root(&context.files.root, app_version(context.env));
    builder.mount(
        Some(FeatureSet::Install),
        "ou_frontend_host::spa::InstallScriptHost (/install)",
        host.into_router(),
    );
}

fn api_reference(context: &Context<'_>, builder: &mut Builder) {
    let engine = ApiReferenceEngine::new(
        context.config.base_url(),
        crate::billing_enabled(context.env),
        Some(
            context
                .files
                .app()
                .join("FeatureSet")
                .join("APIReference")
                .join("Static"),
        ),
    );
    builder.mount(
        Some(FeatureSet::ApiReference),
        "ou_frontend_host::api_reference::ApiReferenceEngine (/reference)",
        Arc::new(engine).into_router(),
    );
}

/// The background jobs' name in the report.
const WORKER_RUNTIME: &str = "ou_workers::WorkerRuntime (Node's queue workers and cron jobs, on Node's queues and schedules in PostgreSQL, #14114), with its queue size (/worker/metrics/queue-size)";

/// The background jobs, started as the routes are mounted, and their queue
/// size, which is the root's (Node's `WorkerQueueService` reads the App's
/// count); without a Valkey, only the queue size.
fn workers(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Workers);
    let size = queue_size_route("/worker/metrics/queue-size", queue_backlog(context));
    let Some(runtime) = context.workers else {
        builder.mount(
            feature_set,
            "ou_workers::build_metrics_router (/worker/metrics/queue-size) on the PostgreSQL job queue",
            size,
        );
        builder.lacks(
            feature_set,
            WORKER_RUNTIME,
            "a Valkey (VALKEY_HOST): which runs of the jobs that start with the server are done, and the caches the jobs clear, are kept there, the same for every replica",
        );
        return;
    };
    builder.runtime_info(runtime.runtime_info());
    builder.mount(feature_set, WORKER_RUNTIME, size);
}

fn telemetry(context: &Context<'_>, builder: &mut Builder) {
    builder.mount(
        Some(FeatureSet::Telemetry),
        "ou_ingest::probe_ingest::router (/probe-ingest, /ingestor and the root: probes register, stay alive and take their monitors from Node's tables)",
        probes::router(context.env, context.datastores, context.database),
    );
    builder.mount(
        Some(FeatureSet::Telemetry),
        MONITOR_INGEST_ROUTER,
        ingest::monitor_ingest_router(context),
    );
    match ingest::compatible_router(context) {
        Ok(router) => builder.mount(Some(FeatureSet::Telemetry), COMPATIBLE_ROUTER, router),
        Err(lacks) => builder.lacks(Some(FeatureSet::Telemetry), COMPATIBLE_ROUTER, lacks),
    }
    match ingest::session_replay_router(context) {
        Ok(router) => builder.mount(Some(FeatureSet::Telemetry), SESSION_REPLAY_ROUTER, router),
        Err(lacks) => builder.lacks(Some(FeatureSet::Telemetry), SESSION_REPLAY_ROUTER, lacks),
    }
    for (router, lacks) in TELEMETRY_LACKS {
        builder.lacks(Some(FeatureSet::Telemetry), router, lacks);
    }
}

/// The compatible ingest routes' name in the report.
const COMPATIBLE_ROUTER: &str = "ou_ingest::compatible::router (/telemetry and the root: Prometheus remote write, Loki, Splunk HEC, Datadog and Sentry) on Node's ingestion keys and ClickHouse";

/// The session replay ingest routes' name in the report.
const SESSION_REPLAY_ROUTER: &str = "ou_ingest::session_replay::router (/session-replay and /telemetry/session-replay) on PostgreSQL policies, Valkey, ou-blob, ClickHouse and the image's BrowserRecorder bundle";

/// The server monitor and incoming request ingest routes' name in the report.
const MONITOR_INGEST_ROUTER: &str = "ou_ingest::monitor_ingest::router (/server-monitor-ingest, /incoming-request-ingest and the root) on PostgreSQL Monitor rows and PgJobEnqueuer";

/// The telemetry routes not mounted yet, each with the stores it lacks.
const TELEMETRY_LACKS: [(&str, &str); 3] = [
    (
        "ou_telemetry::otlp_http::build_otlp_http_router and the OTLP gRPC service (/otlp)",
        "ingestion budgets from PostgreSQL, and a rate limiter and queue shedder scoped as Node scopes them: only in-memory ones exist (InMemoryBudgetGate, InMemoryRpmLimiter, InMemoryQueueShedder); and an insert path that sets the ClickHouse backpressure key (ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY) while ClickHouse pushes back, as Node's TelemetryInsertBackpressure.record() does, so the queue size leaves the insert queues out; PgIngestionKeys, PgScrubRuleStore and PgPipelineConfigProvider are ready",
    ),
    (
        "ou_ingest::secondary::router (Fluentd, syslog, Firehose, Pub/Sub, Vercel, Pyroscope, change and security events, OpenLineage, dbt, Kubernetes cost, product analytics, Fivetran, Airbyte, OpAMP, dSYMs, Android log sessions, MQTT)",
        "a variant without the root GET /metrics/queue-size, which the App's own metrics answer in Node, in every role; and PostgreSQL stores for dSYMs, product analytics apps and the OpenLineage, dbt, Fivetran, Airbyte and Android feeds: only in-memory ones exist",
    ),
    (
        "ou_ingest::source_maps::router (/source-maps/v1/upload)",
        "Node's Service rows and source maps' releases in PostgreSQL: its service ids and releases are kept in memory",
    ),
];

fn workflow(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Workflow),
        "ou_workflow::api::build_router (/workflow)",
        "integration steps that deliver (only RecordingIntegrationBackend exists) and member sessions read through ou-base-api (WorkflowState knows only tokens registered in memory); PgWorkflowStore, PgWorkflowQueue, PgBaseModelStore and ValkeyApprovalStorage are ready",
    );
}

fn runbook(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Runbook),
        "ou_runbook::server_api::build_router (/runbook)",
        "PostgreSQL stores for its execution engine: only InMemoryRunbookQueue exists",
    );
}
