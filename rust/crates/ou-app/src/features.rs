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

use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::pg_store::PgIdentityStore;
use ou_codegen::openapi::{OpenApiHttpState, OpenApiVersion};
use ou_config::{AppConfig, EnvSource, FeatureSet};
use ou_frontend_host::api_reference::ApiReferenceEngine;
use ou_frontend_host::docs::{DocsContentStore, DocsEngine, DocsNavGroup};
use ou_frontend_host::spa::InstallScriptHost;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_workers::{build_metrics_router, PgQueueBackend, QueueBacklogProvider, WorkerConfig};
use serde_json::{json, Value};
use tokio::sync::watch;
use tower::ServiceExt;

use crate::assets::VendorAssets;
use crate::boot::BootStep;
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::frontend::admin::AdminPageAccess;
use crate::frontend::env::FrontendEnvironment;
use crate::frontend::{FirstAccount, FrontendHost, FrontendSettings};
use crate::ingress::CertificateReader;
use crate::{http, identity, keys, probes, AppFiles};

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
}

impl Composition {
    /// The feature sets' routers, with the installation's signing key.
    pub async fn mount(&self) -> Result<(Router, FeatureMounts), String> {
        let signing_key = keys::token_signing_key(&self.datastores.postgres, &self.env).await?;
        let hooked = self.database.config().hooks.table_names();
        tracing::info!(tables = ?hooked, "the models' hooks are registered");
        Ok(mount(&Context {
            config: &self.config,
            env: &self.env,
            env_names: &self.env_names,
            files: &self.files,
            datastores: &self.datastores,
            signing_key: &signing_key,
            database: &self.database,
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
        json!({
            "mounted": self.mounted.iter().map(|m| json!({
                "featureSet": feature_set_name(m.feature_set),
                "router": m.router,
            })).collect::<Vec<_>>(),
            "notMounted": self.not_mounted.iter().map(|n| json!({
                "featureSet": feature_set_name(n.feature_set),
                "router": n.router,
                "lacks": n.lacks,
            })).collect::<Vec<_>>(),
        })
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
        if let Some(response) = frontend
            .answer(&parts.method, &parts.uri, &parts.headers)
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
/// enables, in Node's order.
pub fn mount(context: &Context<'_>) -> (Router, FeatureMounts) {
    let mut builder = Builder::default();
    every_role(context, &mut builder);
    for (feature_set, mount) in FEATURE_SETS {
        if context.config.enabled_features.contains(feature_set) {
            mount(context, &mut builder);
        }
    }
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
    builder.lacks(
        None,
        "the App's own APIs: AppMetricsAPI, /api/admin/health, /api/admin/log-level, /api/admin/configuration, /api/admin/self-monitoring",
        "a Rust port, and a master-admin session reader on ou-auth's PostgreSQL IdentityStore (#13896)",
    );
    ingress(context, builder);
    builder.lacks(
        None,
        "/api/status-page/custom-domain-allowed (CustomDomainAllowed, the ingress's on-demand TLS check)",
        "a Rust port: its reads are a StatusPageDomain, DashboardDomain or FormDomain row with a verified CNAME, and a Valkey rate limit",
    );
    builder.lacks(
        None,
        "ou_realtime (the /realtime socket)",
        "a PostgreSQL PostmortemDocumentStore (only InMemoryPostmortemDocumentStore exists) and ou-auth's session reader",
    );
}

/// The ingress certificates route's name in the report.
const INGRESS_ROUTER: &str =
    "ou_app::ingress (/api/ingress/certificates, behind the cluster key) on PostgreSQL";

/// `/api/ingress/certificates`, behind the cluster key: wrong keys are
/// counted in Valkey, as Node counts them in Redis.
fn ingress(context: &Context<'_>, builder: &mut Builder) {
    let Some(valkey) = context.datastores.cache.clone() else {
        builder.lacks(
            None,
            INGRESS_ROUTER,
            "a Valkey (VALKEY_HOST): the wrong cluster keys are counted there, the same for every replica",
        );
        return;
    };
    let env = context.env;
    let cluster_key = ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            CacheRateLimitStore::new(valkey),
        ))),
        ClientIpResolver::from_env(env),
    );
    let reader = CertificateReader::new(
        context.datastores.postgres.clone(),
        context.config.host.clone(),
        keys::encryption_secret(env),
        env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
    );
    builder.mount(
        None,
        INGRESS_ROUTER,
        crate::ingress::router(reader, Arc::new(cluster_key)),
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
        Some(valkey) => match crate::identity::router(
            context.config,
            context.env,
            context.signing_key,
            context.datastores.postgres.clone(),
            valkey,
        ) {
            Ok(router) => builder.mount(feature_set, IDENTITY_ROUTER, router),
            Err(error) => {
                tracing::error!(%error, "the identity routes cannot be built");
                builder.lacks(
                    feature_set,
                    IDENTITY_ROUTER,
                    "a HOST a passkey's relying party can be named for",
                );
            }
        },
    }
    builder.lacks(
        feature_set,
        "account email (verification, password reset, sign-in links) from the identity routes",
        "an ou_auth::account_mail::AccountMailer that sends: only UndeliveredAccountMailer and InMemoryAccountMailer exist",
    );
}

fn notification(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Notification),
        "ou_notifications::router::notification_router (/api/notification, the providers' webhooks)",
        "the WhatsApp delivery statuses Node keeps in WhatsAppLog (NotificationRouterState keeps them in a HashMap) and a shared rate-limit store (only InMemoryRateLimitStore exists)",
    );
}

