//! `ou-app`: the `oneuptime` binary's server roles, composed as
//! `packages/App/Index.ts` composes the Node app.
//!
//! From [`AppConfig`] it connects the datastores Node's environment names
//! ([`datastores`]), runs the boot steps it is handed - the schema
//! migrations - while it watches those datastores for `/status/ready`
//! ([`health`], [`boot`]), then loads the installation's token signing key
//! ([`keys`]) and mounts each enabled feature set's routers at Node's
//! paths, in Node's order ([`features`]), and puts in front of every route
//! the middleware Node's `StartServer` does ([`http`]).
//!
//! A router is mounted only on stores that keep their rows where every
//! replica sees them, never on an in-memory store: its data would vanish on
//! restart and differ between replicas. What a role cannot mount yet is
//! listed with the store it lacks ([`NotMounted`]), in the log and at
//! `/api/runtime-info`. So is what a mounted router still keeps in this
//! process or stands in for (the scheduled runs' history, the incidents
//! routes' notification dispatcher and AI provider), with what replaces it.
//! What this server does less of than Node did, job by job, route by route
//! and table by table, is in the log and at `/api/runtime-info` too, with
//! the issue that tracks each gap ([`not_ported`]).

// The background jobs' futures hold those of every crate below, deeper than rustc looks unasked.
#![recursion_limit = "256"]

mod accepted_batches;
pub mod ai_billing;
pub mod ai_events;
pub mod ai_startup_backends;
pub mod approval_inbox;
pub mod assets;
pub mod auth;
pub mod balance_recharges;
pub mod boot;
pub mod call_transcripts;
pub mod cloud_live_reads;
pub mod code_task_telemetry;
pub mod code_webhooks;
pub mod core_domain;
pub mod custom_domain_certificates;
pub mod data_migration_domain;
pub mod data_observability_desk;
pub mod database;
pub mod datastore_wait;
pub mod datastores;
pub mod docs_site_links;
pub mod edition;
pub mod enterprise;
pub mod features;
pub mod frontend;
pub mod health;
pub mod health_actions;
pub mod healthcheck;
pub mod http;
pub mod identity;
pub mod import_query;
pub mod incidents;
pub mod ingest;
pub mod keys;
pub mod licensing;
pub mod mail;
pub mod mcp_docs;
pub mod milestones;
pub mod not_ported;
pub mod own_telemetry;
pub mod platform;
pub mod probes;
pub mod production_reviews;
pub mod realtime;
pub mod receiving;
pub mod remediation_jobs;
pub mod rule_runs;
pub mod savings_code_tasks;
pub mod telemetry_import;
#[cfg(test)]
mod test_server;
mod trial_features;
pub mod workers;
pub mod workflow;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_config::{AppConfig, EnvSource};
use ou_model_hooks::resource_rules::{install_new_resource_rules, NewResourceRules};
use ou_model_hooks::DashboardUrl;
use ou_notifications::custom_channel::webhook_allowlist_warning;
use ou_runtime::{build_runtime_router, RuntimeState};

pub use boot::{BootPolicy, BootProgress, BootStep};
pub use datastores::Datastores;
pub use edition::{Edition, EnterpriseModule};
pub use features::{FeatureMounts, MasterAdmins, Mounted, NotMounted, Routes, Wired};

/// Why a server role could not be composed.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// A datastore the role needs could not be reached or configured.
    #[error("{0}")]
    Datastore(String),
    /// A crate's model hooks were refused: a table no model has, or one
    /// whose hooks another crate registered.
    #[error("the models' hooks could not be registered: {0}")]
    ModelHooks(#[from] ou_db_pg::HookRegistryError),
    /// The server refuses to run as the edition it would run as, as Node's
    /// boot refuses (`EnterpriseLoader`).
    #[error("{0}")]
    Edition(#[from] edition::EditionRefusal),
}

/// Where the image keeps the files the app serves, as the Node image keeps
/// them: `packages/App` at `<root>/app`, the install scripts at
/// `<root>/agents`, `<root>/HelmChart` and `<root>/packages`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFiles {
    /// The Node image's `/usr/src`.
    pub root: PathBuf,
}

impl AppFiles {
    /// Where the Node image keeps them.
    pub const DEFAULT_ROOT: &'static str = "/usr/src";

