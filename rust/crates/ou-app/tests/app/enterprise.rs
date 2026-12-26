//! The Enterprise Edition's extension point: what the server does with the
//! module an Enterprise build hands it, as Node's `EnterpriseLoader` does
//! with `ee/`, and that the Community build, which hands none, is unchanged.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::Router;
use ou_admin::admin_log_level::DynamicLogLevelController;
use ou_app::database::AppDatabase;
use ou_app::datastores::{clickhouse_client, Datastores, PostgresTlsInfo};
use ou_app::edition::{decide, Edition};
use ou_app::enterprise::{
    audit_log_recorder, init, init_within, licensing, project_billing_hooks, register_model_hooks,
    register_worker_jobs, session_lengths, EnterpriseBranding, EnterpriseContext, EnterpriseError,
    EnterpriseModule, EnterpriseMount, EnterpriseRouter, INIT_FAILED, INIT_TIMEOUT,
};
use ou_app::features::{mount, Composition, Context, FeatureMounts, Started};
use ou_app::licensing::{
    EnterpriseLicenseSnapshot, EnterpriseLicenseStatus, EnterpriseLicensing, SeatUsage,
};
use ou_app::{AppFiles, BootPolicy, ServerInputs};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::session_length::{SessionLengthRule, SessionLengthSource, SessionLengths};
use ou_auth::AuthError;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_cache::LocalCacheBackend;
use ou_config::{AppConfig, AppRole, ClickHouseSettings, EnvSource, FeatureSet};
use ou_db_pg::{
    AuditEmitter, DbError, HookRegistryError, ModelHooks, PgHookRegistry, RecordingAuditEmitter,
};
use ou_frontend_host::spa::{ProductBranding, ProductBrandingProvider};
use ou_runtime::{RuntimeState, StartupGate};
use ou_workers::catalog::{DomainExecutorRegistry, InMemoryDomainExecutor};
use ou_workers::ExecutorDeps;
use serde_json::json;

use crate::support::{
    closed_port, get as get_answer, image, logged, master_admin_cookie, request, send, signing_key,
    unreachable_pool, Services, TestResult, LIMIT,
};

/// A model's hooks that change nothing.
struct NoHooks;

#[async_trait]
impl ModelHooks for NoHooks {}

/// How the test module's `init` goes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Init {
    #[default]
    Completes,
    Fails,
    Hangs,
}

/// A module in the Enterprise module's shape, which answers everything.
#[derive(Debug, Default)]
struct Module {
    init: Init,
    inits: AtomicUsize,
    lengths: Arc<HeldLengths>,
    lengths_asked: AtomicUsize,
    license: Arc<Unread>,
}

impl Module {
    fn with_init(init: Init) -> Self {
        Self {
            init,
            ..Self::default()
        }
    }
}

fn lengths() -> SessionLengths {
    SessionLengths {
        standard: SessionLengthRule {
            length_in_minutes: Some(60),
            idle_timeout_in_minutes: Some(30),
        },
        sso: SessionLengthRule {
            length_in_minutes: Some(20),
            idle_timeout_in_minutes: None,
        },
    }
}

#[async_trait]
impl EnterpriseModule for Module {
    fn name(&self) -> &str {
        "test-enterprise"
    }

    fn version(&self) -> &str {
        "9.9.9"
    }

    fn register_model_hooks(&self, registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
        registry.register("EnterpriseLicense", Arc::new(NoHooks))
    }

    fn audit_log_recorder(&self, _: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        Some(Arc::new(RecordingAuditEmitter::default()))
    }

    async fn init(&self, _: &EnterpriseContext<'_>) -> Result<(), EnterpriseError> {
        self.inits.fetch_add(1, Ordering::SeqCst);
        match self.init {
            Init::Completes => Ok(()),
            Init::Fails => Err(EnterpriseError("the license could not be read".into())),
            Init::Hangs => {
                tokio::time::sleep(LIMIT).await;
                Ok(())
            }
        }
    }

