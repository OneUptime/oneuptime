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
//! `/api/runtime-info`.

pub mod assets;
pub mod boot;
pub mod database;
pub mod datastores;
pub mod features;
pub mod frontend;
pub mod health;
pub mod healthcheck;
pub mod http;
pub mod identity;
pub mod ingress;
pub mod keys;
pub mod probes;

use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use ou_config::{AppConfig, EnvSource};
use ou_runtime::{build_runtime_router, RuntimeState};

pub use boot::{BootPolicy, BootStep};
pub use datastores::Datastores;
pub use features::{FeatureMounts, Mounted, NotMounted, Routes};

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
}

impl std::fmt::Debug for ServerInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerInputs")
            .field("role", &self.config.role)
            .field("files", &self.files)
            .field("boot_steps", &self.boot_steps)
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

/// Composes the server role `inputs.config` names: its datastores, its boot,
/// the runtime probes, and the routers of its feature sets that have real
/// stores, behind Node's middleware.
pub async fn compose(inputs: ServerInputs<'_>) -> Result<AppServer, AppError> {
    let datastores = Datastores::connect(inputs.env, inputs.datastore_wait).await?;
    let database = database::AppDatabase::new(inputs.env, &datastores)?;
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
    let router = http::wrap(
        build_runtime_router(runtime, app_routes),
        &http::HttpSettings::new(inputs.config, inputs.env),
    );
    Ok(AppServer { router, routes })
}