    /// `ONEUPTIME_FILES_ROOT`, or the Node image's `/usr/src`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            root: PathBuf::from(
                env.get_non_empty("ONEUPTIME_FILES_ROOT")
                    .unwrap_or_else(|| Self::DEFAULT_ROOT.to_string()),
            ),
        }
    }

    /// `packages/App`: the frontends' `FeatureSet/<name>/public` and views,
    /// the docs and the API reference.
    pub fn app(&self) -> PathBuf {
        self.root.join("app")
    }

    /// The Common package's files (`/usr/src/Common`).
    pub fn common(&self) -> PathBuf {
        self.root.join("Common")
    }
}

/// The variables of `env` named in `names`, the names the server was
/// started with, as `process.env` lists them for Node: what a setting read
/// by its prefix (`SUBSCRIPTION_PLAN_`, `GLOBAL_TWILIO_`) is read from.
pub fn env_vars<'a>(
    env: &'a EnvSource,
    names: &'a [String],
) -> impl Iterator<Item = (String, String)> + 'a {
    names
        .iter()
        .filter_map(|name| Some((name.clone(), env.get(name)?.to_string())))
}

/// Whether the server bills its projects (`BILLING_ENABLED`, Node's
/// `IsBillingEnabled`): exactly `true`, as Node's `BillingConfig` and the
/// frontends read it, so that any other spelling keeps billing off
/// everywhere alike. What a setting that is no switch says is logged as the
/// edition is decided.
pub fn billing_enabled(env: &EnvSource) -> bool {
    env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new())
}

/// What the binary hands over to compose one server role.
pub struct ServerInputs<'a> {
    /// The role, its feature sets, and the datastores' settings.
    pub config: &'a AppConfig,
    /// The environment the configuration was read from.
    pub env: &'a EnvSource,
    /// The names in the environment: the frontends' `PUBLIC_*` and
    /// `SUBSCRIPTION_PLAN_*` variables are found by name, and `EnvSource`
    /// cannot list its own.
    pub env_names: Vec<String>,
    /// The runtime probes' state (`/status`, `/status/live`, `/status/ready`).
    pub runtime: RuntimeState,
    /// Where the image keeps the files the app serves.
    pub files: AppFiles,
    /// What must finish before the app's routes are mounted and open, in
    /// order: Node applies the schema migrations as it boots.
    pub boot_steps: Vec<BootStep>,
    /// How a boot step that fails is tried again.
    pub boot_policy: BootPolicy,
    /// How long to wait for Valkey as the server starts, as Node's boot waits.
    pub datastore_wait: Duration,
    /// How often the datastores are checked for `/status/ready`.
    pub health_interval: Duration,
    /// The Enterprise Edition's module, which an Enterprise build of the
    /// server hands over: with it the server runs the Enterprise Edition,
    /// unless `ONEUPTIME_EDITION=community`. The Community build has none.
    pub enterprise: Option<Arc<dyn EnterpriseModule>>,
    /// The pending migrations, run as this server's start runs them, which
    /// OneUptime Health's "Run the migrations again" runs: handed over only
    /// where the server applies the migrations as it starts
    /// (`RUN_DATABASE_MIGRATIONS_ON_BOOT`).
    pub migrations: Option<MigrationsRunner>,
}

/// The pending migrations, run as this server's start runs them (`ServerInputs::migrations`).
pub use ou_admin::health_actions::MigrationsRunner;
/// Says that this process is a server process, which keeps its record in
/// Valkey for Health > Processes (#14998): the `oneuptime` binary says so.
/// And, as it ends on an error, how: its boot failed or it crashed, with the
/// error's first line.
pub use ou_admin::process_registry::{record_fatal_end, record_this_process, FatalEnd};

impl std::fmt::Debug for ServerInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerInputs")
            .field("role", &self.config.role)
            .field("files", &self.files)
            .field("boot_steps", &self.boot_steps)
            .field("enterprise", &self.enterprise)
            .finish_non_exhaustive()
    }
}

/// A composed server role.
#[derive(Debug)]
pub struct AppServer {
    /// Every route, behind Node's middleware.
    pub router: Router,
    /// The feature sets' routes, which the boot mounts once its steps are done.
    pub routes: Routes,
}