fn base_api(context: &Context<'_>, builder: &mut Builder) {
    let openapi = OpenApiHttpState::new(
        app_version(context.env),
        format!("{}/api", context.config.base_url()),
        OpenApiVersion::V3_1,
    );
    builder.mount(
        Some(FeatureSet::BaseApi),
        "ou_codegen::openapi::OpenApiHttpState (/api/openapi/spec)",
        Arc::new(openapi).into_router(),
    );
    for (router, lacks) in [
        (
            "ou_base_api::BaseApiRouter (every model's CRUD under /api)",
            "a PostgreSQL ou_base_api AuthResolver for sessions and API keys: only InMemoryAuthResolver exists (its PgServiceConfig is ou_app::database::AppDatabase::config)",
        ),
        (
            "ou_analytics_api::analytics_router (ClickHouse models, /telemetry, PromQL, LogQL)",
            "the same AuthResolver: its AuthenticatedCallers tells callers apart through it",
        ),
        (
            "ou_domain_core::build_router (projects, monitors, teams, domains and the rest of the core APIs)",
            "the rest of PgCoreStore: it covers projects, users and server settings, and the other four areas come with #14036",
        ),
        (
            "ou_domain_incidents::build_router (incidents, alerts, on-call)",
            "PostgreSQL IncidentsStore and OnCallStore (#13930)",
        ),
        (
            "ou_domain_platform::build_router (status pages, dashboards, forms, workspaces)",
            "the same AuthResolver: PlatformAuth tells callers apart through it (its PgPlatformStore is there, #14034)",
        ),
        (
            "ou_ai::build_router (AI agents, LLM providers and logs)",
            "PostgreSQL stores for AI billing, daily usage and LLM logs (#13951)",
        ),
    ] {
        builder.lacks(Some(FeatureSet::BaseApi), router, lacks);
    }
}

fn mcp(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Mcp),
        "ou_mcp::build_router (/mcp)",
        "a PostgreSQL McpToolBackend and ApiKeyVerifier: only InMemoryMcpBackend and InMemoryApiKeyVerifier exist",
    );
}

/// What the log says of a frontend whose page the image lacks.
const PAGE_NOT_IN_IMAGE: &str =
    "the frontend's rendered page is not in the image: its addresses answer 404";