    fn routers(&self, _: &EnterpriseContext<'_>) -> Vec<EnterpriseRouter> {
        vec![
            EnterpriseRouter::mounted(
                EnterpriseMount::Identity,
                "test identity (/api/identity/ee-test and /ee-test)",
                Router::new().route("/ee-test", get(|| async { "identity" })),
            ),
            EnterpriseRouter::mounted(
                EnterpriseMount::Api,
                "test api (/api/ee-test-api)",
                Router::new().route("/ee-test-api", get(|| async { "api" })),
            ),
            EnterpriseRouter::mounted(
                EnterpriseMount::AdminHealth,
                "test admin health (/api/admin/health/ee-test)",
                Router::new().route("/ee-test", get(|| async { "health" })),
            ),
            EnterpriseRouter::lacks(
                EnterpriseMount::Api,
                "test api not ported (/api/ee-later)",
                "a PostgreSQL store",
            ),
        ]
    }

    async fn product_branding(&self) -> Option<ProductBranding> {
        Some(ProductBranding {
            product_name: Some("Acme Status".into()),
            ..ProductBranding::default()
        })
    }

    fn product_branding_logo(&self) -> Option<Vec<u8>> {
        Some(b"<svg/>".to_vec())
    }

    async fn help_and_support_settings(
        &self,
    ) -> Result<Option<serde_json::Value>, EnterpriseError> {
        Ok(Some(json!({"docs": {"choice": "hidden"}})))
    }

    fn session_lengths(&self, _: &EnterpriseContext<'_>) -> Option<Arc<dyn SessionLengthSource>> {
        self.lengths_asked.fetch_add(1, Ordering::SeqCst);
        Some(self.lengths.clone())
    }

    fn licensing(&self, _: &EnterpriseContext<'_>) -> Option<Arc<dyn EnterpriseLicensing>> {
        Some(self.license.clone())
    }

    fn register_worker_jobs(
        &self,
        executors: &mut DomainExecutorRegistry,
        _deps: &ExecutorDeps,
        _env: &EnvSource,
        _datastores: &Datastores,
    ) {
        executors.register_job(
            "AuditLog:EndSessionsThatRanOut",
            Arc::new(InMemoryDomainExecutor::new()),
        );
    }
}

/// The test module's license: none installed, no seat limit.
#[derive(Debug, Default)]
struct Unread;

#[async_trait]
impl EnterpriseLicensing for Unread {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Ok(EnterpriseLicenseSnapshot::missing(None))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        None
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(None)
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Ok(())
    }
}

/// The test module's session lengths: [`lengths`], and how often a change
/// was told.
#[derive(Debug, Default)]
struct HeldLengths {
    forgotten: AtomicUsize,
}

#[async_trait]
impl SessionLengthSource for HeldLengths {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Ok(Some(lengths()))
    }

    fn forget_user_session_lengths(&self) {
        self.forgotten.fetch_add(1, Ordering::SeqCst);
    }
}

/// A module that answers only its name and version: every other answer is
/// the Community Edition's.
#[derive(Debug)]
struct Bare;

impl EnterpriseModule for Bare {
    fn name(&self) -> &str {
        "bare"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }
}

/// Datastores nothing answers at: the context is built, never used.
fn datastores() -> TestResult<Datastores> {
    Ok(Datastores {
        postgres: unreachable_pool()?,
        postgres_waiters: ou_db_pg::PgPoolWaiters::new(),
        postgres_tls: PostgresTlsInfo::default(),
        read_replica: None,
        clickhouse: clickhouse_client(&ClickHouseSettings {
            url: format!("http://127.0.0.1:{}", closed_port()?),
            username: "default".into(),
            password: String::new(),
            database: "default".into(),
            cluster: String::new(),
            sharding_key: None,
            tls: None,
        })?,
        cache: None,
        blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
        local_cache: Arc::new(LocalCacheBackend::new(1024)),
    })
}

/// Everything a `Context` is made of, for a role and an Enterprise module.
struct Parts {
    config: AppConfig,
    env: EnvSource,
    files: AppFiles,
    datastores: Datastores,
    database: AppDatabase,
    edition: Edition,
    auth: Arc<PgAuthResolver>,
    log_levels: Arc<DynamicLogLevelController>,
}