/// The settings that hold the whole process, read once as it starts, as
/// Node read them as its modules loaded (#14400): the requests of one mail
/// config in flight at once (`MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG`), and how
/// long a shared cache generation read from Valkey is gone by
/// (`CACHE_GENERATIONS_SHARED_READ_TTL_MS`). What is wrong with the core
/// routes' own settings, and with the private servers webhooks may reach, is
/// said here too, once, though each part of the server that needs them reads
/// them ([`core_domain::setting_warnings`], [`webhook_allowlist_warning`]).
pub fn apply_process_settings(env: &EnvSource) {
    let mut warnings = Vec::new();
    let default = ou_notifications::email::DEFAULT_MAX_IN_FLIGHT_PER_CONFIG;
    let in_flight = env.parse_int(
        "MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG",
        i64::try_from(default).unwrap_or(i64::MAX),
        Some(1),
        None,
        &mut warnings,
    );
    ou_notifications::email::set_max_in_flight_per_config(
        usize::try_from(in_flight).unwrap_or(default),
    );
    ou_cache::generations::apply_env_settings(env, &mut warnings);
    warnings.extend(core_domain::setting_warnings(env));
    warnings.extend(webhook_allowlist_warning(env));
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
}

/// Composes the server role `inputs.config` names: its edition, its
/// datastores, its boot, the runtime probes, and the routers of its feature
/// sets that have real stores, behind Node's middleware. A server that would
/// run as an edition Node refuses to run as is not composed.
pub async fn compose(inputs: ServerInputs<'_>) -> Result<AppServer, AppError> {
    let edition = edition::decide(inputs.env, inputs.enterprise)?;
    apply_process_settings(inputs.env);
    let datastores = Datastores::connect(inputs.env, inputs.datastore_wait).await?;
    // How the server's own Slack and Microsoft Teams apps fare, as the code
    // that uses them tells it, is written down for OneUptime Health (#12944).
    ou_notifications::workspace_app_recorder::start_recording_outcomes(
        datastores.postgres.clone(),
        |name| inputs.env.get(name).map(str::to_string),
    );
    let database = database::AppDatabase::with_enterprise_env(
        inputs.env,
        &inputs.env_names,
        &datastores,
        edition.module(),
    )?;
    // What ingest and discovery create with SQL of their own takes its project's label and
    // owner rules through the app's service, whose hooks the owners they add run.
    install_new_resource_rules(NewResourceRules::new(
        database.service(),
        DashboardUrl::from_env(inputs.env),
    ));
    let health = health::Health::new(&datastores);
    let routes = Routes::default();
    let mut steps = inputs.boot_steps;
    steps.push(routes.step(features::Composition {
        config: inputs.config.clone(),
        env: inputs.env.clone(),
        env_names: inputs.env_names,
        files: inputs.files,
        datastores,
        database,
        edition,
        gate: inputs.runtime.gate().clone(),
        started: features::Started::default(),
        migrations: inputs.migrations,
    }));
    let boot = boot::start(
        steps,
        inputs.boot_policy,
        inputs.config.product_name.clone(),
    );
    health.watch(inputs.health_interval);
    let runtime = inputs.runtime.with_ready_check(health.ready_check(&boot));

    // The app's routes wait for the boot, as Node's StartupGate holds them;
    // the datastore checks and the runtime info answer meanwhile.
    let app_routes = boot
        .guard(routes.router())
        .merge(health.routes())
        .merge(features::runtime_info(routes.clone(), inputs.config));
    let runtime_router = build_runtime_router(runtime.clone(), app_routes).layer(
        middleware::from_fn_with_state((runtime, routes.clone()), metrics_with_telemetry_wal),
    );
    let router = http::wrap(
        runtime_router,
        &http::HttpSettings::new(inputs.config, inputs.env),
    );
    Ok(AppServer { router, routes })
}

/// What `GET /metrics` serves, on the server's own port and on
/// `OPENTELEMETRY_PROMETHEUS_PORT` ([`own_telemetry`]): the runtime's metrics and
/// OneUptime's own ([`ou_runtime::app_metrics`]), and the telemetry local-disk WAL writer's
/// when Telemetry is mounted (`#14434`).
pub async fn render_metrics(runtime: &RuntimeState, routes: Option<&Routes>) -> String {
    let mut body = runtime.render_prometheus_metrics_async().await;
    if let Some(otlp) = routes.and_then(Routes::otlp_service) {
        body.push_str(&otlp.wal_writer.render_prometheus_metrics());
    }
    body
}

/// Extends `GET /metrics` with Prometheus exposition metrics from the telemetry
/// local-disk WAL writer when Telemetry is mounted (`#14434`).
async fn metrics_with_telemetry_wal(
    State((runtime, routes)): State<(RuntimeState, Routes)>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() == Method::GET && request.uri().path() == "/metrics" {
        let body = render_metrics(&runtime, Some(&routes)).await;
        let mut resp = (StatusCode::OK, body).into_response();
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
        );
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return resp;
    }
    next.run(request).await
}

#[cfg(test)]
pub(crate) fn test_logged() {
    ou_testkit::trace_everything();
}