fn frontend(context: &Context<'_>, builder: &mut Builder) {
    let env = context.env;
    let mut warnings = Vec::new();
    let billing_enabled = env.parse_switch("BILLING_ENABLED", false, false, &mut warnings);
    let settings = FrontendSettings {
        app_root: context.files.app(),
        host: context.config.host.clone(),
        billing_enabled,
        tag_manager: billing_enabled
            && env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, &mut warnings),
    };
    let postgres = context.datastores.postgres.clone();
    let auth = identity::auth_config(context.config, env, context.signing_key);
    let sessions = Arc::new(PgIdentityStore::new(postgres.clone(), &auth));
    let host = FrontendHost::new(
        settings,
        FrontendEnvironment::new(env, context.env_names, postgres.clone()),
        FirstAccount::new(postgres, billing_enabled),
        AdminPageAccess::new(sessions, context.signing_key.clone()),
    );
    for frontend in host.missing_pages().iter().map(|missing| missing.folder()) {
        tracing::error!(frontend, "{}", PAGE_NOT_IN_IMAGE);
    }
    builder.frontend = Some(Arc::new(host));
    builder.report.mounted.push(Mounted {
        feature_set: Some(FeatureSet::Frontend),
        router: "ou_app::frontend::FrontendHost (/accounts, /dashboard, /admin, /status-page, /public-dashboard, their env.js and files, the root PWA files, the Dashboard at the root)",
    });
    for (router, lacks) in [
        (
            "status pages' and public dashboards' own page data (title, theme, bootstrap), /rss, /maintenance.ics, /llms.txt",
            "a PostgreSQL ou_frontend_host::spa::FrontendDomainResolver: only InMemoryFrontendResolver exists",
        ),
        (
            "custom domains' pages (status pages, public dashboards and forms on their own hosts)",
            "the same FrontendDomainResolver",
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
    let engine = DocsEngine::new(
        context.config.base_url(),
        nav,
        DocsContentStore {
            content_root: Some(docs.join("Content")),
            static_root: Some(docs.join("Static")),
            memory_pages: Default::default(),
        },
        Default::default(),
        Default::default(),
        Default::default(),
    );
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
    let mut warnings = Vec::new();
    let engine = ApiReferenceEngine::new(
        context.config.base_url(),
        context
            .env
            .parse_switch("BILLING_ENABLED", false, false, &mut warnings),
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

/// The worker queues' backlog in the PostgreSQL job queue, for KEDA.
#[derive(Debug)]
pub struct QueueBacklog {
    queue: PgQueueBackend,
    config: WorkerConfig,
}

impl QueueBacklog {
    /// The backlog of `config`'s queues in `queue`.
    pub fn new(queue: PgQueueBackend, config: WorkerConfig) -> Self {
        Self { queue, config }
    }
}

#[async_trait::async_trait]
impl QueueBacklogProvider for QueueBacklog {
    async fn backlog_size(&self) -> Result<u64, ou_workers::WorkerError> {
        let mut total = 0_u64;
        for &queue in &self.config.worker_queues.queues {
            total = total.saturating_add(
                ou_workers::WorkerQueueBackend::backlog_size(&self.queue, queue).await?,
            );
        }
        Ok(total)
    }
}

fn workers(context: &Context<'_>, builder: &mut Builder) {
    let backlog = QueueBacklog::new(
        PgQueueBackend::new(context.datastores.postgres.clone()),
        WorkerConfig::from_env(context.env),
    );
    builder.mount(
        Some(FeatureSet::Workers),
        "ou_workers::build_metrics_router (/worker/metrics/queue-size, /metrics/queue-size) on the PostgreSQL job queue",
        build_metrics_router(Arc::new(backlog)),
    );
    builder.lacks(
        Some(FeatureSet::Workers),
        "ou_workers::WorkerRuntime with register_executors (the queue workers and cron jobs; scheduled maintenance and on-call log recovery run on Node's tables, #14059)",
        "a loop that works each queue (process_next_job) and a scheduler that enqueues each cron job when it falls due, neither of which ou-workers has; a PostgreSQL ProcessRegistry and ScheduledJobRunRecorder (only in-memory ones exist); and a default executor that leaves the jobs not ported yet on the queue (InMemoryDomainExecutor reports each one done)",
    );
}

fn telemetry(context: &Context<'_>, builder: &mut Builder) {
    builder.mount(
        Some(FeatureSet::Telemetry),
        "ou_ingest::probe_ingest::router (/probe-ingest, /ingestor and the root: probes register, stay alive and take their monitors from Node's tables)",
        probes::router(context.env, context.datastores, context.database),
    );
    builder.lacks(
        Some(FeatureSet::Telemetry),
        "the probes' results: their ProbeIngest jobs wait on the PostgreSQL job queue",
        "the probe-ingest job's consumer (ou-monitor's PgMonitorEvaluator) and a worker runtime that runs it",
    );
    builder.lacks(
        Some(FeatureSet::Telemetry),
        "ou_telemetry::otlp_http::build_otlp_http_router and the OTLP gRPC service (/otlp)",
        "PostgreSQL KeyLookup, RpmRateLimiter, QueueShedder, IngestionBudgetGate, ScrubRuleStore and PipelineConfigProvider: only in-memory ones exist",
    );
    builder.lacks(
        Some(FeatureSet::Telemetry),
        "ou_ingest's other routers (monitor, server-monitor and incoming-request ingest, session replay, source maps, compatible ingest)",
        "a PostgreSQL TelemetryKeyStore: only InMemoryTelemetryKeyStore exists",
    );
}

fn workflow(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Workflow),
        "ou_workflow::api::build_router (/workflow)",
        "a PostgreSQL WorkflowStore and BaseModelStore: only in-memory ones exist",
    );
}

fn runbook(_: &Context<'_>, builder: &mut Builder) {
    builder.lacks(
        Some(FeatureSet::Runbook),
        "ou_runbook::server_api::build_router (/runbook)",
        "PostgreSQL stores for its execution engine: only InMemoryRunbookQueue exists",
    );
}