fn parts(role: AppRole, module: Option<Arc<dyn EnterpriseModule>>) -> TestResult<Parts> {
    let env = EnvSource::new();
    let config = AppConfig::from_env(&env, Some(role), None)?;
    let datastores = datastores()?;
    let edition = decide(&env, module)?;
    let database = AppDatabase::with_enterprise(&env, &datastores, edition.module())?;
    let auth = Arc::new(PgAuthResolver::with_signing_key(
        unreachable_pool()?,
        PgAuthSettings::default(),
        "test-signing-key".to_string(),
    ));
    Ok(Parts {
        config,
        env,
        files: AppFiles {
            root: std::env::temp_dir().join("ou-app-enterprise-no-files"),
        },
        datastores,
        database,
        edition,
        auth,
        log_levels: Arc::new(DynamicLogLevelController::default()),
    })
}

impl Parts {
    /// The feature sets' context, signing with `key`.
    fn context<'a>(&'a self, key: &'a TokenSigningKey) -> Context<'a> {
        Context {
            config: &self.config,
            env: &self.env,
            env_names: &[],
            files: &self.files,
            datastores: &self.datastores,
            signing_key: key,
            database: &self.database,
            edition: &self.edition,
            auth: &self.auth,
            workers: None,
            realtime: None,
            otlp: None,
            rum_metrics: None,
            mcp_broadcaster: None,
            email_event_secrets: Default::default(),
            log_levels: &self.log_levels,
            migrations: None,
            incoming_request_stores: None,
            mqtt_broker: None,
        }
    }

    /// What the module is built on, signing with `key`.
    fn enterprise<'a>(&'a self, key: &'a TokenSigningKey) -> EnterpriseContext<'a> {
        EnterpriseContext {
            config: &self.config,
            env: &self.env,
            datastores: &self.datastores,
            signing_key: key,
            database: &self.database,
            auth: Some(&self.auth),
            identity: None,
        }
    }
}

/// What `role` mounts with `module`.
fn mounted(
    role: AppRole,
    module: Option<Arc<dyn EnterpriseModule>>,
) -> TestResult<(Router, FeatureMounts)> {
    let parts = parts(role, module)?;
    let key = signing_key();
    Ok(mount(&parts.context(&key)))
}

fn names(mounts: &FeatureMounts) -> (Vec<&'static str>, Vec<(&'static str, &'static str)>) {
    (
        mounts.mounted.iter().map(|m| m.router).collect(),
        mounts
            .not_mounted
            .iter()
            .map(|n| (n.router, n.lacks))
            .collect(),
    )
}

#[tokio::test]
async fn each_router_is_mounted_where_node_mounts_it() -> TestResult {
    logged();
    assert_eq!(
        EnterpriseMount::Identity.feature_set(),
        Some(FeatureSet::Identity)
    );
    assert_eq!(
        EnterpriseMount::Api.feature_set(),
        Some(FeatureSet::BaseApi)
    );
    assert_eq!(EnterpriseMount::AdminHealth.feature_set(), None);
    let route = || Router::new().route("/x", get(|| async { "x" }));
    for (mount, paths, elsewhere) in [
        (
            EnterpriseMount::Identity,
            vec!["/api/identity/x", "/x"],
            "/api/x",
        ),
        (EnterpriseMount::Api, vec!["/api/x"], "/x"),
        (
            EnterpriseMount::AdminHealth,
            vec!["/api/admin/health/x"],
            "/api/x",
        ),
    ] {
        let placed = mount.place(route());
        for path in paths {
            let answer = send(&placed, request(Method::GET, path, &[])?).await?;
            assert_eq!(
                (answer.status, answer.body.as_str()),
                (StatusCode::OK, "x"),
                "{mount:?} {path}"
            );
        }
        let answer = send(&placed, request(Method::GET, elsewhere, &[])?).await?;
        assert_eq!(
            answer.status,
            StatusCode::NOT_FOUND,
            "{mount:?} {elsewhere}"
        );
    }
    let lacking = EnterpriseRouter::lacks(EnterpriseMount::Api, "r", "a store");
    assert_eq!((lacking.mount, lacking.name), (EnterpriseMount::Api, "r"));
    assert!(matches!(lacking.router, Err("a store")));
    assert!(format!("{lacking:?}").contains("a store"));
    Ok(())
}

#[tokio::test]
async fn the_role_mounts_the_module_routers_of_its_feature_sets() -> TestResult {
    logged();
    let module: Arc<dyn EnterpriseModule> = Arc::new(Module::default());
    let (router, mounts) = mounted(AppRole::All, Some(Arc::clone(&module)))?;
    let (on, off) = names(&mounts);
    for name in [
        "test identity (/api/identity/ee-test and /ee-test)",
        "test api (/api/ee-test-api)",
        "test admin health (/api/admin/health/ee-test)",
    ] {
        assert!(on.contains(&name), "{name} in {on:?}");
    }
    assert!(off.contains(&("test api not ported (/api/ee-later)", "a PostgreSQL store")));
    for (path, said) in [
        ("/api/identity/ee-test", "identity"),
        ("/ee-test", "identity"),
        ("/api/ee-test-api", "api"),
        ("/api/admin/health/ee-test", "health"),
    ] {
        let answer = send(&router, request(Method::GET, path, &[])?).await?;
        assert_eq!(
            (answer.status, answer.body.as_str()),
            (StatusCode::OK, said),
            "{path}"
        );
    }
    // The ingest role mounts neither the identity nor the API routers; the
    // admin health router is every role's.
    let (router, mounts) = mounted(AppRole::Ingest, Some(Arc::clone(&module)))?;
    let (on, off) = names(&mounts);
    assert!(on.contains(&"test admin health (/api/admin/health/ee-test)"));
    assert!(!on
        .iter()
        .chain(off.iter().map(|(name, _)| name))
        .any(|name| name.starts_with("test identity") || name.starts_with("test api")));
    let answer = send(&router, request(Method::GET, "/api/ee-test-api", &[])?).await?;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    // A module with no routers adds nothing to what the role mounts; and
    // without a module, nothing of a module is mounted: only the router that
    // says at some of its addresses that they are the Enterprise Edition's.
    let (_, with_bare) = mounted(AppRole::All, Some(Arc::new(Bare)))?;
    let (_, community) = mounted(AppRole::All, None)?;
    let (on, off) = names(&with_bare);
    assert!(!on
        .iter()
        .chain(off.iter().map(|(name, _)| name))
        .any(|name| name.starts_with("test ")));
    let (says_so, on_without): (Vec<&str>, Vec<&str>) = names(&community)
        .0
        .into_iter()
        .partition(|name| name.starts_with("ou_admin::enterprise_dashboards "));
    assert_eq!(says_so.len(), 1, "{says_so:?}");
    assert_eq!((on_without, names(&community).1), (on, off));
    Ok(())
}

#[tokio::test]
async fn init_is_isolated_as_nodes_loader_isolates_it() -> TestResult {
    logged();
    assert_eq!(INIT_TIMEOUT, Duration::from_secs(30));
    // Node's words for an init that failed, ahead of why.
    assert_eq!(
        INIT_FAILED,
        "The OneUptime Enterprise module failed to initialise; continuing. Enterprise features may be degraded until the next restart: "
    );
    let parts = parts(AppRole::All, None)?;
    let key = signing_key();
    let enterprise = parts.enterprise(&key);
    let completes = Module::with_init(Init::Completes);
    assert_eq!(init_within(&completes, &enterprise, LIMIT).await, Ok(()));
    let fails = Module::with_init(Init::Fails);
    assert_eq!(
        init_within(&fails, &enterprise, LIMIT).await,
        Err(EnterpriseError("the license could not be read".into()))
    );
    let hangs = Module::with_init(Init::Hangs);
    let timed_out = init_within(&hangs, &enterprise, Duration::from_millis(20)).await;
    assert_eq!(
        timed_out.map_err(|error| error.to_string()),
        Err("init() did not finish within 20 ms".to_string())
    );
    // The server runs the module's init, isolated; without one, nothing.
    let module = Arc::new(Module::default());
    let handed: Arc<dyn EnterpriseModule> = module.clone();
    assert_eq!(init(Some(&handed), &enterprise).await, Ok(()));
    assert_eq!(module.inits.load(Ordering::SeqCst), 1);
    let failing: Arc<dyn EnterpriseModule> = Arc::new(Module::with_init(Init::Fails));
    assert!(init(Some(&failing), &enterprise).await.is_err());
    assert_eq!(init(None, &enterprise).await, Ok(()));
    // The bare module's init is the Community Edition's: nothing to do.
    assert_eq!(init_within(&Bare, &enterprise, LIMIT).await, Ok(()));

    // The module is built on what the feature sets are, before and as they
    // are built.
    let of = EnterpriseContext::of(&parts.context(&key));
    assert_eq!(of.config.role, AppRole::All);
    // As they are built, with the resolver they share.
    assert!(of.auth.is_some_and(|auth| std::ptr::eq(auth, &parts.auth)));
    assert!(format!("{of:?}").contains("EnterpriseContext"));
    let composition = Composition {
        config: parts.config.clone(),
        env: parts.env.clone(),
        env_names: Vec::new(),
        files: parts.files.clone(),
        datastores: datastores()?,
        database: parts.database.clone(),
        edition: decide(&parts.env, None)?,
        gate: StartupGate::new("OneUptime", "the routes"),
        started: Started::default(),
        migrations: None,
    };
    let before = EnterpriseContext::of_composition(&composition, &key);
    assert_eq!(before.config.role, AppRole::All);
    assert!(std::ptr::eq(before.signing_key, &key));
    // Before, the resolver does not exist yet: it takes the module's
    // session lengths.
    assert!(before.auth.is_none());
    Ok(())
}

#[tokio::test]
async fn the_database_layer_takes_the_modules_hooks_and_audit_recorder() -> TestResult {
    logged();
    let env = EnvSource::new();
    let datastores = datastores()?;
    let module: Arc<dyn EnterpriseModule> = Arc::new(Module::default());
    // The Community build registers every crate's hooks, and no recorder.
    let community = AppDatabase::with_enterprise(&env, &datastores, None)?;
    let community_tables = community.config().hooks.table_names();
    assert!(!community_tables.contains(&"EnterpriseLicense"));
    assert!(community.config().audit_emitter.is_none());
    assert_eq!(
        AppDatabase::new(&env, &datastores)?
            .config()
            .hooks
            .table_names(),
        community_tables
    );
    // The module's hooks are registered with them, and its recorder taken.
    let database = AppDatabase::with_enterprise(&env, &datastores, Some(&module))?;
    let mut expected = community_tables.clone();
    expected.push("EnterpriseLicense");
    expected.sort_unstable();
    assert_eq!(database.config().hooks.table_names(), expected);
    assert!(database.config().audit_emitter.is_some());
    // A module that registers nothing changes nothing.
    let bare: Arc<dyn EnterpriseModule> = Arc::new(Bare);
    let with_bare = AppDatabase::with_enterprise(&env, &datastores, Some(&bare))?;
    assert_eq!(with_bare.config().hooks.table_names(), community_tables);
    assert!(with_bare.config().audit_emitter.is_none());

    let mut registry = PgHookRegistry::new();
    register_model_hooks(None, &mut registry)?;
    assert!(registry.is_empty());
    register_model_hooks(Some(&module), &mut registry)?;
    assert_eq!(
        register_model_hooks(Some(&module), &mut registry),
        Err(HookRegistryError::AlreadyRegistered("EnterpriseLicense"))
    );
    assert!(audit_log_recorder(None, &datastores).is_none());
    assert!(audit_log_recorder(Some(&module), &datastores).is_some());
    Ok(())
}

#[tokio::test]
async fn community_code_asks_the_module_what_it_asks_nodes() -> TestResult {
    logged();
    let held = Arc::new(Module::default());
    let module: Arc<dyn EnterpriseModule> = held.clone();
    let branding = EnterpriseBranding(Arc::clone(&module));
    assert_eq!(
        branding
            .current_branding()
            .await
            .and_then(|b| b.product_name),
        Some("Acme Status".to_string())
    );
    assert!(format!("{branding:?}").starts_with("EnterpriseBranding(Module {"));
    assert_eq!(module.product_branding_logo(), Some(b"<svg/>".to_vec()));
    assert_eq!(
        module.help_and_support_settings().await,
        Ok(Some(json!({"docs": {"choice": "hidden"}})))
    );

    // The session lengths are one source, which the server hands its session
    // checks and its identity routes alike: a change one of them tells is
    // forgotten by both.
    let parts = parts(AppRole::All, None)?;
    let key = signing_key();
    let context = parts.enterprise(&key);
    let checks = session_lengths(Some(&module), &context).ok_or("no session lengths")?;
    let identity = session_lengths(Some(&module), &context).ok_or("no session lengths")?;
    assert!(Arc::ptr_eq(&checks, &identity));
    assert_eq!(checks.user_session_lengths().await?, Some(lengths()));
    identity.forget_user_session_lengths();
    assert_eq!(held.lengths.forgotten.load(Ordering::SeqCst), 1);
    assert!(session_lengths(None, &context).is_none());

    // The license is one too, which every reader shares.
    let read = licensing(Some(&module), &context).ok_or("no license")?;
    let again = licensing(Some(&module), &context).ok_or("no license")?;
    assert!(Arc::ptr_eq(&read, &again));
    assert_eq!(
        read.snapshot().await?.status,
        EnterpriseLicenseStatus::Missing
    );
    assert_eq!(read.cached_snapshot(), None);
    assert_eq!(read.seat_usage().await?, None);
    assert_eq!(read.assert_seat_available_for_new_user().await, Ok(()));
    assert!(licensing(None, &context).is_none());

    // A module that answers nothing gives the Community Edition's answers.
    let bare: Arc<dyn EnterpriseModule> = Arc::new(Bare);
    assert_eq!(bare.version(), "0.0.1");
    assert_eq!(
        EnterpriseBranding(Arc::clone(&bare))
            .current_branding()
            .await,
        None
    );
    assert_eq!(bare.product_branding_logo(), None);
    assert_eq!(bare.held_product_branding(), None);
    assert!(bare.billing_provider(&context).is_none());
    // Nor is a marketplace-billed project's plan change told to it.
    assert!(project_billing_hooks(Some(&bare)).is_none());
    assert!(project_billing_hooks(None).is_none());
    assert_eq!(bare.help_and_support_settings().await, Ok(None));
    bare.forget_help_and_support_settings();
    assert!(session_lengths(Some(&bare), &context).is_none());
    assert!(licensing(Some(&bare), &context).is_none());
    assert!(module.billing_provider(&context).is_none());

    // Worker job registration delegates to the module and is a no-op without one.
    let deps = ExecutorDeps::new(
        parts.datastores.postgres.clone(),
        parts.database.service(),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    register_worker_jobs(None, &mut executors, &deps, &parts.env, &parts.datastores);
    register_worker_jobs(
        Some(&bare),
        &mut executors,
        &deps,
        &parts.env,
        &parts.datastores,
    );
    assert!(executors.job_overrides().is_empty());
    register_worker_jobs(
        Some(&module),
        &mut executors,
        &deps,
        &parts.env,
        &parts.datastores,
    );
    assert_eq!(
        executors.job_overrides(),
        vec!["AuditLog:EndSessionsThatRanOut"]
    );
    Ok(())
}

#[tokio::test]
async fn the_composed_server_runs_the_modules_init_and_serves_its_routers() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    logged();
    let files = image()?;
    let env = services.env(&[("ENCRYPTION_SECRET", concat!("enterprise-", "test-secret"))]);
    let config = AppConfig::from_env(&env, None, None)?;
    let module = Arc::new(Module::default());
    let runtime = RuntimeState::new("app", "OneUptime", "1.0.0", "abc");
    runtime.gate().open();
    let inputs = ServerInputs {
        config: &config,
        env: &env,
        env_names: Vec::new(),
        runtime,
        files: AppFiles {
            root: files.path().to_path_buf(),
        },
        boot_steps: Vec::new(),
        boot_policy: BootPolicy {
            first_retry: Duration::from_millis(10),
            longest_retry: Duration::from_millis(20),
        },
        datastore_wait: Duration::from_secs(5),
        clickhouse_tables: Default::default(),
        health_interval: Duration::from_millis(50),
        enterprise: Some(Arc::clone(&module) as Arc<dyn EnterpriseModule>),
        migrations: None,
    };
    let server = ou_app::compose(inputs).await?;
    let mounts = server
        .routes
        .mounted_within(LIMIT)
        .await
        .ok_or("the routes were not mounted")?;
    // Its init ran once, before the routes; its session lengths went to the
    // session checks (shared with realtime), the identity routes, and the
    // Admin Dashboard's page access.
    assert_eq!(module.inits.load(Ordering::SeqCst), 1);
    assert_eq!(module.lengths_asked.load(Ordering::SeqCst), 3);
    let (on, off) = names(&mounts);
    assert!(on.contains(&"test api (/api/ee-test-api)"));
    assert!(off.contains(&("test api not ported (/api/ee-later)", "a PostgreSQL store")));
    let answer = get_answer(&server.router, "/api/ee-test-api", &[]).await?;
    assert_eq!(
        (answer.status, answer.body.as_str()),
        (StatusCode::OK, "api")
    );
    // The license answer reads the module's license.
    let license = get_answer(&server.router, "/api/global-config/license", &[])
        .await?
        .json()?;
    assert_eq!(license["edition"], "enterprise");
    assert_eq!(license["status"], "missing");
    assert_eq!(license["licenseValid"], false);
    // What the server runs, told to a master admin.
    let admin = master_admin_cookie(&services.db.connect().await?, &env).await?;
    let info = get_answer(
        &server.router,
        "/api/runtime-info",
        &[("cookie", admin.as_str())],
    )
    .await?
    .json()?;
    assert!(info["notMounted"]
        .as_array()
        .ok_or("no notMounted")?
        .iter()
        .any(|entry| entry["router"] == "test api not ported (/api/ee-later)"));
    Ok(())
}

#[derive(Debug, Default)]
struct RecordingBillingProvider {
    has_methods: bool,
    charge_error: Option<ou_billing::BillingError>,
    charged: std::sync::Mutex<Vec<(String, String, i64)>>,
}

#[async_trait]
impl ou_billing::BillingProvider for RecordingBillingProvider {
    async fn create_customer(
        &self,
        _: ou_billing::NewCustomer<'_>,
    ) -> Result<String, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn subscribe_to_plan(
        &self,
        _: ou_billing::SubscribeToPlan<'_>,
    ) -> Result<ou_billing::PlanSubscription, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: ou_billing::SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[ou_billing::SubscriptionItemSpec],
        _: &str,
    ) -> Result<ou_billing::BillingSubscription, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn change_quantity(
        &self,
        _: &str,
        _: u64,
        _: &str,
    ) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &ou_billing::MeteredPlanPrice,
        _: u64,
        _: ou_billing::MeteredUsageWriteOptions<'_>,
    ) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn pay_invoice(
        &self,
        _: &str,
    ) -> Result<ou_billing::InvoicePaymentResult, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::SubscriptionItemSpec>, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_subscription(
        &self,
        _: &str,
    ) -> Result<ou_billing::BillingSubscription, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_subscription_status(
        &self,
        _: &str,
    ) -> Result<ou_billing::SubscriptionStatus, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<ou_billing::SubscriptionStatusPage, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_payment_methods(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::PaymentMethod>, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, ou_billing::BillingError> {
        Ok(self.has_methods)
    }
    async fn set_default_payment_method(
        &self,
        _: &str,
        _: &str,
    ) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn make_payment_method_default(
        &self,
        _: &str,
        _: &str,
    ) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn delete_payment_method(
        &self,
        _: &str,
        _: &str,
    ) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_invoices(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::Invoice>, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn get_invoice(
        &self,
        _: &str,
        _: &str,
    ) -> Result<ou_billing::Invoice, ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), ou_billing::BillingError> {
        Err(ou_billing::BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        charge: ou_billing::InvoiceCharge<'_>,
    ) -> Result<(), ou_billing::BillingError> {
        if let Some(err) = &self.charge_error {
            return Err(err.clone());
        }
        if let Ok(mut list) = self.charged.lock() {
            list.push((
                charge.customer_id.to_string(),
                charge.item_text.to_string(),
                (charge.amount_in_usd * 100.0).round() as i64,
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct BillingModule(Arc<dyn ou_billing::BillingProvider>);

#[async_trait]
impl EnterpriseModule for BillingModule {
    fn name(&self) -> &str {
        "billing-test"
    }
    fn version(&self) -> &str {
        "0.0.1"
    }
    fn billing_provider(
        &self,
        _: &EnterpriseContext<'_>,
    ) -> Option<Arc<dyn ou_billing::BillingProvider>> {
        Some(Arc::clone(&self.0))
    }
}

#[tokio::test]
async fn ai_credit_charger_bridges_billing_provider_and_clears_lack() -> TestResult {
    use ou_ai::billing::{AiCreditCharger, ChargeError, CustomerCharge, AI_BALANCE_RECHARGE_ITEM};
    use ou_app::ai_billing::{map_billing_error, BillingProviderAiCreditCharger};
    use ou_billing::BalanceRecharged;

    let provider = Arc::new(RecordingBillingProvider {
        has_methods: true,
        charge_error: None,
        charged: std::sync::Mutex::new(Vec::new()),
    });
    let charger = BillingProviderAiCreditCharger::new(
        Arc::clone(&provider) as Arc<dyn ou_billing::BillingProvider>
    );

    assert!(!charger.has_payment_methods(None).await?);
    assert!(!charger.has_payment_methods(Some("   ")).await?);
    assert!(charger.has_payment_methods(Some("cus_123")).await?);

    let project_id = uuid::Uuid::new_v4();
    let charge = CustomerCharge {
        customer_id: Some("cus_123".to_string()),
        item: AI_BALANCE_RECHARGE_ITEM,
        amount_in_usd: 50.0,
        send_invoice_by_email: false,
        recipient_emails: Vec::new(),
        project_id,
        fills_low_balance: true,
    };
    // The balance is credited by whoever asked: this provider only charges.
    assert_eq!(
        charger.charge_customer(&charge).await?,
        BalanceRecharged::Charged
    );
    let recorded = provider.charged.lock().map_err(|e| e.to_string())?.clone();
    assert_eq!(
        recorded,
        vec![(
            "cus_123".to_string(),
            AI_BALANCE_RECHARGE_ITEM.to_string(),
            5000
        )]
    );

    let missing_customer = CustomerCharge {
        customer_id: None,
        ..charge.clone()
    };
    assert!(matches!(
        charger.charge_customer(&missing_customer).await,
        Err(ChargeError::Failed(ou_db_pg::DbError::BadData(_)))
    ));
    assert!(matches!(
        charger.record_marketplace_recharge(project_id, 50.0, false).await,
        Err(ChargeError::Failed(ou_db_pg::DbError::BadData(msg)))
            if msg == ou_billing::BILLING_NOT_ENABLED
    ));
    assert!(matches!(
        map_billing_error(ou_billing::BillingError::StripeApi {
            status: 402,
            message: "Card declined".into(),
        }),
        ChargeError::Refused(msg) if msg == "Card declined"
    ));
    assert!(matches!(
        map_billing_error(ou_billing::BillingError::RequiresAction {
            payment_intent_client_secret: None,
        }),
        ChargeError::Refused(_)
    ));

    // When the Enterprise module supplies a BillingProvider, BaseApi mounts
    // every core router with ZERO entries in `not_mounted` (except Docs when
    // the synthetic test fixture has no `nav.json`).
    let module: Arc<dyn EnterpriseModule> = Arc::new(BillingModule(provider));
    let parts = parts(AppRole::Api, Some(module))?;
    let key = signing_key();
    let dummy_realtime = axum::Router::new();
    let mut ctx = parts.context(&key);
    ctx.realtime = Some(&dummy_realtime);
    let (_, mounts) = mount(&ctx);
    let non_docs_lacks: Vec<_> = mounts
        .not_mounted
        .iter()
        .filter(|n| n.feature_set != Some(FeatureSet::Docs))
        .collect();
    assert!(
        non_docs_lacks.is_empty(),
        "expected zero non-Docs notMounted entries for Api role with Enterprise BillingProvider, got: {:?}",
        non_docs_lacks
    );
    Ok(())
}
